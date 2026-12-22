//! Everything skedit knows that does not need a window.
//!
//! The editor and the `ske` command are two faces on this crate, which is how
//! they stay in agreement about what "add a file" means.

pub mod buffer;
pub mod build;
pub mod builtin;
pub mod dirs;
pub mod engine;
pub mod export;
pub mod glob;
pub mod graph;
pub mod highlight;
pub mod json;
pub mod lsp;
pub mod ops;
pub mod recent;
pub mod starlark;
pub mod template;
pub mod workspace;
