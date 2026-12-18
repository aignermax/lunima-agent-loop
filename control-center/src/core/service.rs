//! The agent daemon's service as the Control Center shows and steers it (the OS side is
//! `sys::agent_service`).

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServiceInfo {
    /// starts with the user's session (task exists / unit enabled)
    pub autostart: bool,
    /// task state (Ready/Running/Disabled) or unit state (active/inactive/failed)
    pub state: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verb {
    Start,
    Stop,
    Restart,
}
