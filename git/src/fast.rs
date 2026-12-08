//! Starting `git fast-export` and `git fast-import`, to rewrite history.
//!
//! These run `git` whatever the backend.

pub use crate::backend::shell::fast::{export, import};
