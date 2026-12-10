//! Plinth core.
//!
//! Three independent pieces, see `docs/adr/0001-core-layout.md`:
//!
//! * [`cas`]: content-addressed store with hardlink import and materialization.
//! * [`manifest`]: declarative model variants and the fetch plan against a store.
//! * [`fingerprint`]: build stamps that bind a derived artifact to its inputs.
//!
//! Three file names are read here because more than one crate pairs them: [`shard`] (the parts of a
//! split GGUF), [`projector`] (a vision model's `mmproj`) and [`native`] (a native model pack and the
//! companion files it reads beside it).
//!
//! [`appupdate`] reads the release manifest and decides what the running Linux package may do with a
//! newer release: the AppImage verifies and replaces itself, the `.deb` is only downloaded for `apt`.

pub mod appupdate;
pub mod cas;
pub mod error;
pub mod fingerprint;
pub mod hash;
pub mod manifest;
pub mod msg;
pub mod native;
pub mod origin;
pub mod projector;
pub mod redact;
pub mod shard;
pub mod tmpl;

pub use error::{Error, Result};
