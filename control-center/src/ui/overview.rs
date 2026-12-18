//! Overview, written for a human: one sentence on what the team did, what waits for Max,
//! the Product Owner's latest report and a timeline where every entry links to GitHub.
//! Health details stay folded away while everything is fine.

use super::theme::{self, MUTED};
use super::dashboard;
use super::widgets::{self, card, level_dot, pill, primary, secondary};
use crate::app::Page;
use crate::collector::{Action, Handle};
use crate::core::digest::{self, Event, EventKind};
use crate::core::health::{Check, Fix, Health, Level};
use crate::core::logs::{Outcome, PO_ROLE};
use crate::core::snapshot::{relative, Snapshot};
use crate::core::service::Verb;
use chrono::{DateTime, Duration, Local};
use eframe::egui::{self, RichText, Ui};
use team_core::chat::AgendaItem;
use team_core::state::parse_time;

/// Timeline length on the page; the activity page has the rest.
const TIMELINE_ROWS: usize = 14;
const TIMELINE_DAYS: i64 = 7;

/// Returns a page to switch to (a fix or a link that lives elsewhere).
pub fn show(ui: &mut Ui, s: &Snapshot, health: &Health, handle: &Handle) -> Option<Page> {
    let now = Local::now();
    let repo = s.github_repo();
    let events = digest::events(&s.passes, &s.history, s.github.as_ref().and_then(|g| g.as_ref().ok()), &repo, now - Duration::days(TIMELINE_DAYS));
    let mut target = None;
    hero(ui, s, health, handle, &events, now);
    ui.add_space(10.0);
    waiting(ui, s, health, handle, &mut target);
    dashboard::heading(ui, "Agenten");
    dashboard::agents(ui, s);
    ui.add_space(6.0);
    dashboard::figures(ui, s);
    ui.add_space(10.0);
    dashboard::charts(ui, s);
    dashboard::heading(ui, "Arbeitsspeicher");
    super::memory::show(ui, s.memory.as_ref(), &s.memory_history, handle);
    ui.add_space(4.0);
    ui.columns(2, |c| {
        dashboard::heading(&mut c[0], "Letzte Aktivität");
        timeline(&mut c[0], &events, now, &mut target);
        dashboard::heading(&mut c[1], "Letzte Tasks");
        dashboard::recent_tasks(&mut c[1], s);
    });
    ui.add_space(10.0);
    po_report(ui, s, &repo, now, &mut target);
    ui.add_space(10.0);
    checks(ui, health, handle, &mut target);
    target
}

fn hero(ui: &mut Ui, s: &Snapshot, health: &Health, handle: &Handle, events: &[Event], now: DateTime<Local>) {
    let color = theme::level_color(health.overall);
    egui::Frame::new()
        .fill(theme::tint(color, 22))
        .stroke(egui::Stroke::new(1.0_f32, theme::tint(color, 120)))
        .corner_radius(egui::CornerRadius::same(theme::RADIUS))
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                level_dot(ui, health.overall, 7.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(&health.headline).size(20.0).strong());
                    if !health.subline.is_empty() {
                        ui.label(RichText::new(&health.subline).color(MUTED));
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| hero_buttons(ui, s, handle));
            });
            ui.add_space(4.0);
            let day: Vec<Event> = events.iter().filter(|e| now - e.when < Duration::hours(24)).cloned().collect();
            let text = match digest::sentence(&day) {
                Some(sentence) => format!("Letzte 24 Stunden: {sentence}."),
                None => "In den letzten 24 Stunden ist nichts fertig geworden.".into(),
            };
            ui.label(RichText::new(text).size(13.5));
            if let Some(next) = s.po.as_ref().and_then(|p| p.next_due.as_deref()).and_then(parse_time) {
                ui.label(RichText::new(format!("Nächster Lauf des Product Owners um {} ({})", next.format("%H:%M"), relative(next, now))).color(MUTED).size(12.0));
            }
        });
}

fn hero_buttons(ui: &mut Ui, s: &Snapshot, handle: &Handle) {
    if ui.button("⟳").on_hover_text("Alles neu prüfen").clicked() {
        handle.send(Action::RefreshAll);
    }
    if !s.agent_running {
        if s.config.is_ok() && s.agent_exe.is_some() && primary(ui, "▶  Team-Agent starten") {
            handle.send(Action::Agent(Verb::Start));
        }
        return;
    }
    if s.all_paused() {
        if primary(ui, "▶  Fortsetzen") {
            handle.send(Action::PauseAll(false));
        }
    } else if secondary(ui, "⏸  Alle pausieren") {
        handle.send(Action::PauseAll(true));
    }
}

fn needs_max(c: &Check) -> bool {
    matches!(c.level, Level::Warn | Level::Error)
}

/// "Braucht dich": open questions in the chats, problems with a fix, GitHub items only Max can unblock.
fn waiting(ui: &mut Ui, s: &Snapshot, health: &Health, handle: &Handle, target: &mut Option<Page>) {
    let github = match (&s.github, s.cfg()) {
        (Some(Ok(data)), Some(cfg)) => digest::waiting_on_github(data, &cfg.labels),
        _ => Vec::new(),
    };
    // without GitHub data "nothing waits" would be a guess
    let github_gap = match &s.github {
        None => Some("GitHub wird noch geladen …".to_string()),
        Some(Err(e)) => Some(format!("GitHub nicht erreichbar, Issues und PRs fehlen hier: {e}")),
        Some(Ok(data)) => data.needs_human.as_ref().err().map(|e| format!("needs-human-Issues nicht geladen: {e}")),
    };
    let unread = s.unread_questions();
    let problems: Vec<&Check> = health.checks.iter().filter(|c| needs_max(c)).collect();
    card(ui, Some("Braucht dich"), |ui| {
        if let Some(gap) = &github_gap {
            ui.horizontal(|ui| {
                widgets::dot(ui, theme::WARN, 4.0);
                ui.add(egui::Label::new(RichText::new(gap).color(MUTED).size(12.0)).truncate());
            });
        }
        if unread == 0 && problems.is_empty() && github.is_empty() {
            if github_gap.is_some() {
                return;
            }
            ui.horizontal(|ui| {
                widgets::dot(ui, theme::OK, 4.0);
                ui.label(RichText::new("Nichts wartet auf dich.").color(theme::OK));
            });
            return;
        }
        if unread > 0 {
            ui.horizontal(|ui| {
                pill(ui, "Frage", theme::ACCENT);
                ui.label(if unread == 1 { "Ein Teammitglied hat dir eine Frage gestellt.".to_string() } else { format!("{unread} offene Fragen im Team-Chat.") });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary(ui, "Zum Chat") {
                        *target = Some(Page::Team);
                    }
                });
            });
        }
        for c in problems {
            check_row(ui, c, handle, target);
        }
        let agenda = |items: &[&digest::Waiting]| items.iter().map(|w| AgendaItem { number: w.number, title: w.title.clone(), reason: w.reason.clone(), url: w.url.clone() }).collect::<Vec<_>>();
        if !github.is_empty() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} Issues und PRs warten auf dich", github.len())).color(MUTED).size(12.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let all: Vec<&digest::Waiting> = github.iter().collect();
                    let button = egui::Button::new(RichText::new("Gemeinsam durchgehen").color(egui::Color32::WHITE).strong()).fill(theme::ACCENT).corner_radius(egui::CornerRadius::same(8));
                    if ui.add(button).on_hover_text("Der Product Owner geht die Punkte einzeln mit dir im Chat durch: erklärt jeden in Klartext, empfiehlt eine Entscheidung und setzt deine Antwort um").clicked() {
                        handle.send(Action::Walkthrough(agenda(&all)));
                        *target = Some(Page::Team);
                    }
                });
            });
        }
        for w in &github {
            ui.horizontal(|ui| {
                pill(ui, &w.reason, if w.reason.contains("QA") { theme::ERROR } else { theme::WARN });
                ui.label(RichText::new(format!("#{}", w.number)).color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Durchgehen").on_hover_text("Mit dem Product Owner im Chat klären").clicked() {
                        handle.send(Action::Walkthrough(agenda(&[w])));
                        *target = Some(Page::Team);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| title_link(ui, &w.title, &w.url));
                });
            });
        }
    });
}

/// The newest finished PO pass's final report, with clickable links and #numbers.
fn po_report(ui: &mut Ui, s: &Snapshot, repo: &str, now: DateTime<Local>, target: &mut Option<Page>) {
    let Some(entry) = s.passes.iter().find(|e| e.pass.summary.as_deref().is_some_and(|t| !t.is_empty())) else { return };
    card(ui, None, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Letzter Bericht des Product Owners").size(13.0).strong());
            if let Some(t) = entry.file.started {
                ui.label(RichText::new(relative(t, now)).color(MUTED).size(12.0));
            }
            if matches!(entry.outcome(false), Outcome::Failed(_)) {
                pill(ui, "mit Fehler beendet", theme::ERROR);
            }
            if s.passes.first().is_some_and(|newest| newest.file.path != entry.file.path) {
                let working = s.agent_running && s.heartbeats.get(PO_ROLE).is_some_and(|h| h.state == "working");
                if working {
                    pill(ui, "neuer Lauf läuft gerade", theme::INFO);
                } else {
                    pill(ui, "neuerer Lauf ohne Bericht", theme::WARN);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.link(RichText::new("Alle Läufe öffnen").color(theme::ACCENT)).clicked() {
                    *target = Some(Page::Activity);
                }
            });
        });
        ui.add_space(6.0);
        if let Some(url) = super::message_text::show_in_repo(ui, entry.pass.summary.as_deref().unwrap_or_default(), Some(repo)) {
            crate::collector::open(&url);
        }
    });
}

fn kind_color(kind: EventKind) -> egui::Color32 {
    match kind {
        EventKind::Merged => theme::OK,
        EventKind::PrOpened => theme::INFO,
        EventKind::IssueCreated => theme::ACCENT,
        EventKind::IssueClosed => theme::MUTED,
        EventKind::GaveUp => theme::ERROR,
    }
}

fn day_label(t: DateTime<Local>, now: DateTime<Local>) -> String {
    let days = (now.date_naive() - t.date_naive()).num_days();
    match days {
        0 => "Heute".into(),
        1 => "Gestern".into(),
        _ => {
            const DAYS: [&str; 7] = ["Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag", "Sonntag"];
            use chrono::Datelike;
            format!("{}, {}", DAYS[t.weekday().num_days_from_monday() as usize], t.format("%d.%m."))
        }
    }
}

fn timeline(ui: &mut Ui, events: &[Event], now: DateTime<Local>, target: &mut Option<Page>) {
    card(ui, None, |ui| {
        if events.is_empty() {
            widgets::muted(ui, format!("In den letzten {TIMELINE_DAYS} Tagen nichts Fertiges."));
            return;
        }
        let mut day = String::new();
        for e in events.iter().take(TIMELINE_ROWS) {
            let label = day_label(e.when, now);
            if label != day {
                ui.add_space(if day.is_empty() { 0.0 } else { 8.0 });
                ui.label(RichText::new(&label).color(MUTED).size(11.5).strong());
                day = label;
            }
            ui.horizontal(|ui| {
                let cell = |ui: &mut Ui, width: f32, add: &mut dyn FnMut(&mut Ui)| {
                    ui.allocate_ui_with_layout(egui::vec2(width, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_min_width(width);
                        add(ui);
                    });
                };
                cell(ui, 38.0, &mut |ui| {
                    ui.label(RichText::new(e.when.format("%H:%M").to_string()).color(MUTED).size(11.5));
                });
                cell(ui, 84.0, &mut |ui| pill(ui, e.kind.label(), kind_color(e.kind)));
                let number = e.number.map(|n| format!("#{n}")).unwrap_or_default();
                cell(ui, 46.0, &mut |ui| {
                    ui.label(RichText::new(&number).color(MUTED));
                });
                let title = if e.title.is_empty() { number.clone() } else { e.title.clone() };
                cell(ui, ui.available_width(), &mut |ui| match &e.url {
                    Some(url) => title_link(ui, &title, url),
                    None => {
                        ui.add(egui::Label::new(title.as_str()).truncate());
                    }
                });
            });
        }
        if events.len() > TIMELINE_ROWS {
            ui.add_space(6.0);
            if ui.link(RichText::new(format!("{} ältere Einträge auf der Seite Aktivität", events.len() - TIMELINE_ROWS)).color(theme::ACCENT)).clicked() {
                *target = Some(Page::Activity);
            }
        }
    });
}

/// A title that opens `url`, cut to one line with the full text on hover.
fn title_link(ui: &mut Ui, title: &str, url: &str) {
    let link = ui.add(egui::Label::new(RichText::new(title).color(theme::ACCENT)).truncate().sense(egui::Sense::click()));
    if link.on_hover_text(url).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        crate::collector::open(url);
    }
}

/// All checks, folded while none needs Max (those already show under "Braucht dich").
fn checks(ui: &mut Ui, health: &Health, handle: &Handle, target: &mut Option<Page>) {
    let fine = health.checks.iter().filter(|c| !needs_max(c)).count();
    let title = if fine == health.checks.len() { format!("Technik · alle {} Prüfungen in Ordnung", health.checks.len()) } else { format!("Technik · {} von {} Prüfungen in Ordnung", fine, health.checks.len()) };
    card(ui, None, |ui| {
        egui::CollapsingHeader::new(RichText::new(title).size(12.5).strong()).id_salt("overview-health").default_open(false).show(ui, |ui| {
            for (i, c) in health.checks.iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                check_row(ui, c, handle, target);
            }
        });
    });
}

fn check_row(ui: &mut Ui, c: &Check, handle: &Handle, target: &mut Option<Page>) {
    ui.horizontal(|ui| {
        level_dot(ui, c.level, 5.0);
        ui.vertical(|ui| {
            ui.label(RichText::new(&c.title).strong());
            ui.add(egui::Label::new(RichText::new(&c.detail).color(MUTED).size(12.0)).wrap());
        });
        if let Some((label, fix)) = &c.fix {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let clicked = if c.level == Level::Error { primary(ui, label) } else { secondary(ui, label) };
                if clicked {
                    match fix_action(fix) {
                        Some(a) => handle.send(a),
                        None => *target = Some(Page::Setup),
                    }
                }
            });
        }
    });
}

/// `None` = the fix is a page (setup assistant), not an action.
fn fix_action(fix: &Fix) -> Option<Action> {
    Some(match fix {
        Fix::OpenSetup => return None,
        Fix::StartAgent => Action::Agent(Verb::Start),
        Fix::RestartAgent => Action::Agent(Verb::Restart),
        Fix::EnableAgentAutostart => Action::SetAgentAutostart(true),
        Fix::ResumeRole(role) => Action::SetRolePaused(role.clone(), false),
    })
}
