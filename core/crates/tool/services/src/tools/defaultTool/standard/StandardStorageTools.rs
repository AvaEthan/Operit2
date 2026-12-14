#![allow(non_snake_case)]

use super::ToolArguments::{decodeArguments, RequestArguments};
use operit_vfs::VfsPath;
use crate::tools::ToolInvocation::prepareInvocation;
use crate::tools::ToolResultDataClasses::{StorageRequestResultData, ToolResultData};
use crate::ToolExecutionManager::{
    PreparedToolInvocation, SharedToolExecutor, ToolCall, ToolEffect, ToolInvocationContext,
};
use operit_plugin_sdk::js_sdk::storage::StorageRequest;

use operit_store::SyncOperationStore::SyncOperationStore;
use operit_util::RuntimeStorageLayout::RUNTIME_SYNC_DIR_PATH;
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Executes owner-authenticated storage operations through the registered tool pipeline.
pub(crate) struct StorageToolExecutor;

impl SharedToolExecutor for StorageToolExecutor {
    fn prepare<'a>(
        &'a self,
        request: &'a ToolCall,
        context: &'a ToolInvocationContext,
        checkAccess: bool,
    ) -> Result<PreparedToolInvocation<'a>, String> {
        let args: RequestArguments<StorageRequest> = decodeArguments(request)?;
        let effect = match &args.request {
            StorageRequest::PreferencesData { .. }
            | StorageRequest::PreferencesBeginEdit { .. }
            | StorageRequest::PreferencesCancelEdit { .. }
            | StorageRequest::GetMany { .. }
            | StorageRequest::Query { .. }
            | StorageRequest::Get { .. }
            | StorageRequest::List { .. }
            | StorageRequest::Close { .. } => ToolEffect::READ,
            _ => ToolEffect::WRITE,
        };
        Ok(prepareInvocation(
            request,
            checkAccess,
            effect,
            async move {
                let result = executePluginStorage(args.request, context).await?;
                Ok(ToolResultData::StorageRequestResultData(result))
            },
        ))
    }
}

/// Executes plugin storage through the current engine's owned session and runtime Hosts.
pub(crate) async fn executePluginStorage(
    mut request: StorageRequest,
    context: &ToolInvocationContext,
) -> Result<StorageRequestResultData, String> {
    let (operation, group) = storageOperation(&request);
    let owner = context.requirePluginOwner()?;
    let startedAt = Instant::now();
    let mut timing = StorageTiming::default();
    let result = (|| -> Result<StorageRequestResultData, String> {
        let hosts = context.host().getContext();
        let storage = hosts.runtimeStorageHost.ok_or("RuntimeStorageHost is not registered")?;
        if let StorageRequest::Open { path, .. } | StorageRequest::OpenPreferences { path, .. } = &mut request {
            *path = resolve_plugin_storage_path(path)?;
        }
        let session = &context.host().storageSession;
        let response = if session.isPreferencesRequest(&request).map_err(|error| error.to_string())? {
            timedStorageCall(&mut timing.session_us, || session.requestPreferences(storage, request))
        } else {
            let sqlite = hosts.runtimeSqliteHost.ok_or("RuntimeSqliteHost is not registered")?;
            let deviceId = timedStorageCall(&mut timing.device_id_us, || {
                SyncOperationStore::new(storage.clone(), RUNTIME_SYNC_DIR_PATH).localDeviceId()
            }).map_err(|error| error.to_string())?;
            timedStorageCall(&mut timing.session_us, || session.request(sqlite, storage, request, &deviceId))
        }.map_err(|error| error.to_string())?;
        Ok(StorageRequestResultData::from(response))
    })();
    timing.total_us = startedAt.elapsed().as_micros() as u64;
    recordStorageRequest(&owner, operation, group, timing, result.is_ok());
    result
}

/// Coarse request names and groups never include SQL, paths, keys, or stored values.
fn storageOperation(request: &StorageRequest) -> (&'static str, usize) {
    match request {
        StorageRequest::Open { .. } => ("open", 2),
        StorageRequest::OpenPreferences { .. } => ("open_preferences", 3),
        StorageRequest::PreferencesSchema { .. } => ("preferences_schema", 3),
        StorageRequest::PreferencesData { .. } => ("preferences_data", 3),
        StorageRequest::PreferencesBeginEdit { .. } => ("preferences_begin_edit", 3),
        StorageRequest::PreferencesFinishEdit { .. } => ("preferences_finish_edit", 3),
        StorageRequest::PreferencesCancelEdit { .. } => ("preferences_cancel_edit", 3),
        StorageRequest::Close { .. } => ("close", 2),
        StorageRequest::Query { .. } => ("query", 0),
        StorageRequest::Execute { .. } => ("execute", 1),
        StorageRequest::Transaction { .. } => ("transaction", 1),
        StorageRequest::DefineTable { .. } => ("define_table", 1),
        StorageRequest::Get { .. } => ("get", 0),
        StorageRequest::GetMany { .. } => ("get_many", 0),
        StorageRequest::List { .. } => ("list", 0),
        StorageRequest::Changes { .. } => ("changes", 0),
        StorageRequest::Commit { .. } => ("commit", 1),
    }
}

#[derive(Clone, Copy, Default)]
struct StorageTiming {
    total_us: u64,
    device_id_us: u64,
    session_us: u64,
}

/// Include failed calls in the same timing bucket as successful calls.
fn timedStorageCall<T>(elapsed: &mut u64, call: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = call();
    *elapsed = start.elapsed().as_micros() as u64;
    result
}

#[derive(Clone, Default)]
struct StorageOwnerStats {
    count: u64,
    failures: u64,
    sums: StorageTiming,
    max_us: u64,
    groups: [u64; 4],
    operations: BTreeMap<&'static str, u64>,
}

impl StorageOwnerStats {
    /// Copy one coherent cumulative snapshot for every 128 completed requests.
    fn update(&mut self, operation: &'static str, group: usize, timing: StorageTiming, success: bool) -> Option<Self> {
        self.count += 1;
        self.failures += u64::from(!success);
        self.sums.total_us += timing.total_us;
        self.sums.device_id_us += timing.device_id_us;
        self.sums.session_us += timing.session_us;
        self.max_us = self.max_us.max(timing.total_us);
        self.groups[group] += 1;
        *self.operations.entry(operation).or_default() += 1;
        (self.count % 128 == 0).then(|| self.clone())
    }
}

/// Never hold the registry lock across storage, formatting, or logger calls.
fn recordStorageRequest(owner: &str, operation: &'static str, group: usize, timing: StorageTiming, success: bool) {
    static STATS: OnceLock<Mutex<BTreeMap<String, StorageOwnerStats>>> = OnceLock::new();
    let snapshot = {
        let mut registry = STATS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        let stats = match registry.get_mut(owner) {
            Some(stats) => stats,
            None => registry.entry(owner.to_owned()).or_default(),
        };
        stats.update(operation, group, timing, success)
    };
    if timing.total_us >= 100_000 {
        operit_util::AppLogger::AppLogger::trace("StorageTrace", &format!(
            "storage_request.slow owner={owner} op={operation} elapsedMs={} deviceIdUs={} sessionUs={} outcome={}",
            timing.total_us / 1000, timing.device_id_us, timing.session_us,
            if success { "ok" } else { "error" },
        ));
    }
    if let Some(stats) = snapshot {
        let operations = stats.operations.iter().map(|(name, count)| format!("{name}:{count}"))
            .collect::<Vec<_>>().join(",");
        let [reads, writes, openClose, preferences] = stats.groups;
        operit_util::AppLogger::AppLogger::trace("StorageTrace", &format!(
            "storage_request.total owner={owner} count={} failures={} totalMs={} averageUs={} maxMs={} deviceIdUs={} sessionUs={} reads={reads} writes={writes} openClose={openClose} preferences={preferences} ops={operations}",
            stats.count, stats.failures, stats.sums.total_us / 1000, stats.sums.total_us / stats.count,
            stats.max_us / 1000, stats.sums.device_id_us, stats.sums.session_us,
        ));
    }
}

#[cfg(test)]
mod storage_trace_tests {
    use super::*;

    #[test]
    fn cumulative_snapshots_preserve_submillisecond_calls_and_errors() {
        let mut stats = StorageOwnerStats::default();
        let timing = StorageTiming { total_us: 800, device_id_us: 35, session_us: 700 };
        for i in 1..=256 {
            let group = i % 4;
            let snapshot = stats.update(["get", "commit", "close", "preferences_data"][group], group, timing, group != 1);
            assert_eq!(snapshot.is_some(), i % 128 == 0);
            if let Some(s) = snapshot {
                assert_eq!(s.count, i as u64);
                assert_eq!(s.groups, [s.count / 4; 4]);
                assert_eq!(s.operations.values().sum::<u64>(), s.count);
                assert_eq!(s.failures, s.count / 4);
                assert_eq!(s.sums.total_us, s.count * 800);
                assert_eq!(s.sums.device_id_us, s.count * 35);
                assert_eq!(s.sums.session_us, s.count * 700);
                assert_eq!(s.max_us, 800);
            }
        }
    }
}

/// Converts virtual addresses and logical storage keys to one validated runtime storage identity.
pub(crate) fn resolve_plugin_storage_path(
    path: &str,
) -> Result<String, String> {
    let normalized = path.replace('\\', "/");
    if normalized.starts_with("runtime/") {
        let path = VfsPath::runtimeDataPath(&normalized)?;
        let relative = VfsPath::relativePath("/operitapp/data", &path)?.ok_or("Storage path is outside runtime data")?;
        return Ok(format!("runtime/{relative}"));
    }
    for root in ["/app/data", "/operitapp/data"] {
        if normalized != root && !normalized.starts_with(&format!("{root}/")) { continue; }
        let relative = VfsPath::relativePath(root, &normalized)
            .map_err(|error| error.to_string())?;
        if let Some(relative) = relative {
            return Ok(format!("runtime/{relative}"));
        }
    }
    Err("Storage path must use a runtime VFS address or a registered runtime/ storage key".into())
}
