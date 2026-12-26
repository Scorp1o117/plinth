//! Plinth engines: adapters for local inference engines, a process supervisor and the unified
//! local API gateway. See `docs/adr/0002-release-architecture.md` and this crate's `README.md`.
//!
//! # Disk budget (`PLINTH_MAX_NEW_BYTES`)
//!
//! A hard cap on the new bytes written into a library, used by engine installs and updates (the download and the
//! unpacking both ask before they write and report what they wrote).
//!
//! **Guaranteed:** the cap is per library; it is cumulative over all runs (the ledger `.budget.json` keeps counting
//! until it is deleted); a step asks for its planned bytes before writing and a refusal writes nothing; the planned
//! bytes of steps running at the same time in this process are held back, so they cannot claim the same room.
//!
//! **Not guaranteed:** there is no reservation across processes. A second process on the same library sees only
//! the bytes already written, so two processes can both be told "it fits" and together pass the limit (the one that
//! crosses it stops and removes its output). Bytes already written are not given back when a file is deleted later,
//! and hardlinks are not counted. See `plinth_runtime::budget` and the README for the full list.

pub mod active;
pub mod appcontrol;
pub mod autoload;
pub mod bench;
pub mod adapter;
pub mod attachments;
pub mod audio_sidecar;
pub mod basalt;
pub mod bpdelta;
pub mod build_manifest;
pub mod cache;
pub mod caps;
pub mod contract;
pub mod context;
pub mod control;
pub mod convert;
pub mod cuda_arch;
pub mod derived;
pub mod devices;
pub mod download;
pub mod draft;
pub mod engine_build;
pub mod engine_manifest;
pub mod assets;
pub mod error;
pub mod extract;
pub mod families;
pub mod fit;
pub(crate) mod fsretry;
pub mod install;
pub mod instances;
pub mod gateway;
pub mod gguf;
pub mod gguf_meta;
pub mod gpuplan;
pub mod hardware;
pub mod host;
pub mod hwclass;
pub mod inputs;
pub mod job;
pub mod kvmem;
pub mod kvsupport;
pub mod launchfile;
pub mod library;
pub mod llama_cpp;
pub mod manage;
pub mod metrics;
pub mod modality;
pub mod mirrors;
pub mod multigpu;
pub mod native_step;
pub mod params;
pub mod model_digest;
pub(crate) mod ple_gguf;
pub mod mtp;
pub mod modelmeta;
pub mod net;
pub mod ninfer;
pub mod nvml;
pub mod platform;
pub mod polystrata;
pub mod port;
pub mod qwen4;
#[cfg(test)]
mod qwen4_tests;
#[cfg(test)]
mod ple_step_a_tests;
#[cfg(test)]
mod ple_step_b_tests;
pub mod recommend;
pub(crate) mod reparse;
pub mod routes;
pub mod runner;
pub mod strata;
pub mod supervisor;
pub mod thinking;
pub mod types;
pub mod update;
pub mod vision;
pub mod write_estimate;

pub use adapter::{EngineAdapter, NoProgress, Progress, ProgressEvent};
pub use devices::GpuBinding;
pub use error::{Error, Result};
pub use fit::POLYSTRATA_FREE_RAM_BYTES;
pub use gpuplan::{GpuMemory, GpuPlan, GpuSummary, Supported};
pub use hardware::{Devices, GpuFacts, GpuSet, GpuVendor, HardwareFacts, PreviewProbe, NVIDIA_SMI_QUERY};
pub use hwclass::{AmdFamily, HwClass, IntelKind, NvidiaGen};
pub use library::Library;
pub use types::*;
