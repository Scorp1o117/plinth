//! Plinth runtime: hardware profile, resumable downloader into the content store, library root
//! layout and settings. See `docs/adr/0002-release-architecture.md` ("plinth-runtime").
//!
//! The crate is async (tokio) only where it talks to the network; the hardware probe, settings
//! and library import are plain synchronous calls that a Tauri command can run on a blocking thread.

#[doc(hidden)]
pub mod cache_guard;
pub mod budget;
pub mod dialogs;
pub mod digests;
pub mod download;
pub mod error;
pub mod filelock;
pub mod gguf_peek;
pub mod hardware;
pub mod library;
pub mod local_peer;
pub mod local_token;
pub mod netdiag;
pub mod progress;
pub mod recycle;
pub mod secrets;
pub mod settings;
pub(crate) mod util;

pub use download::{
    AssetRequest, DownloadHandle, DownloadOutcome, DownloadPlacement, DownloadRequest, Downloader, DownloaderConfig,
};
pub use error::{Error, Result};
pub use hardware::{GpuClass, HardwareProfile, HardwareSummary};
pub use library::{scan_import, ImportCandidate, ImportPlacement, ImportReport, ImportScan, Library, ModelFormat, StandardSplitNotListed};
pub use progress::{ProgressSink, TaskKind, TaskProgress, TaskState};
pub use settings::{EngineLimits, Settings, SettingsStore};
pub use util::link_count;
pub use library::{RemovalFile, RemovalOutcome, RemovalPlan};
pub use library::{
    move_library, plan_move, plan_move_with, partial_downloads, partial_names, external_imports, CancelToken, CollectMoveSink,
    ExternalImport, MoveError, MoveLock, MoveOptions, MoveOutcome, MovePlan, MoveProgress, MoveSink, MoveState, NullMoveSink,
};
