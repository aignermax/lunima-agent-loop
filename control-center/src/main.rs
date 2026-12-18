//! Lunima Team Control Center — status, health, activity, settings and rules of the team
//! agent (`lunima-team-agent`), with a tray icon.
//!
//! Usage: `lunima-po [--home <data folder>] [--tray] [--page <name>] [--screenshot <file.png>]`
//! (`--tray` starts hidden in the tray; `--home` defaults to the agent's data folder,
//! `LUNIMA_TEAM_HOME` or `%LOCALAPPDATA%\lunima-team`; pages: overview, team, projects,
//! activity, github, discovery, settings, rules, logs, setup)

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod collector;
mod memory_worker;
mod screenshot;
mod core;
mod layers;
mod sys;
mod tray;
mod ui;
mod win;
mod updater;

use eframe::egui;
use std::path::PathBuf;
use std::sync::Arc;

struct Args {
    home: Option<PathBuf>,
    start_hidden: bool,
    page: app::Page,
    screenshot: Option<PathBuf>,
}

fn parse_args() -> Args {
    let mut args = std::env::args().skip(1);
    let mut parsed = Args { home: None, start_hidden: false, page: app::Page::Overview, screenshot: None };
    while let Some(a) = args.next() {
        match a.as_str() {
            "--home" => parsed.home = args.next().map(PathBuf::from),
            "--tray" => parsed.start_hidden = true,
            "--screenshot" => match args.next() {
                Some(file) => parsed.screenshot = Some(PathBuf::from(file)),
                None => {
                    eprintln!("--screenshot braucht einen Dateinamen, z. B. --screenshot team.png");
                    std::process::exit(2);
                }
            },
            "--page" => parsed.page = args.next().and_then(|p| app::Page::from_arg(&p)).unwrap_or(parsed.page),
            _ => {}
        }
    }
    // a screenshot needs a visible window: a hidden one never paints or delivers the image
    if parsed.screenshot.is_some() {
        parsed.start_hidden = false;
    }
    parsed
}

fn app_icon() -> egui::IconData {
    let c = ui::theme::ACCENT;
    egui::IconData { rgba: tray::status_icon_rgba([c.r(), c.g(), c.b()], 64), width: 64, height: 64 }
}

fn main() -> eframe::Result<()> {
    // The workspace builds with panic = "unwind" (the team agent survives a panicking role
    // thread). Here a dead collector thread would leave a UI showing stale data as healthy,
    // so any panic still ends the app.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        std::process::abort();
    }));
    let args = parse_args();
    // a screenshot run must not be swallowed by (or block) an instance that is already open
    if args.screenshot.is_none() && !win::claim_single_instance() {
        return Ok(());
    }
    if let Some(h) = &args.home {
        crate::sys::agent_service::set_home(h.clone());
    }
    let home = args.home.or_else(team_core::paths::Paths::default_root).unwrap_or_else(|| PathBuf::from("lunima-team"));
    let paths = team_core::paths::Paths::new(home);
    // a new machine starts in the setup assistant
    let page = if paths.config().is_file() || args.screenshot.is_some() { args.page } else { app::Page::Setup };
    let on_change: Arc<dyn Fn() + Send + Sync> = Arc::new(win::request_repaint);
    let handle = collector::start(paths, on_change);

    let viewport = egui::ViewportBuilder::default()
        .with_title(win::TITLE)
        .with_inner_size(app::DEFAULT_SIZE)
        .with_min_inner_size(app::MIN_SIZE)
        .with_icon(app_icon())
        // Linux: a hidden window can't be shown again from the tray — start minimised instead
        .with_visible(!args.start_hidden || !cfg!(windows));
    let minimise_at_start = args.start_hidden && !cfg!(windows);
    let screenshot = args.screenshot.map(screenshot::Screenshot::new);
    let persist_window = screenshot.is_none();
    let options = eframe::NativeOptions { viewport, persist_window, ..Default::default() };
    eframe::run_native(win::TITLE, options, Box::new(move |cc| {
        if minimise_at_start {
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        Ok(Box::new(app::App::new(cc, handle, page, screenshot)))
    }))
}
