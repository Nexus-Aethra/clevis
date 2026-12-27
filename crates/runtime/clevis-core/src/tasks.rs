use clevis_rpc::{RpcError, RpcResponse, TaskInfo, RPC_VERSION};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::CoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum TaskState {
    Pending = 0,
    Running = 1,
    Finished = 2,
    Cancelled = 3,
    Failed = 4,
}

impl TaskState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Finished => "finished",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    pub fn as_u32(self) -> u32 {
        self as u32
    }

    fn is_terminal(self) -> bool {
        matches!(self, Self::Finished | Self::Cancelled | Self::Failed)
    }
}

struct TaskRecord {
    id: u64,
    caller_id: String,
    service: String,
    method: String,
    state: TaskState,
    cancel: Arc<AtomicBool>,
    response: Option<RpcResponse>,
}

#[derive(Default)]
struct TaskTable {
    records: HashMap<u64, TaskRecord>,
}

pub struct TaskManager {
    table: Mutex<TaskTable>,
    notify: Condvar,
    next_id: std::sync::atomic::AtomicU64,
}

impl Default for TaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskManager {
    pub fn new() -> Self {
        Self {
            table: Mutex::new(TaskTable::default()),
            notify: Condvar::new(),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }

    pub fn allocate(&self, caller_id: &str, service: &str, method: &str) -> (u64, Arc<AtomicBool>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        if table.records.len() > 512 {
            let removable: Vec<u64> = table
                .records
                .iter()
                .filter(|(_, record)| record.state.is_terminal())
                .map(|(id, _)| *id)
                .collect();
            for key in removable {
                if table.records.len() <= 256 {
                    break;
                }
                table.records.remove(&key);
            }
        }
        table.records.insert(
            id,
            TaskRecord {
                id,
                caller_id: caller_id.to_string(),
                service: service.to_string(),
                method: method.to_string(),
                state: TaskState::Pending,
                cancel: cancel.clone(),
                response: None,
            },
        );
        (id, cancel)
    }

    pub fn try_start(&self, id: u64, cancel: &AtomicBool) -> bool {
        let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        let Some(record) = table.records.get_mut(&id) else {
            return false;
        };
        if record.state != TaskState::Pending || cancel.load(Ordering::Acquire) {
            return false;
        }
        record.state = TaskState::Running;
        true
    }

    pub fn cancel(&self, id: u64) -> Option<bool> {
        let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        let record = table.records.get_mut(&id)?;
        if record.state.is_terminal() {
            return Some(false);
        }
        record.cancel.store(true, Ordering::Release);
        let was_pending = record.state == TaskState::Pending;
        if was_pending {
            record.state = TaskState::Cancelled;
            record.response = Some(error_response(
                id,
                "CANCELLED",
                "task cancelled before start",
            ));
        }
        drop(table);
        self.notify.notify_all();
        Some(was_pending || record_was_running(id, &self.table))
    }

    pub fn complete(&self, id: u64, response: RpcResponse, failed: bool, cancelled: bool) {
        let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(record) = table.records.get_mut(&id) {
            if cancelled {
                record.state = TaskState::Cancelled;
                record.response = Some(error_response(id, "CANCELLED", "task cancelled"));
            } else if failed {
                record.state = TaskState::Failed;
                record.response = Some(response);
            } else {
                record.state = TaskState::Finished;
                record.response = Some(response);
            }
        }
        drop(table);
        self.notify.notify_all();
    }

    /// Cancels every non-terminal task owned by a disconnected remote worker.
    pub fn cancel_owner(&self, owner_id: &str) -> usize {
        let mut cancelled = 0usize;
        let mut notify = false;
        {
            let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
            for record in table.records.values_mut() {
                if record.caller_id != owner_id || record.state.is_terminal() {
                    continue;
                }
                record.cancel.store(true, Ordering::Release);
                if record.state == TaskState::Pending {
                    record.state = TaskState::Cancelled;
                    record.response = Some(error_response(
                        record.id,
                        "CANCELLED",
                        "worker stopped before task started",
                    ));
                }
                cancelled += 1;
                notify = true;
            }
        }
        if notify {
            self.notify.notify_all();
        }
        cancelled
    }

    pub fn state(&self, id: u64) -> Option<TaskState> {
        let table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        table.records.get(&id).map(|record| record.state)
    }

    pub fn owner(&self, id: u64) -> Option<String> {
        let table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        table
            .records
            .get(&id)
            .map(|record| record.caller_id.clone())
    }

    /// Waits until the task reaches a terminal state. Returns a timeout error
    /// when a timeout is supplied and expires while the task is still active.
    pub fn await_task(&self, id: u64, timeout: Option<Duration>) -> Result<RpcResponse, CoreError> {
        let deadline = timeout.map(|value| std::time::Instant::now() + value);
        let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let record = table
                .records
                .get(&id)
                .ok_or_else(|| CoreError::NotFound(format!("task {id}")))?;
            if record.state.is_terminal() {
                return Ok(record
                    .response
                    .clone()
                    .unwrap_or_else(|| error_response(id, "TASK_ERROR", "task has no response")));
            }
            if let Some(deadline) = deadline {
                let now = std::time::Instant::now();
                if now >= deadline {
                    return Err(CoreError::Timeout(format!("task {id}")));
                }
                let (guard, _) = self
                    .notify
                    .wait_timeout(table, deadline.saturating_duration_since(now))
                    .unwrap_or_else(|e| e.into_inner());
                table = guard;
            } else {
                table = self.notify.wait(table).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    pub fn infos(&self) -> Vec<TaskInfo> {
        let table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        let mut infos: Vec<TaskInfo> = table
            .records
            .values()
            .map(|record| TaskInfo {
                id: record.id,
                caller_id: record.caller_id.clone(),
                service: record.service.clone(),
                method: record.method.clone(),
                state: record.state.as_str().into(),
            })
            .collect();
        infos.sort_by_key(|info| info.id);
        infos
    }
}

fn record_was_running(id: u64, table: &Mutex<TaskTable>) -> bool {
    // Kept as a helper to avoid holding the mutex while notifying; cancellation
    // of a running task is best-effort because native plugin calls cannot be
    // preempted safely.
    let table = table.lock().unwrap_or_else(|e| e.into_inner());
    table
        .records
        .get(&id)
        .map(|record| record.state == TaskState::Running)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_manager_allocates_awaits_and_cancels() {
        let manager = TaskManager::new();
        let (id, cancel) = manager.allocate("demo", "/demo/a", "ping");
        assert_eq!(manager.state(id), Some(TaskState::Pending));
        assert!(manager.try_start(id, &cancel));
        assert_eq!(manager.state(id), Some(TaskState::Running));
        let response = RpcResponse {
            version: RPC_VERSION,
            id,
            ok: true,
            payload: b"ok".to_vec(),
            error: None,
        };
        manager.complete(id, response.clone(), false, false);
        let result = manager
            .await_task(id, Some(Duration::from_millis(10)))
            .unwrap();
        assert_eq!(result.payload, b"ok");

        let (pending_id, cancel) = manager.allocate("demo", "/demo/a", "ping");
        assert_eq!(manager.owner(pending_id), Some("demo".into()));
        assert_eq!(manager.cancel(pending_id), Some(true));
        assert!(!manager.try_start(pending_id, &cancel));
        let cancelled = manager
            .await_task(pending_id, Some(Duration::from_millis(10)))
            .unwrap();
        assert!(!cancelled.ok);
        assert_eq!(cancelled.error.unwrap().code, "CANCELLED");
        assert_eq!(manager.cancel(pending_id), Some(false));

        let (running_id, cancel) = manager.allocate("demo", "/demo/a", "slow");
        assert!(manager.try_start(running_id, &cancel));
        manager.cancel(running_id);
        assert!(cancel.load(Ordering::Acquire));
        manager.complete(running_id, response, false, true);
        assert_eq!(manager.state(running_id), Some(TaskState::Cancelled));
        assert!(manager
            .await_task(999, Some(Duration::from_millis(1)))
            .is_err());
    }
}

pub fn error_response(id: u64, code: &str, message: &str) -> RpcResponse {
    RpcResponse {
        version: RPC_VERSION,
        id,
        ok: false,
        payload: Vec::new(),
        error: Some(RpcError::new(code, message)),
    }
}
