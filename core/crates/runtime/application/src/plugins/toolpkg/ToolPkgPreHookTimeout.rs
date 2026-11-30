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

    mod prepare_handoff_regression {
        use super::super::awaitBeforeHook;
        use std::cell::Cell;
        use std::future::Future;
        use std::pin::Pin;
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        use std::sync::Arc;
        use std::task::{Context, Poll, Waker};
        use tokio::sync::oneshot;

        const DEADLINE: &str = "manual before-hook deadline";
        const HOOK_VALUE: u8 = 7;

        #[derive(Default)]
        struct JsCounts {
            polls: AtomicUsize,
            drops: AtomicUsize,
        }

        struct JsProbe(Arc<JsCounts>);

        impl Future for JsProbe {
            type Output = Result<u8, String>;

            fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
                self.get_mut().0.polls.fetch_add(1, Relaxed);
                Poll::Ready(Ok(HOOK_VALUE))
            }
        }

        impl Drop for JsProbe {
            fn drop(&mut self) {
                self.0.drops.fetch_add(1, Relaxed);
            }
        }

        // Adapter for the current inline prepare handoff. Replace this with the
        // production receive/await helper when one is available. `entered_wait` marks
        // entry into the caller's receive path, not entry into a real scheduler job.
        async fn await_prepared<F: Future<Output = Result<u8, String>>>(
            receiver: oneshot::Receiver<(F, i64)>,
            entered_wait: &Cell<bool>,
        ) -> Result<u8, String> {
            entered_wait.set(true);
            let (pending, _prepared_at) = receiver
                .await
                .map_err(|_| "ToolPkg hook preparation did not return".to_string())?;
            pending.await
        }

        async fn manual_deadline(receiver: oneshot::Receiver<()>) -> operit_host_api::HostResult<()> {
            receiver.await.expect("test unexpectedly dropped the deadline sender");
            Ok(())
        }

        #[test]
        fn deadline_closes_wait_and_late_prepare_drops_unpolled() {
            let (fire, deadline) = oneshot::channel();
            let (publish, prepared) = oneshot::channel();
            let (finish_prepare, finish_requested) = oneshot::channel::<()>();
            let entered_wait = Cell::new(false);
            let counts = Arc::new(JsCounts::default());
            let mut caller = std::pin::pin!(awaitBeforeHook(
                manual_deadline(deadline),
                await_prepared(prepared, &entered_wait),
                || DEADLINE.to_string(),
            ));
            let mut cx = Context::from_waker(Waker::noop());
            let prepare_counts = Arc::clone(&counts);
            let mut prepare_job = std::pin::pin!(async move {
                // Models the worker's initial cancellation check, followed by
                // preparation that is already in flight and may return after expiry.
                assert!(!publish.is_closed());
                finish_requested.await.expect("test must release preparation");
                let pending = JsProbe(prepare_counts);
                publish.send((pending, 0_i64))
            });

            // Manual polls put caller and preparation in flight before the deadline.
            assert!(caller.as_mut().poll(&mut cx).is_pending());
            assert!(entered_wait.get());
            assert!(prepare_job.as_mut().poll(&mut cx).is_pending());

            fire.send(()).expect("deadline receiver should still be live");
            assert_eq!(
                caller.as_mut().poll(&mut cx),
                Poll::Ready(Err(DEADLINE.to_string())),
            );

            // Release preparation while `caller` is still in scope: select must
            // already have dropped the receiver, so the late send returns ownership.
            finish_prepare.send(()).expect("preparation should still be in flight");
            let rejected = match prepare_job.as_mut().poll(&mut cx) {
                Poll::Ready(Err(payload)) => payload,
                Poll::Ready(Ok(())) => panic!("late preparation was accepted after timeout"),
                Poll::Pending => panic!("preparation did not return after release"),
            };
            // Match the patch's `let _ = sender.send(...)`: discard the payload.
            assert_eq!(counts.drops.load(Relaxed), 0);
            drop(rejected);
            assert_eq!(counts.drops.load(Relaxed), 1);
            assert_eq!(counts.polls.load(Relaxed), 0);
        }

        #[test]
        fn prepared_hook_runs_when_published_before_deadline() {
            let (_fire, deadline) = oneshot::channel(); // Live but never signalled.
            let (publish, prepared) = oneshot::channel();
            let entered_wait = Cell::new(false);
            let counts = Arc::new(JsCounts::default());
            let mut caller = std::pin::pin!(awaitBeforeHook(
                manual_deadline(deadline),
                await_prepared(prepared, &entered_wait),
                || panic!("deadline was not signalled"),
            ));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(caller.as_mut().poll(&mut cx).is_pending());
            assert!(entered_wait.get());

            assert!(publish.send((JsProbe(counts.clone()), 0_i64)).is_ok());
            assert_eq!(counts.polls.load(Relaxed), 0, "publishing must not poll JS");
            assert_eq!(caller.as_mut().poll(&mut cx), Poll::Ready(Ok(HOOK_VALUE)));
            assert_eq!(counts.polls.load(Relaxed), 1);
            assert_eq!(counts.drops.load(Relaxed), 1);
        }

        #[test]
        fn biased_deadline_discards_a_buffered_prepare_result() {
            let (fire, deadline) = oneshot::channel();
            let (publish, prepared) = oneshot::channel();
            let entered_wait = Cell::new(false);
            let counts = Arc::new(JsCounts::default());
            let mut caller = std::pin::pin!(awaitBeforeHook(
                manual_deadline(deadline),
                await_prepared(prepared, &entered_wait),
                || DEADLINE.to_string(),
            ));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(caller.as_mut().poll(&mut cx).is_pending());
            assert!(entered_wait.get());

            // Make both inputs ready without polling the caller in between.
            assert!(publish.send((JsProbe(counts.clone()), 0_i64)).is_ok());
            fire.send(()).expect("deadline receiver should still be live");
            assert_eq!(counts.drops.load(Relaxed), 0);
            assert_eq!(
                caller.as_mut().poll(&mut cx),
                Poll::Ready(Err(DEADLINE.to_string())),
            );
            assert_eq!(counts.polls.load(Relaxed), 0);
            assert_eq!(counts.drops.load(Relaxed), 1);
        }
    }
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
