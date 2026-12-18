//! The Control Center's layers and the guard that keeps them apart.
//!
//! * `core/`: what the Control Center knows and decides. Reads and writes the data folder
//!   (through `team_core::state` for every file the agent shares), parses, computes the
//!   health, models the settings. No processes, no network, no UI: everything here is
//!   testable with a temporary folder.
//! * `sys/`: the operating system. Processes, the agent's service, `gh`, probes, opening
//!   links. Uses `core` types for what it returns.
//! * `ui/`: draws a `Snapshot` and sends `collector::Action`s. Never touches `sys`, never
//!   starts a process; opening a link goes through `collector::open`.
//! * `collector`, `memory_worker`, `updater`, `app`, `tray`: wire the layers together and
//!   own the threads.
//!
//! The agent ↔ Control Center file contract is `team_core::state`.

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// Paths and calls a layer must not use, with the reason shown on a violation.
    const CORE_FORBIDDEN: &[(&str, &str)] = &[
        ("crate::sys", "core must not reach the operating system"),
        ("crate::collector", "core must not know the threads that use it"),
        ("crate::ui", "core must not know the UI"),
        ("crate::updater", "core must not know the updater"),
        ("crate::app", "core must not know the app"),
        ("crate::tray", "core must not know the tray"),
        ("crate::memory_worker", "core must not know the threads that use it"),
        ("std::process", "core must not start processes"),
        ("team_core::proc", "core must not start processes"),
        ("egui", "core must not draw"),
    ];
    const UI_FORBIDDEN: &[(&str, &str)] = &[
        ("crate::sys", "ui must go through collector (Action or collector::open)"),
        ("crate::memory_worker", "ui must only read the Snapshot"),
        ("std::process", "ui must not start processes"),
        ("team_core::proc", "ui must not start processes"),
        ("std::fs::write", "ui must not write files: send an Action"),
        ("std::fs::remove", "ui must not delete files: send an Action"),
    ];

    /// The violations in one source text. Comments do not count; `use crate::{a, sys}`
    /// counts as `crate::sys`.
    fn violations(file: &str, text: &str, forbidden: &[(&str, &str)]) -> Vec<String> {
        let mut found = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            let code = squeeze(code);
            let grouped = expand_groups(&code);
            for (path, why) in forbidden {
                if contains_path(&code, path) || grouped.iter().any(|g| contains_path(g, path)) {
                    found.push(format!("{file}:{}: `{path}`: {why}", n + 1));
                }
            }
        }
        found
    }

    /// `use std::{fs, process::Command}` → `std::fs`, `std::process::Command` (one level).
    fn expand_groups(code: &str) -> Vec<String> {
        let mut out = Vec::new();
        for (at, _) in code.match_indices("::{") {
            let prefix: String = code[..at].chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':').collect::<Vec<_>>().into_iter().rev().collect();
            let inner = code[at + 3..].split('}').next().unwrap_or("");
            out.extend(inner.split(',').map(|item| format!("{prefix}::{}", item.trim_start_matches('{'))));
        }
        out
    }

    /// Drops the blanks around `::`, braces and commas, so `crate :: sys` reads `crate::sys`
    /// and `use crate::{a, sys}` reads `use crate::{a,sys}`; `use crate` keeps its blank.
    fn squeeze(code: &str) -> String {
        let chars: Vec<char> = code.chars().collect();
        let tight = |c: Option<&char>| c.is_some_and(|c| ":{},".contains(*c));
        let mut out = String::new();
        for (i, c) in chars.iter().enumerate() {
            if c.is_whitespace() {
                let before = chars[..i].iter().rev().find(|c| !c.is_whitespace());
                let after = chars[i + 1..].iter().find(|c| !c.is_whitespace());
                if tight(before) || tight(after) || out.ends_with(' ') {
                    continue;
                }
            }
            out.push(*c);
        }
        out
    }

    /// `path` occurs as whole segments: `crate::uikit` is not `crate::ui`, `begui` not `egui`.
    fn contains_path(code: &str, path: &str) -> bool {
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        code.match_indices(path).any(|(at, _)| !code[..at].chars().next_back().is_some_and(ident) && !code[at + path.len()..].chars().next().is_some_and(ident))
    }

    fn scan(dir: &str, forbidden: &[(&str, &str)]) -> Vec<String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(dir);
        let mut files: Vec<_> = std::fs::read_dir(&root).expect("layer folder").flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "rs")).collect();
        files.sort();
        assert!(!files.is_empty(), "no sources in {}", root.display());
        files.iter().flat_map(|p| violations(&format!("{dir}/{}", p.file_name().unwrap().to_string_lossy()), &std::fs::read_to_string(p).unwrap(), forbidden)).collect()
    }

    #[test]
    fn core_uses_neither_the_os_nor_the_ui() {
        let found = scan("core", CORE_FORBIDDEN);
        assert!(found.is_empty(), "layer violations:\n{}", found.join("\n"));
    }

    #[test]
    fn ui_reaches_the_world_only_through_the_collector() {
        let found = scan("ui", UI_FORBIDDEN);
        assert!(found.is_empty(), "layer violations:\n{}", found.join("\n"));
    }

    #[test]
    fn the_guard_finds_every_spelling_of_a_violation() {
        for bad in ["use crate::sys::github::GithubData;", "use crate::{core, sys};", "let _ = crate :: sys :: open(x);", "std::process::Command::new(\"gh\")", "use crate::{sys::agent_service::Verb};", "use std::{fs, process::Command};"] {
            assert_eq!(violations("x.rs", bad, UI_FORBIDDEN).len(), 1, "missed: {bad}");
        }
        for fine in ["// crate::sys is off limits", "use crate::core::service::Verb;", "use crate::collector::{Action, Handle};", "let system = sysinfo::System::new();"] {
            assert!(violations("x.rs", fine, UI_FORBIDDEN).is_empty(), "false alarm: {fine}");
        }
        assert_eq!(violations("x.rs", "use crate::ui::theme;", CORE_FORBIDDEN).len(), 1);
        assert!(violations("x.rs", "use crate::uikit;", CORE_FORBIDDEN).is_empty());
    }
}
