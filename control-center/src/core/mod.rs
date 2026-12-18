//! Pure data layer: the agent's files, logs, activity parsing, settings, setup and health —
//! no UI, fully testable.

pub mod activity;
pub mod agent_files;
pub mod digest;
pub mod discovery;
pub mod github;
pub mod health;
pub mod logs;
pub mod memory;
pub mod memory_history;
pub mod projects;
pub mod project_autosave;
pub mod prompts;
pub mod service;
pub mod settings_model;
pub mod setup;
pub mod snapshot;
pub mod team;
