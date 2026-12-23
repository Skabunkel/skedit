//! Everything skedit knows that does not need a window.
//!
//! The editor and the `ske` command are two faces on this crate, which is how
//! they stay in agreement about what "add a file" means.

pub mod buffer;
pub mod build;
pub mod builtin;
pub mod dap;
pub mod dirs;
pub mod engine;
pub mod export;
pub mod glob;
pub mod graph;
pub mod heap;
pub mod highlight;
pub mod info;
pub mod json;
pub mod lsp;
mod manifest;
pub mod monitor;
pub mod ops;
pub mod packages;
pub mod recent;
pub mod starlark;
pub mod template;
mod wire;
pub mod workspace;
