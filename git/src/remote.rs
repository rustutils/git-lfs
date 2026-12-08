//! Git's own dealings with remotes: fetching, listing tags, and cloning.
//!
//! These run `git` whatever the backend.

pub use crate::backend::shell::remote::{clone, exists, fetch, ls_tags, submodule_foreach};
