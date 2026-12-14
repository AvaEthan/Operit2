//! Diagnostic build only. The scheduler scopes this trace to one actual owner poll.
use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::time::Instant;

thread_local! {
    static ACTIVE: RefCell<Option<JsPollTrace>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct Snapshot {
    state: u64,
    sequence: u64,
    started: u64,
    completed: u64,
    callbacks: u64,
    last_depth: usize,
    longest: u128,
    active_since: Option<Instant>,
    stage: &'static str,
    call: Option<String>,
}

/// One trace per state task. A suspended request can continue in another poll.
#[derive(Clone, Default)]
pub struct JsPollTrace(Arc<Mutex<Snapshot>>);

impl JsPollTrace {
    /// Installs this task only while executing its poll. Restores nested scopes on unwind.
    pub fn poll<R>(&self, run: impl FnOnce() -> R) -> R {
        struct Restore(Option<JsPollTrace>);
        impl Drop for Restore {
            fn drop(&mut self) {
                ACTIVE.with(|slot| slot.replace(self.0.take()));
            }
        }
        if let Ok(mut s) = self.0.lock() {
            s.started = 0;
            s.completed = 0;
            s.longest = 0;
            s.callbacks = 0;
            if s.active_since.is_some() {
                s.active_since = Some(Instant::now());
            }
        }
        let _restore = Restore(ACTIVE.with(|slot| slot.replace(Some(self.clone()))));
        run()
    }

    /// Reports the latest dequeue depth and execution time inside this poll only.
    pub fn summary(&self) -> String {
        let Ok(s) = self.0.lock() else {
            return " trace=unavailable".into();
        };
        let active = s
            .active_since
            .map_or(0, |start| start.elapsed().as_millis());
        format!(" jsDiag=2081 state={} seq={} started={} completed={} maxSliceMs={} activeMs={} lastDepth={} callbacks={} node={} startCall={}",
            s.state, s.sequence, s.started, s.completed, s.longest.max(active), active,
            s.last_depth, s.callbacks, s.stage, s.call.as_deref().unwrap_or("-"))
    }

    fn update(f: impl FnOnce(&mut Snapshot)) {
        ACTIVE.with(|slot| {
            if let Some(trace) = slot.borrow().as_ref() {
                if let Ok(mut s) = trace.0.lock() {
                    f(&mut s);
                }
            }
        });
    }

    /// Identifies a state before its factory executes.
    pub fn opening(state: u64) {
        Self::update(|s| {
            s.state = state;
            s.stage = "factory";
        });
    }

    /// Samples queue depth after removal, with no extra shadow queue or admission counter.
    pub fn begin(depth: usize, kind: &'static str) {
        Self::update(|s| {
            s.sequence += 1;
            s.started += 1;
            s.last_depth = depth;
            s.stage = kind;
            s.active_since = Some(Instant::now());
            s.call = None;
        });
    }

    /// Retains only the host-generated call ID of a start request, never callback arguments.
    pub fn start_call(id: &str) {
        Self::update(|s| {
            s.call = Some(id.to_owned());
            s.stage = "start";
        });
    }

    /// Marks the next operation before entering potentially synchronous JavaScript.
    pub fn node(stage: &'static str) {
        Self::update(|s| {
            s.stage = stage;
            if stage == "callback" {
                s.callbacks += 1;
            }
        });
    }

    /// Finishes the active request without charging time spent suspended between polls.
    pub fn finish() {
        Self::update(|s| {
            if let Some(start) = s.active_since.take() {
                s.longest = s.longest.max(start.elapsed().as_millis());
                s.completed += 1;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_a_burst_and_a_suspended_request_separately() {
        let trace = JsPollTrace::default();
        trace.poll(|| {
            JsPollTrace::opening(42);
            for depth in (0..4).rev() {
                JsPollTrace::begin(depth, "enqueue");
                JsPollTrace::finish();
            }
            JsPollTrace::begin(7, "enqueue");
            JsPollTrace::start_call("operit_call_test");
            JsPollTrace::node("callback");
            assert!(trace
                .summary()
                .contains("state=42 seq=5 started=5 completed=4"));
            let sample =
                std::thread::scope(|scope| scope.spawn(|| trace.summary()).join().unwrap());
            assert!(
                sample.contains("lastDepth=7 callbacks=1 node=callback startCall=operit_call_test")
            );
        });
        JsPollTrace::node("outside");
        trace.poll(|| {
            assert!(trace.summary().contains("callbacks=0 node=callback"));
            JsPollTrace::finish();
            assert!(trace.summary().contains("seq=5 started=0 completed=1"));
        });
    }

    #[test]
    fn nested_owners_restore_the_outer_trace() {
        let outer = JsPollTrace::default();
        let inner = JsPollTrace::default();
        outer.poll(|| {
            JsPollTrace::opening(11);
            inner.poll(|| JsPollTrace::opening(12));
            JsPollTrace::node("invoke");
        });
        assert!(outer.summary().contains("state=11"));
        assert!(outer.summary().contains("node=invoke"));
        assert!(inner.summary().contains("state=12"));
        assert!(inner.summary().contains("node=factory"));
    }
}
