//! rbd-core: model, store access, readiness, claims, sync, merge and
//! validation for rbd. Every operation lives here; `rbd-cli` and `rbd-mcp`
//! are thin front ends.
pub mod config;
pub mod envelope;
pub mod error;
mod git;
pub mod init;
pub mod resolve;
pub mod store;
pub mod url;
pub use config::{
    default_prefix, is_store, validate_prefix, Config, CONFIG_FILE, DEFAULT_BRANCH, SCHEMA_VERSION,
};
pub use envelope::{Envelope, ErrorBody, Failure, Success};
pub use error::{Error, Result};
pub use init::{
    init_store, init_store_with, merge_driver_command, InitOptions, InitOutcome, PrefixSource,
    COMMIT_MESSAGE, DATA_GITATTRIBUTES, DATA_GITIGNORE, STORE_GITIGNORE,
};
pub use resolve::{
    canonicalize, path_eq, resolve_store, resolve_with, GitCliProbe, GitInfo, GitProbe, Kind,
    ResolveRequest, Resolved, ResolvedBy, WhereOutput,
};
pub use store::{open_store, OpenMode, Store, BODY_PROPERTIES};
pub use url::{redact_url, redact_urls};
