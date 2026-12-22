//! rbd-core: model, store access, readiness, claims, sync, merge and
//! validation for rbd. Every operation lives here; `rbd-cli` and `rbd-mcp`
//! are thin front ends.

pub mod envelope;
pub mod error;
pub mod store;

pub use envelope::{Envelope, ErrorBody, Failure, Success};
pub use error::{Error, Result};
pub use store::{open_store, OpenMode, Store, BODY_PROPERTIES};
