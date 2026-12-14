use operit_host_api::HostManager::HostManager;
use operit_tools::tools::packTool::RuntimePackageManager::RuntimePackageManager;
use operit_tools::tools::AIToolHandler::AIToolHandler;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Holds the ToolPkg execution dependencies owned by one runtime instance.
#[derive(Clone)]
pub struct ToolPkgBridgeRuntime {
    tool_handler: AIToolHandler,
    host_manager: HostManager,
}

impl ToolPkgBridgeRuntime {
    /// Creates bridge runtime state for one application runtime.
    pub fn new(tool_handler: AIToolHandler, host_manager: HostManager) -> Self {
        Self {
            tool_handler,
            host_manager,
        }
    }

    /// Returns a snapshot of this runtime's package manager.
    pub fn package_manager(&self) -> RuntimePackageManager {
        self.tool_handler
            .getOrCreatePackageManager()
            .lock()
            .expect("package manager mutex poisoned")
            .clone()
    }

    /// Returns this runtime's tool handler.
    pub fn tool_handler(&self) -> AIToolHandler {
        self.tool_handler.clone()
    }

    /// Returns the host capabilities attached to this ToolPkg runtime.
    pub fn host_manager(&self) -> HostManager {
        self.host_manager.clone()
    }
}

/// Carries enqueue time and event identity through the existing single-consumer queue.
struct QueuedNotification {
    task_name: String,
    enqueued_at: Instant,
    task: Box<dyn FnOnce() -> operit_plugin_sdk::javascript::JsExecutionFuture<()> + Send>,
}

struct NotificationQueue {
    sender: tokio::sync::mpsc::UnboundedSender<QueuedNotification>,
    pending: std::sync::Arc<AtomicU64>,
}

/// Enqueues notifications in order on one Host-owned asynchronous consumer.
pub fn scheduleToolPkgNotification(
    task_name: impl Into<String>,
    task: impl FnOnce() -> operit_plugin_sdk::javascript::JsExecutionFuture<()> + Send + 'static,
) {
    let task_name = task_name.into();
    static QUEUE: std::sync::OnceLock<Result<NotificationQueue, String>> = std::sync::OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<QueuedNotification>();
        let pending = std::sync::Arc::new(AtomicU64::new(0));
        let consumer_pending = pending.clone();
        operit_host_api::HostManager::defaultHostRuntimeTaskSchedulerHost()
            .scheduleHostRuntimeAsyncTask(
                "operit-toolpkg-notifications",
                Box::new(move || {
                    Box::pin(async move {
                        while let Some(notification) = receiver.recv().await {
                            consumer_pending.fetch_sub(1, Ordering::Relaxed);
                            let queue_wait_ms = notification.enqueued_at.elapsed().as_millis();
                            if queue_wait_ms >= 250 {
                                operit_util::AppLogger::AppLogger::trace(
                                    "ToolPkgHookTrace",
                                    &format!(
                                        "notification.queue_wait task={} waitMs={} backlog={}",
                                        notification.task_name,
                                        queue_wait_ms,
                                        receiver.len(),
                                    ),
                                );
                            }
                            let started = Instant::now();
                            (notification.task)().await;
                            let work_ms = started.elapsed().as_millis();
                            if work_ms >= 100 {
                                operit_util::AppLogger::AppLogger::trace(
                                    "ToolPkgHookTrace",
                                    &format!(
                                        "notification.elapsed task={} waitMs={} workMs={} backlog={}",
                                        notification.task_name, queue_wait_ms, work_ms, receiver.len(),
                                    ),
                                );
                            }
                        }
                    })
                }),
            )
            .map_err(|error| error.to_string())?;
        Ok(NotificationQueue { sender, pending })
    });
    let result = match queue {
        Ok(queue) => {
            let notification = QueuedNotification {
                task_name: task_name.clone(),
                enqueued_at: Instant::now(),
                task: Box::new(task),
            };
            let queued = queue.pending.fetch_add(1, Ordering::Relaxed) + 1;
            let sent = queue.sender.send(notification).map_err(|error| {
                queue.pending.fetch_sub(1, Ordering::Relaxed);
                error.to_string()
            });
            if sent.is_ok() && queued >= 8 && queued.is_power_of_two() {
                operit_util::AppLogger::AppLogger::trace(
                    "ToolPkgHookTrace",
                    &format!("notification.queue_depth task={task_name} depth={queued}"),
                );
            }
            sent
        }
        Err(error) => Err(error.clone()),
    };
    if let Err(error) = result {
        operit_util::AppLogger::AppLogger::e(
            "ToolPkgHookBridge",
            &format!("enqueue {task_name} failed: {error}"),
        );
    }
}
