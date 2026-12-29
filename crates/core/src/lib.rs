//! Everything skedit knows that does not need a window.
//!
//! The editor and the `ske` command are two faces on this crate, which is how
//! they stay in agreement about what "add a file" means.

pub mod buffer;
pub mod build;
pub mod builtin;
pub mod cargo;
pub mod check;
pub mod dap;
pub mod dirs;
pub mod engine;
pub mod examples;
pub mod export;
pub mod findings;
pub mod glob;
pub mod graph;
pub mod heap;
pub mod highlight;
pub mod info;
pub mod json;
pub mod links;
pub mod lsp;
mod manifest;
pub mod meaning;
pub mod monitor;
pub mod names;
pub mod ops;
pub mod packages;
mod pattern;
pub mod recent;
pub mod refactor;
pub mod share;
pub mod starlark;
pub mod syntax;
pub mod template;
pub mod tree;
mod wire;
pub mod workspace;
