//! A compact map of a checkout for the start of a session: the top-level areas with their
//! sub-folders and the types the most other files depend on. Sessions otherwise spend their
//! first turns listing folders and grepping for entry points, and every such turn re-reads the
//! whole context. CodeGraph answers questions about code a session already knows to ask; the
//! map tells it where to start.
//!
//! Built from the CodeGraph index (`.codegraph/codegraph.db`, read-only) when the checkout has
//! one, else from `git ls-files` (areas only). Bounded to [`MAX_CHARS`].

use rusqlite::{Connection, OpenFlags};
use std::collections::BTreeMap;
use std::path::Path;

/// Upper bound of the rendered section (~1.5k tokens).
pub const MAX_CHARS: usize = 6000;
const MAX_AREAS: usize = 16;
const SUBDIRS_PER_AREA: usize = 10;
const CENTRAL_TYPES: usize = 30;

#[derive(Debug, Default, PartialEq)]
struct Area {
    files: usize,
    symbols: u64,
    /// sub-folder → files below it
    subdirs: BTreeMap<String, usize>,
}

#[derive(Debug, PartialEq)]
struct Central {
    name: String,
    kind: String,
    file: String,
    line: u64,
    /// other files that reference it
    used_by: u64,
}

#[derive(Debug, Default, PartialEq)]
struct Map {
    areas: BTreeMap<String, Area>,
    central: Vec<Central>,
    from_index: bool,
}

/// The `## Repository map` section for a prompt, or `""` when nothing is known.
pub fn section(dir: &Path) -> String {
    let map = from_index(&dir.join(".codegraph").join("codegraph.db")).unwrap_or_else(|e| {
        if dir.join(".codegraph").is_dir() {
            crate::log::warn(&format!("Repo-Map aus dem CodeGraph-Index fehlgeschlagen ({e}) — nur Ordner aus git"));
        }
        from_git(dir)
    });
    render(&map)
}

/// Areas of a file list: the first path component, its sub-folders (files directly in an
/// area count for the area only).
fn add_file(areas: &mut BTreeMap<String, Area>, path: &str, symbols: u64) {
    let mut parts = path.split('/');
    let (Some(first), Some(second)) = (parts.next(), parts.next()) else {
        let area = areas.entry(".".into()).or_default();
        area.files += 1;
        area.symbols += symbols;
        return;
    };
    let area = areas.entry(format!("{first}/")).or_default();
    area.files += 1;
    area.symbols += symbols;
    if parts.next().is_some() {
        *area.subdirs.entry(second.to_string()).or_default() += 1;
    }
}

fn from_index(db: &Path) -> Result<Map, String> {
    if !db.is_file() {
        return Err("kein Index".into());
    }
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| e.to_string())?;
    conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
    let mut map = Map { from_index: true, ..Default::default() };
    let mut paths = std::collections::HashSet::new();
    let mut files = conn.prepare("SELECT path, node_count FROM files WHERE generated = 0").map_err(|e| e.to_string())?;
    let rows = files.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0)))).map_err(|e| e.to_string())?;
    for row in rows {
        let (path, symbols) = row.map_err(|e| e.to_string())?;
        let path = path.replace('\\', "/");
        add_file(&mut map.areas, &path, symbols.max(0) as u64);
        paths.insert(path);
    }
    // types referenced from the most other files: a rough PageRank, enough to name the hubs
    let mut central = conn
        .prepare(
            "SELECT t.qualified_name, t.name, t.kind, t.file_path, t.start_line, COUNT(DISTINCT s.file_path) AS used_by
             FROM edges e JOIN nodes t ON t.id = e.target JOIN nodes s ON s.id = e.source
             WHERE e.kind IN ('calls','references','instantiates','extends','implements')
               AND t.kind IN ('class','struct','interface','enum','trait','type_alias','protocol')
               AND s.file_path <> t.file_path
             GROUP BY t.id ORDER BY used_by DESC LIMIT 200",
        )
        .map_err(|e| e.to_string())?;
    let rows = central
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?, r.get::<_, i64>(5)?)))
        .map_err(|e| e.to_string())?;
    // partial classes are one node per file: keep the most used, show the shortest file name
    let mut merged: Vec<(String, Central)> = Vec::new();
    for row in rows {
        let (qualified, name, kind, file, line, used_by) = row.map_err(|e| e.to_string())?;
        let file = file.replace('\\', "/");
        if is_test_path(&file) {
            continue;
        }
        let entry = Central { name, kind, file, line: line.max(0) as u64, used_by: used_by.max(0) as u64 };
        match merged.iter_mut().find(|(q, c)| *q == qualified && c.kind == entry.kind) {
            Some((_, c)) => {
                c.used_by = c.used_by.max(entry.used_by);
                if entry.file.len() < c.file.len() {
                    c.file = entry.file;
                    c.line = entry.line;
                }
            }
            None => merged.push((qualified, entry)),
        }
    }
    let mut central: Vec<Central> = merged.into_iter().map(|(_, c)| c).collect();
    for c in &mut central {
        if let Some(main) = main_file(&c.file, &c.name, &paths) {
            c.file = main;
            c.line = 0;
        }
    }
    central.sort_by(|a, b| b.used_by.cmp(&a.used_by).then_with(|| a.name.cmp(&b.name)));
    central.truncate(CENTRAL_TYPES);
    map.central = central;
    Ok(map)
}

/// A partial type's own file (`Dir/Name.cs` next to `Dir/Name.Part.cs`), if the index has it.
fn main_file(file: &str, name: &str, paths: &std::collections::HashSet<String>) -> Option<String> {
    let (dir, base) = file.rsplit_once('/').unwrap_or(("", file));
    let ext = base.rsplit_once('.').map(|(_, e)| e)?;
    if base == format!("{name}.{ext}") {
        return None;
    }
    let candidate = if dir.is_empty() { format!("{name}.{ext}") } else { format!("{dir}/{name}.{ext}") };
    paths.contains(&candidate).then_some(candidate)
}

fn is_test_path(path: &str) -> bool {
    path.split('/').any(|part| {
        let p = part.to_ascii_lowercase();
        p == "test" || p == "tests" || p.ends_with("tests") || p.ends_with("test") || p.ends_with("_test.go") || p.starts_with("test_") || p.contains(".test.") || p.contains(".spec.")
    })
}

fn from_git(dir: &Path) -> Map {
    let mut map = Map::default();
    let Ok(list) = team_core::git::run_git(Some(dir), &["ls-files"], false) else { return map };
    for path in list.lines().filter(|l| !l.trim().is_empty()) {
        add_file(&mut map.areas, path.trim(), 0);
    }
    map
}

fn render(map: &Map) -> String {
    if map.areas.is_empty() {
        return String::new();
    }
    let mut out = String::from("\n\n## Repository map\n");
    out.push_str(if map.from_index {
        "From the CodeGraph index of this checkout: where to start. Get the code itself with `codegraph_explore` / `codegraph_node`.\n\n"
    } else {
        "From `git ls-files` (no CodeGraph index): the folders of this checkout.\n\n"
    });
    let mut areas: Vec<(&String, &Area)> = map.areas.iter().collect();
    areas.sort_by(|a, b| b.1.files.cmp(&a.1.files).then_with(|| a.0.cmp(b.0)));
    out.push_str(if map.from_index { "Areas (files · symbols):\n" } else { "Areas (files):\n" });
    for (name, area) in areas.iter().take(MAX_AREAS) {
        let mut subdirs: Vec<(&String, &usize)> = area.subdirs.iter().collect();
        subdirs.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        let mut names: Vec<&str> = subdirs.iter().take(SUBDIRS_PER_AREA).map(|(n, _)| n.as_str()).collect();
        names.sort_unstable();
        let more = subdirs.len().saturating_sub(SUBDIRS_PER_AREA);
        let counts = if map.from_index { format!("{} · {}", area.files, area.symbols) } else { area.files.to_string() };
        let mut line = format!("- `{name}` {counts}");
        if !names.is_empty() {
            line.push_str(&format!(" — {}", names.join(", ")));
            if more > 0 {
                line.push_str(&format!(", +{more}"));
            }
        }
        line.push('\n');
        if out.len() + line.len() > MAX_CHARS {
            return out;
        }
        out.push_str(&line);
    }
    if areas.len() > MAX_AREAS {
        out.push_str(&format!("- … {} smaller areas\n", areas.len() - MAX_AREAS));
    }
    if map.central.is_empty() {
        return out;
    }
    out.push_str("\nCentral types (used from the most other files):\n");
    for c in &map.central {
        let at = if c.line > 0 { format!("{}:{}", c.file, c.line) } else { c.file.clone() };
        let line = format!("- `{}` {} — {at} ({} files)\n", c.name, c.kind, c.used_by);
        if out.len() + line.len() > MAX_CHARS {
            break;
        }
        out.push_str(&line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(dir: &Path) {
        let db = dir.join(".codegraph");
        std::fs::create_dir_all(&db).unwrap();
        let conn = Connection::open(db.join("codegraph.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE files (path TEXT PRIMARY KEY, content_hash TEXT NOT NULL DEFAULT '', language TEXT NOT NULL DEFAULT '', size INTEGER NOT NULL DEFAULT 0,
                 modified_at INTEGER NOT NULL DEFAULT 0, indexed_at INTEGER NOT NULL DEFAULT 0, node_count INTEGER DEFAULT 0, errors TEXT, generated INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE nodes (id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, qualified_name TEXT NOT NULL, file_path TEXT NOT NULL, start_line INTEGER NOT NULL);
             CREATE TABLE edges (id INTEGER PRIMARY KEY AUTOINCREMENT, source TEXT NOT NULL, target TEXT NOT NULL, kind TEXT NOT NULL);
             INSERT INTO files (path, node_count, generated) VALUES
                 ('Core/Model/Component.cs', 40, 0), ('Core/Model/Component.Pins.cs', 10, 0), ('Core/Routing/Router.cs', 30, 0),
                 ('App/Views/Main.cs', 20, 0), ('App/Views/Canvas.cs', 25, 0), ('Tests/ComponentTests.cs', 15, 0),
                 ('README.md', 0, 0), ('obj/Generated.cs', 99, 1);
             INSERT INTO nodes VALUES
                 ('c1', 'class', 'Component', 'Core.Component', 'Core/Model/Component.Pins.cs', 3),
                 ('c2', 'class', 'Component', 'Core.Component', 'Core/Model/Component.cs', 5),
                 ('r', 'class', 'Router', 'Core.Router', 'Core/Routing/Router.cs', 7),
                 ('t', 'class', 'ComponentTests', 'Tests.ComponentTests', 'Tests/ComponentTests.cs', 1),
                 ('m1', 'method', 'Draw', 'App.Main.Draw', 'App/Views/Main.cs', 9),
                 ('m2', 'method', 'Paint', 'App.Canvas.Paint', 'App/Views/Canvas.cs', 9),
                 ('m3', 'method', 'Route', 'Core.Router.Route', 'Core/Routing/Router.cs', 12),
                 ('m4', 'method', 'Check', 'Tests.ComponentTests.Check', 'Tests/ComponentTests.cs', 4);
             INSERT INTO edges (source, target, kind) VALUES
                 ('m1', 'c2', 'references'), ('m2', 'c1', 'instantiates'), ('m3', 'c2', 'calls'), ('m4', 'c2', 'calls'),
                 ('m1', 'r', 'calls'), ('m4', 't', 'calls'), ('m1', 'm2', 'calls');",
        )
        .unwrap();
    }

    #[test]
    fn the_map_names_areas_and_the_most_used_types() {
        let t = tempfile::tempdir().unwrap();
        index(t.path());
        let text = section(t.path());
        assert!(text.starts_with("\n\n## Repository map\nFrom the CodeGraph index"), "{text}");
        assert!(text.contains("- `Core/` 3 · 80 — Model, Routing\n"), "{text}");
        assert!(text.contains("- `App/` 2 · 45 — Views\n"), "{text}");
        assert!(text.contains("- `.` 1 · 0\n"), "files at the root: {text}");
        assert!(!text.contains("obj/"), "generated files stay out: {text}");
        let component = text.find("- `Component` class — Core/Model/Component.cs:5 (3 files)").expect(&text);
        assert!(!text.contains("Component.Pins.cs"), "the partial type's own file is named: {text}");
        let router = text.find("- `Router` class — Core/Routing/Router.cs:7 (1 files)").expect(&text);
        assert!(component < router, "most used first: {text}");
        assert!(!text.contains("ComponentTests"), "test types are no entry points: {text}");
    }

    #[test]
    fn without_an_index_the_map_lists_the_git_folders() {
        let t = tempfile::tempdir().unwrap();
        let g = |args: &[&str]| team_core::git::run_git(Some(t.path()), args, false).unwrap();
        g(&["init", "-q"]);
        for f in ["src/a/x.rs", "src/b/y.rs", "docs/z.md"] {
            let p = t.path().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        }
        g(&["add", "-A"]);
        let text = section(t.path());
        assert!(text.contains("From `git ls-files`") && text.contains("- `src/` 2 — a, b\n") && text.contains("- `docs/` 1\n"), "{text}");
        assert!(!text.contains("Central types"));
        assert_eq!(section(&t.path().join("missing")), "");
    }

    #[test]
    fn the_map_stays_within_its_budget() {
        let mut map = Map { from_index: true, ..Default::default() };
        for i in 0..500 {
            add_file(&mut map.areas, &format!("area{i}/sub{i}/file.rs"), 3);
        }
        for i in 0..500 {
            map.central.push(Central { name: format!("Type{i}"), kind: "struct".into(), file: format!("area{i}/sub{i}/file.rs"), line: 1, used_by: 500 - i as u64 });
        }
        let text = render(&map);
        assert!(text.len() <= MAX_CHARS + 40, "{}", text.len());
        assert!(text.contains("smaller areas"));
    }
}
