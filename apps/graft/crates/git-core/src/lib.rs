//! Core Git, GitHub, and persistence engine for graft.

pub mod branch_ops;
pub mod commit_ops;
pub mod diff;
pub mod git_exec;
pub mod github;
pub mod history;
pub mod model;
pub mod persist;
pub mod remote_ops;
pub mod status;

pub use model::*;
