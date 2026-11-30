use crate::data::preferences::ApiPreferences::ApiPreferences;
use operit_host_api::{HostManager::defaultHostRuntimeTaskSchedulerHost, TimeUtils::currentTimeMillis};
use operit_tools::tools::packTool::RuntimePackageManager::RuntimePackageManager;
use operit_tools::tools::AIToolHandler::AIToolHandler;

/// Tracks the single total deadline shared by one ToolPkg pre-hook dispatch chain.
pub struct ToolPkgPreHookTimeout {
    deadlineMillis: i64,
}

impl ToolPkgPreHookTimeout {
    /// Creates a deadline from the persisted ToolPkg pre-hook timeout preference.
    pub fn fromPreferences() -> Result<Self, String> {
        let seconds = ApiPreferences::getInstance()
            .getToolPkgPreHookTimeoutSeconds()
            .map_err(|error| format!("Before-hook timeout preference read failed: {error}"))?;
        Ok(Self::fromSeconds(seconds))
    }

    /// Creates a deadline with the supplied whole-second duration.
    pub fn fromSeconds(seconds: i32) -> Self {
        let durationMillis = i64::from(seconds.clamp(1, 60)) * 1000;
        Self {
            deadlineMillis: currentTimeMillis() + durationMillis,
        }
    }

    /// Creates a deadline only for explicitly declared pre-action hook stages.
    pub fn forStage(stage: &str) -> Result<Option<Self>, String> {
        match stage {
            "before_process"
            | "before_prepare_history"
            | "before_finalize_prompt"
            | "before_send_to_model"
            | "before_prepare_summary_prompt"
            | "before_compose_system_prompt"
            | "compose_system_prompt_sections"
            | "build_tool_prompt"
            | "before_compose_tool_prompt"
            | "filter_tool_prompt_items"
            | "filter_tool_call_tools" => Self::fromPreferences().map(Some),
            _ => Ok(None),
        }
    }

    /// Executes a hook under its stage policy and propagates notified deadline failures.
    pub async fn runHook(
        budget: Option<&Self>,
        manager: &RuntimePackageManager,
        packageName: &str,
        functionName: &str,
        event: &str,
        stage: &str,
        hookId: &str,
        functionSource: Option<&str>,
        payload: serde_json::Value,
    ) -> Result<Option<String>, String> {
        match budget {
            Some(budget) => {
                let timeout = budget.remainingForHook(manager, packageName, hookId, stage)?;
                // Race the whole dispatch, including asynchronous setup before the JS
                // request reaches its worker. Never enqueue the watchdog on that worker.
                let timer = defaultHostRuntimeTaskSchedulerHost().waitForHostRuntimeDelay(timeout);
                AIToolHandler::traceWaitChain("hook_timer_created", packageName, hookId);
                let result = awaitBeforeHook(timer, async {
                    manager
                        .runToolPkgMainHookWithTimeoutMillis(
                            packageName,
                            functionName,
                            event,
                            Some(stage),
                            Some(hookId),
                            functionSource,
                            payload,
                            None,
                            None,
                            None,
                            timeout,
                        )
                        .await
                }, || {
                    AIToolHandler::traceWaitChain("hook_timer_observed", packageName, hookId);
                    manager.reportToolPkgHookTimeout(packageName, hookId, stage)
                }).await;
                AIToolHandler::traceWaitChain(if result.is_ok() { "hook_race_ok" } else { "hook_race_error" }, packageName, hookId);
                let result = result?;
                if budget.hasExpired() {
                    return Err(manager.reportToolPkgHookTimeout(packageName, hookId, stage));
                }
                Ok(result)
            }
            None => {
                manager
                    .runToolPkgMainHook(
                        packageName,
                        functionName,
                        event,
                        Some(stage),
                        Some(hookId),
                        functionSource,
                        payload,
                        None,
                        None,
                        None,
                    )
                    .await
            }
        }
    }

    /// Returns the timeout milliseconds derived from the remaining shared deadline.
    #[allow(non_snake_case)]
    pub fn remainingTimeoutMillis(&self) -> Option<u64> {
        let remainingMillis = self.deadlineMillis - currentTimeMillis();
        if remainingMillis <= 0 {
            return None;
        }
        let millis = u64::try_from(remainingMillis)
            .expect("ToolPkg pre-hook remaining timeout must fit into u64 milliseconds");
        Some(millis)
    }

    /// Reports an exhausted before-hook chain before declining to start another handler.
    #[allow(non_snake_case)]
    pub fn remainingForHook(
        &self,
        manager: &RuntimePackageManager,
        packageName: &str,
        hookId: &str,
        event: &str,
    ) -> Result<u64, String> {
        self.remainingTimeoutMillis()
            .ok_or_else(|| manager.reportToolPkgHookTimeout(packageName, hookId, event))
    }

    /// Reports whether the shared pre-hook deadline has elapsed.
    #[allow(non_snake_case)]
    pub fn hasExpired(&self) -> bool {
        currentTimeMillis() >= self.deadlineMillis
    }
}

/// Keeps the deadline in the waiting caller rather than the pool used by the hook.
#[allow(non_snake_case)]
async fn awaitBeforeHook<T>(
    deadline: impl std::future::Future<Output = operit_host_api::HostResult<()>>,
    hook: impl std::future::Future<Output = Result<T, String>>,
    timedOut: impl FnOnce() -> String,
) -> Result<T, String> {
    tokio::select! {
        biased;
        timerResult = deadline => match timerResult {
            Ok(()) => Err(timedOut()),
            Err(error) => Err(format!("Before-hook deadline timer unavailable: {error}")),
        },
        result = hook => result,
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use super::{awaitBeforeHook, ToolPkgPreHookTimeout};

    /// A queued or suspended hook cannot prevent other requests from seeing a terminal result.
    #[tokio::test]
    async fn deadline_drops_only_the_stalled_concurrent_hook() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct DropFlag<'a>(&'a AtomicBool);
        impl Drop for DropFlag<'_> {
            fn drop(&mut self) { self.0.store(true, Ordering::SeqCst); }
        }
        let dropped = AtomicBool::new(false);
        let (started, observed) = tokio::sync::oneshot::channel();
        let stalled = awaitBeforeHook(
            async { observed.await.unwrap(); Ok(()) },
            async {
                let _guard = DropFlag(&dropped);
                started.send(()).unwrap();
                std::future::pending::<Result<u8, String>>().await
            },
            || "deadline".to_string(),
        );
        let independent = awaitBeforeHook(std::future::pending(), async { Ok(7u8) }, || panic!("timer never resolves"));
        let (stalled, independent) = tokio::join!(stalled, independent);
        assert_eq!(stalled, Err("deadline".to_string()));
        assert_eq!(independent, Ok(7));
        assert!(dropped.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn before_hook_policy_denial_is_not_swallowed() {
        let result = awaitBeforeHook(std::future::pending(), async { Err::<(), _>("denied".to_string()) }, || panic!("timer never resolves")).await;
        assert_eq!(result, Err("denied".to_string()));
    }

    /// Keeps after-event notifications and custom notification stages outside the before-hook deadline policy.
    #[test]
    fn notification_stages_do_not_create_deadlines() {
        for stage in [
            "after_process",
            "after_prepare_history",
            "after_compose_system_prompt",
            "after_compose_tool_prompt",
            "after_generate_summary",
            "custom_notification",
        ] {
            assert!(
                ToolPkgPreHookTimeout::forStage(stage).unwrap().is_none(),
                "{stage}"
            );
        }
    }

    /// Verifies a shared deadline cannot be renewed between hook invocations.
    #[test]
    fn shared_deadline_expires_for_all_remaining_hooks() {
        let budget = ToolPkgPreHookTimeout::fromSeconds(1);
        assert!(budget.remainingTimeoutMillis().is_some());

        thread::sleep(Duration::from_millis(1100));

        assert!(budget.hasExpired());
        assert_eq!(budget.remainingTimeoutMillis(), None);
    }
}
