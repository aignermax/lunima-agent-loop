//! The Lunima agent team as a library: roles (coder, QA, PR feedback), the shared pieces
//! they use, and the daemon that runs them. `main.rs` is the command-line front end.

pub mod agent_toml;
pub mod bash_guard;
pub mod chat;
pub mod claim;
pub mod coder;
pub mod ctx;
pub mod daemon;
pub mod dep_workspace;
pub mod directives;
pub mod feedback;
pub mod forge;
pub mod llm;
pub mod log;
pub mod po;
pub mod pr_text;
pub mod product_discovery;
pub mod qa;
pub mod repo_map;
pub mod repos;
pub mod review;
pub mod role;
pub mod session;
pub mod shell;
pub mod ux;
pub mod walkthrough;
pub mod workspace;

#[cfg(test)]
pub mod fake;

/// The release version (CI sets LUNIMA_TEAM_VERSION from the tag), else the crate's.
pub const VERSION: &str = match option_env!("LUNIMA_TEAM_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
