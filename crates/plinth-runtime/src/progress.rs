//! Progress events. The desktop implements [`ProgressSink`] and forwards each event as the
//! Tauri event `task://progress`; the CLI prints them.

use std::sync::Mutex;

use plinth_core::msg::Coded;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Download,
    Import,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Waiting for a free download slot (at most 2 files run at once).
    Queued,
    Starting,
    Downloading,
    Paused,
    /// Hashing is the current step (import) or the last step before the file is stored.
    Verifying,
    /// Moving the verified file into the store.
    Importing,
    Done,
    /// Nothing to do: the store already had the content.
    Skipped,
    Failed,
    Cancelled,
}

impl TaskState {
    pub fn is_final(self) -> bool {
        matches!(self, TaskState::Done | TaskState::Skipped | TaskState::Failed | TaskState::Cancelled)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskProgress {
    pub task_id: String,
    pub kind: TaskKind,
    pub state: TaskState,
    /// What the user sees, e.g. `owner/repo/file.gguf`.
    pub label: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// Smoothed bytes per second; 0 when not transferring.
    pub rate_bps: u64,
    pub eta_secs: Option<u64>,
    /// Endpoint currently serving the download.
    pub endpoint: Option<String>,
    /// Why paused, why failed, what was skipped: a message code with its parameters (the UI words it; `Coded::english` is for the CLI).
    pub message: Option<Coded>,
}

/// Receives progress. Must be cheap and must not block: it is called from download tasks.
pub trait ProgressSink: Send + Sync {
    fn emit(&self, progress: &TaskProgress);
}

/// Ignores everything.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullSink;

impl ProgressSink for NullSink {
    fn emit(&self, _progress: &TaskProgress) {}
}

/// Forwards to a closure, for example `|p| app.emit("task://progress", p)`.
pub struct FnSink<F: Fn(&TaskProgress) + Send + Sync>(pub F);

impl<F: Fn(&TaskProgress) + Send + Sync> ProgressSink for FnSink<F> {
    fn emit(&self, progress: &TaskProgress) {
        (self.0)(progress)
    }
}

/// Keeps every event, for tests.
#[derive(Default)]
pub struct CollectSink(pub Mutex<Vec<TaskProgress>>);

impl ProgressSink for CollectSink {
    fn emit(&self, progress: &TaskProgress) {
        self.0.lock().unwrap().push(progress.clone());
    }
}

impl CollectSink {
    pub fn events(&self) -> Vec<TaskProgress> {
        self.0.lock().unwrap().clone()
    }
}
