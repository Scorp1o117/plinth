//! Plinth hub: judge any Hugging Face model without downloading it.
//!
//! Given a repo id and revision the hub tells which files it has (sizes, LFS SHA-256), what the model is
//! (architecture, layers, heads, context, experts, quantisation), which engine can run it, and about how
//! much VRAM, RAM and disk it needs on a given PC. It reads only the file list, small config files and file
//! headers (HTTP Range). See `docs/adr/0002-release-architecture.md` and this crate's README.
//!
//! * [`client`]: endpoint list with fallback, timeouts, retries, byte accounting.
//! * [`repo`]: file listing and grouping (GGUF splits, mmproj, safetensors shards).
//! * [`gguf`], [`safetensors`], [`hfconfig`]: header parsers (pure).
//! * [`remote`]: header reads over HTTP Range.
//! * [`discovery`]: quantised variants of a model, trending and most-downloaded GGUF lists.
//! * [`compat`]: engine support from the pinned llama.cpp architecture list.
//! * [`estimate`]: weights, KV cache, overhead, offload and context recommendation.
//! * [`probe`]: all of the above for one repository.
//! * [`registry`]: the registry-neutral surface a probe uses (Hugging Face and ModelScope).
//! * [`modelscope`]: the ModelScope client (search, detail, file list, header reads).
//! * [`source`]: registry addresses (`modelscope:…`, `modelrepo:…`, modelscope.cn pages).
//! * [`plan`]: which source supplies each plan file, and why a fallback happened.
//! * [`catalog`]: the offline catalog snapshot and starter picks per VRAM tier.

pub mod catalog;
pub mod client;
pub mod compat;
pub mod discovery;
pub mod error;
pub mod estimate;
pub mod gguf;
pub mod hfconfig;
pub mod modelscope;
pub mod plan;
pub mod probe;
pub mod registry;
pub mod source;
pub mod remote;
pub mod repo;
pub mod safetensors;
pub mod util;

pub use client::{HfClient, HubConfig, Secret, Usage};
pub use modelscope::{MsClient, MsConfig};
pub use source::{parse_repo_address, RepoAddress, RepoSource};
pub use error::{HubError, Result};
pub use estimate::{Hardware, KvType};
pub use probe::{probe, ProbeOptions, ProbeReport};
