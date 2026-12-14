//! Limit retained tool payloads before fan-out, then isolate per-runtime owners.
use operit_util::{
    nova_lanes::{Pool, Task},
    AppLogger::AppLogger,
};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
const TRACE: &str = "ToolPkgHookTrace";
static INGRESS: Mutex<(usize, usize)> = Mutex::new((0, 0));
pub(super) struct Reservation(usize);
impl Drop for Reservation {
    fn drop(&mut self) {
        let mut state = INGRESS.lock().unwrap_or_else(|e| e.into_inner());
        state.0 -= 1;
        state.1 -= self.0;
    }
}
pub(super) fn reserve(bytes: usize, id: u64) -> Option<Reservation> {
    let mut state = INGRESS.lock().unwrap_or_else(|e| e.into_inner());
    if state.0 >= 256 || bytes > (16usize << 20).saturating_sub(state.1) {
        drop(state);
        AppLogger::e(
            TRACE,
            &format!("observer.gap stage=ingress notificationId={id} bytes={bytes}"),
        );
        return None;
    }
    state.0 += 1;
    state.1 += bytes;
    Some(Reservation(bytes))
}
fn schedule(task: Task) -> Result<(), String> {
    operit_host_api::HostManager::defaultHostRuntimeTaskSchedulerHost()
        .scheduleHostRuntimeAsyncTask("nova-observer", task)
        .map_err(|e| e.to_string())
}
fn failed(e: &str) {
    AppLogger::e(TRACE, &format!("observer.gap stage=schedule error={e}"));
}
pub(super) fn enqueue(
    instance: usize,
    owner: String,
    id: u64,
    bytes: usize,
    job: impl FnOnce() -> operit_plugin_sdk::javascript::JsExecutionFuture<()> + Send + 'static,
) {
    static POOL: OnceLock<Pool> = OnceLock::new();
    let pool = POOL.get_or_init(|| Pool::new(4, 64, 2 << 20, schedule, failed));
    let key = format!("{instance}:{owner}");
    let begin = Instant::now();
    let pkg = owner.clone();
    let depth=pool.submit(key,bytes,Box::new(move||Box::pin(async move{
 let wait=begin.elapsed().as_millis();let started=Instant::now();
 let work=job();let delay=operit_host_api::HostManager::defaultHostRuntimeTaskSchedulerHost().waitForHostRuntimeDelay(2000);
 if let futures_util::future::Either::Right((timer,unfinished))=futures_util::future::select(work,delay).await {
 if timer.is_ok(){AppLogger::e(TRACE,&format!("observer.soft_timeout package={pkg} notificationId={id} budgetMs=2000"));}
 unfinished.await;
 }
 AppLogger::trace(TRACE,&format!("observer.elapsed package={pkg} notificationId={id} waitMs={wait} workMs={} bytes={bytes}",started.elapsed().as_millis()));
 })));
    match depth {
        None => { AppLogger::e(
            TRACE,
            &format!(
                "observer.gap stage=capacity package={owner} notificationId={id} bytes={bytes}"
            ),
        ); },
        Some(n) if n >= 8 && n.is_power_of_two() => {
            AppLogger::trace(TRACE, &format!("observer.depth package={owner} depth={n}"));
        }
        _ => (),
    }
}
