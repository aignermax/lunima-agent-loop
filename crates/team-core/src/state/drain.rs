//! The update handshake. The updater writes `update-drain.json` `{token, requested_at}`
//! (unix seconds) and renews it every few seconds while it waits; a request younger than
//! `DRAIN_LEASE_SECS` closes the daemon's admission of new work. When every running job has
//! ended, the daemon writes `update-drained.json` `{token, pid}` and exits; the updater
//! installs only after it saw that acknowledgement with its own token and the daemon's pid.
//! Removing the request (postpone) or letting it expire cancels the drain.

use super::write_atomic;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const UPDATE_DRAIN_FILE: &str = "update-drain.json";
pub const UPDATE_DRAINED_FILE: &str = "update-drained.json";
/// A request older than this is stale: an updater that died stops draining the team.
pub const DRAIN_LEASE_SECS: u64 = 120;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrainRequest {
    pub token: String,
    pub requested_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrainAck {
    pub token: String,
    pub pid: u32,
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Writes or renews the request.
pub fn request_drain(state_dir: &Path, token: &str, now: u64) -> std::io::Result<()> {
    let body = serde_json::to_vec(&DrainRequest { token: token.to_string(), requested_at: now }).unwrap_or_default();
    write_atomic(&state_dir.join(UPDATE_DRAIN_FILE), &body)
}

/// Postpone: the daemon stops draining (see `pending_drain`).
pub fn withdraw_drain(state_dir: &Path) {
    let _ = std::fs::remove_file(state_dir.join(UPDATE_DRAIN_FILE));
}

/// The token of a valid request: not older than the lease, not from the future, not blank.
pub fn parse_drain_request(raw: &str, now: u64) -> Option<String> {
    let request: DrainRequest = serde_json::from_str(raw).ok()?;
    let age = now.checked_sub(request.requested_at)?;
    (age <= DRAIN_LEASE_SECS && !request.token.trim().is_empty()).then_some(request.token)
}

/// The token of the request in force right now, if any.
pub fn pending_drain(state_dir: &Path, now: u64) -> Option<String> {
    std::fs::read_to_string(state_dir.join(UPDATE_DRAIN_FILE)).ok().and_then(|raw| parse_drain_request(&raw, now))
}

pub fn acknowledge_drain(state_dir: &Path, token: &str, pid: u32) -> std::io::Result<()> {
    let body = serde_json::to_vec(&DrainAck { token: token.to_string(), pid }).unwrap_or_default();
    write_atomic(&state_dir.join(UPDATE_DRAINED_FILE), &body)
}

pub fn remove_drain_ack(state_dir: &Path) {
    let _ = std::fs::remove_file(state_dir.join(UPDATE_DRAINED_FILE));
}

/// The daemon `pid` acknowledged exactly this `token`.
pub fn drain_acknowledged(state_dir: &Path, token: &str, pid: u32) -> bool {
    std::fs::read(state_dir.join(UPDATE_DRAINED_FILE)).ok().and_then(|b| serde_json::from_slice::<DrainAck>(&b).ok()).is_some_and(|a| a.token == token && a.pid == pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_lease_is_120_seconds_and_blank_or_future_requests_do_not_count() {
        assert_eq!(parse_drain_request(r#"{"token":"boundary","requested_at":880}"#, 1000), Some("boundary".into()));
        assert_eq!(parse_drain_request(r#"{"token":"expired","requested_at":879}"#, 1000), None);
        for raw in ["{", r#"{"token":"t"}"#, r#"{"token":7,"requested_at":1000}"#, r#"{"token":" ","requested_at":1000}"#, r#"{"token":"t","requested_at":-1}"#, r#"{"token":"t","requested_at":1060}"#] {
            assert_eq!(parse_drain_request(raw, 1000), None, "{raw}");
        }
    }

    #[test]
    fn request_withdraw_and_acknowledgement_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let now = unix_now();
        request_drain(dir.path(), "t-1", now).unwrap();
        assert_eq!(pending_drain(dir.path(), now).as_deref(), Some("t-1"));
        withdraw_drain(dir.path());
        assert_eq!(pending_drain(dir.path(), now), None);
        assert!(!drain_acknowledged(dir.path(), "t-1", 42));
        acknowledge_drain(dir.path(), "t-1", 42).unwrap();
        assert!(drain_acknowledged(dir.path(), "t-1", 42));
        assert!(!drain_acknowledged(dir.path(), "t-1", 41), "another daemon");
        assert!(!drain_acknowledged(dir.path(), "t-0", 42), "another request");
        for other in ["{}", r#"{"token":"t-1"}"#, r#"{"token":"t-1","pid":"42"}"#] {
            std::fs::write(dir.path().join(UPDATE_DRAINED_FILE), other).unwrap();
            assert!(!drain_acknowledged(dir.path(), "t-1", 42), "{other}");
        }
        remove_drain_ack(dir.path());
        assert!(!drain_acknowledged(dir.path(), "t-1", 42));
    }
}
