//! `yashy.toml`: a deliberately small TOML subset, and the manifest built on it.
//!
//! The workspace builds offline, so there is no `toml` crate here. The subset
//! is documented in `docs/cli.md` as a one-screen grammar: tables, bare and
//! quoted keys, basic and literal strings, integers, booleans, arrays, and
//! comments. There are no inline tables, no multi-line strings and no dates.
//!
//! Two properties matter more than coverage:
//!
//! - **It is total.** Every input returns `Result`; no input panics, and the
//!   1 MiB cap turns "a huge file" into a diagnostic instead of a slow parse.
//! - **It fails with a location.** A line and column, and `E1800`, so the
//!   reader can be pointed at the mistake.
//!
//! [`manifest`] adds the rules a plain TOML reader cannot know: which keys
//! exist, that versions are exact pins, and that a git dependency names a
//! commit.

pub mod capability;
pub mod lock;
pub mod manifest;
pub mod provenance;
pub mod req;
pub mod sbom;
pub mod signature;
pub mod toml;
pub mod version;

pub use capability::CapabilitySet;
pub use lock::{hash_tree, sha256_hex, LockError, LockedPackage, LockedStdlib, Lockfile};
pub use manifest::{AuditPolicy, Dependency, Manifest, NativeDeps, Package, Workspace};
pub use provenance::{for_artifact, Statement};
pub use req::VersionReq;
pub use sbom::{spdx_json, spdx_json_with_metadata, SbomPackage};
pub use signature::{public_key, sign, verify, Keyring, Signature, VerifyError};
pub use toml::{ParseError, Value};
pub use version::Version;
