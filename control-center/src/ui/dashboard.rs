//! The dashboard parts of the overview: key figures, 14-day charts (run activity, finished
//! tasks with the backlog by status, success rate), one card per role and the newest tasks.

use super::charts::{self, Series};
use super::theme::{self, MUTED};
use super::tokens::short;
use super::widgets::{dot, muted};
use crate::core::agent_files::HistoryEntry;
use crate::core::snapshot::{relative, Snapshot};
use crate::core::team::{role_enabled, role_label, ROLES};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};
use eframe::egui::{self, Color32, RichText, Ui};
use team_core::usage::{self, RunOutcome};

const DAYS: i64 = 14;
const TASK_ROWS: usize = 12;

const GREEN: Color32 = Color32::from_rgb(0x34, 0xC7, 0x7B);
const AMBER: Color32 = Color32::from_rgb(0xF5, 0xA5, 0x24);
const RED: Color32 = Color32::from_rgb(0xEF, 0x44, 0x4F);
const GREY: Color32 = Color32::from_rgb(0x6B, 0x71, 0x7E);
const BLUE: Color32 = Color32::from_rgb(0x4C, 0x9A, 0xFF);
const VIOLET: Color32 = Color32::from_rgb(0x9B, 0x7B, 0xFF);
const YELLOW: Color32 = Color32::from_rgb(0xE8, 0xB9, 0x1A);

pub fn heading(ui: &mut Ui, title: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(title.to_uppercase()).size(11.0).color(MUTED).strong());
    ui.add_space(4.0);
}

/// A dashboard tile: big number, caption, one muted line.
fn tile(ui: &mut Ui, value: &str, caption: &str, sub: &str) {
    theme::card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(value).size(22.0).color(theme::TEXT));
        ui.label(RichText::new(caption).size(12.0));
        ui.label(RichText::new(sub).size(11.0).color(MUTED));
    });
}

/// Agents, tasks, tokens, weekly limit.
pub fn figures(ui: &mut Ui, s: &Snapshot) {
    let enabled: Vec<&str> = ROLES.iter().map(|(r, _)| *r).filter(|r| s.cfg().is_some_and(|c| role_enabled(c, r))).collect();
    let working = enabled.iter().filter(|r| s.heartbeats.get(**r).is_some_and(|h| h.state == "working")).count();
    let paused = enabled.iter().filter(|r| s.pauses.contains_key(**r) || s.heartbeats.get(**r).is_some_and(|h| h.state == "paused")).count();
    let tasks = task_status(s);
    let week = s.usage.as_ref().map(|r| r.roles.values().fold((0u64, 0u64, 0.0f64), |(t, n, c), slots| (t + slots[1].tokens(), n + slots[1].sessions, c + slots[1].cost_usd)));
    let now = chrono::Utc::now().timestamp();
    let limit = s.limits.get(usage::CLAUDE).and_then(|l| l.seven_day).filter(|w| w.resets_at > now);
    ui.columns(4, |c| {
        tile(&mut c[0], &enabled.len().to_string(), "Agenten aktiv", &format!("{working} arbeiten, {paused} pausiert"));
        match &tasks {
            Some(t) => tile(&mut c[1], &t[1].to_string(), "Tasks in Arbeit", &format!("{} offen, {} im Review, {} blockiert", t[0], t[2] + t[3], t[4])),
            None => tile(&mut c[1], "–", "Tasks in Arbeit", "GitHub wird geladen …"),
        }
        match week {
            Some((tokens, sessions, cost)) => tile(&mut c[2], &short(tokens), "Tokens, 7 Tage", &format!("{sessions} Sitzungen · Listenpreis {cost:.0} USD")),
            None => tile(&mut c[2], "–", "Tokens, 7 Tage", "wird ausgewertet …"),
        }
        match limit {
            Some(w) => {
                let reserve = s.cfg().map_or(15, |c| c.pacing.reserve_percent);
                let plan = usage::weekly_plan(&w, now, f64::from(reserve) / 100.0);
                tile(&mut c[3], &format!("{:.0} %", w.utilization * 100.0), "Claude-Wochenlimit", &format!("Plan jetzt {:.0} % · Reset {}", plan * 100.0, reset(w.resets_at)))
            }
            None => tile(&mut c[3], "–", "Claude-Wochenlimit", "noch keine Angabe"),
        }
    });
}

fn reset(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0).map(|t| t.with_timezone(&Local).format("%d.%m. %H:%M").to_string()).unwrap_or_default()
}

/// Agent work right now: [to do, in progress, in review, ready to merge, blocked].
fn task_status(s: &Snapshot) -> Option<[usize; 5]> {
    let (Some(Ok(g)), Some(cfg)) = (&s.github, s.cfg()) else { return None };
    let l = &cfg.labels;
    let open = g.recent_issues.iter().filter(|i| i.state.eq_ignore_ascii_case("open") && i.has_label(&l.task));
    let blocked = g.needs_human.as_ref().map_or(0, |v| v.len());
    let (mut todo, mut running) = (0, 0);
    for i in open.filter(|i| !i.has_label(&l.needs_human)) {
        if i.has_label(&l.running) {
            running += 1;
        } else {
            todo += 1;
        }
    }
    let prs: Vec<_> = g.open_prs.iter().filter(|p| l.pr.is_empty() || p.has_label(&l.pr)).collect();
    let ready = prs.iter().filter(|p| p.has_label(&l.qa_passed)).count();
    Some([todo, running, prs.len() - ready, ready, blocked])
}

/// Run activity, tasks, success rate over the last 14 days.
pub fn charts(ui: &mut Ui, s: &Snapshot) {
    let today = Local::now().date_naive();
    let days = charts::last_days(today, DAYS);
    let key = |d: &NaiveDate| d.format("%Y-%m-%d").to_string();
    let runs: Vec<[u32; 4]> = days.iter().map(|d| s.usage.as_ref().and_then(|r| r.runs.get(&key(d)).copied()).unwrap_or_default()).collect();
    ui.columns(3, |c| {
        chart_card(&mut c[0], "Run Activity", |ui| {
            let series = [Series { label: "Erfolgreich", color: GREEN }, Series { label: "Nachgebessert", color: AMBER }, Series { label: "Fehler", color: RED }, Series { label: "Abgebrochen", color: GREY }];
            let values: Vec<Vec<f32>> = runs.iter().map(|r| r.iter().map(|v| *v as f32).collect()).collect();
            charts::day_bars(ui, &days, &values, &series, None, |i| {
                let r = runs[i];
                format!("{} erfolgreich · {} nachgebessert · {} Fehler · {} abgebrochen", r[0], r[1], r[2], r[3])
            });
        });
        chart_card(&mut c[1], "Tasks", |ui| tasks_chart(ui, s, &days));
        chart_card(&mut c[2], "Erfolgsquote", |ui| {
            let rate: Vec<Option<f32>> = runs.iter().map(|r| {
                let all: u32 = r.iter().sum();
                (all > 0).then(|| (r[RunOutcome::Succeeded.index()] + r[RunOutcome::Recovered.index()]) as f32 / all as f32)
            }).collect();
            let values: Vec<Vec<f32>> = rate.iter().map(|r| vec![r.unwrap_or(0.0)]).collect();
            charts::day_bars(ui, &days, &values, &[Series { label: "Sitzungen ohne Fehler und Abbruch", color: YELLOW }], Some(1.0), |i| match rate[i] {
                Some(r) => format!("{:.0} % von {} Sitzungen", r * 100.0, runs[i].iter().sum::<u32>()),
                None => "keine Sitzung".into(),
            });
        });
    });
}

fn chart_card(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    theme::card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).size(12.0));
        ui.label(RichText::new(format!("Letzte {DAYS} Tage")).size(11.0).color(MUTED));
        ui.add_space(6.0);
        add(ui);
    });
}

fn history_time(e: &HistoryEntry) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(&e.timestamp, "%Y-%m-%d %H:%M:%S").ok()
}

/// Finished issues per day (PR vs. unfinished) and the backlog by status right now.
fn tasks_chart(ui: &mut Ui, s: &Snapshot, days: &[NaiveDate]) {
    let mut per_day = vec![[0u32; 2]; days.len()];
    for e in &s.history {
        let Some(t) = history_time(e) else { continue };
        if let Some(i) = days.iter().position(|d| *d == t.date()) {
            per_day[i][if e.completed { 0 } else { 1 }] += 1;
        }
    }
    let values: Vec<Vec<f32>> = per_day.iter().map(|d| d.iter().map(|v| *v as f32).collect()).collect();
    let series = [Series { label: "Fertig (PR)", color: GREEN }, Series { label: "Unfertig abgegeben", color: AMBER }];
    charts::day_bars(ui, days, &values, &series, None, |i| format!("{} fertig · {} unfertig", per_day[i][0], per_day[i][1]));
    ui.add_space(6.0);
    let Some(t) = task_status(s) else {
        muted(ui, "Status: GitHub wird geladen …");
        return;
    };
    let colors = [GREY, BLUE, VIOLET, GREEN, RED];
    charts::share_bar(ui, &t.iter().zip(colors).map(|(v, c)| (*v as f32, c)).collect::<Vec<_>>());
    let labels = ["Offen", "In Arbeit", "Review", "Bereit", "Blockiert"];
    let named: Vec<String> = labels.iter().zip(t).map(|(l, v)| format!("{l} {v}")).collect();
    charts::legend(ui, &named.iter().zip(colors).map(|(l, c)| Series { label: l, color: c }).collect::<Vec<_>>());
}

/// One card per enabled role: state, what it does, its tokens and busy time this week.
pub fn agents(ui: &mut Ui, s: &Snapshot) {
    let roles: Vec<&str> = ROLES.iter().map(|(r, _)| *r).filter(|r| s.cfg().is_some_and(|c| role_enabled(c, r))).collect();
    if roles.is_empty() {
        return;
    }
    let now = Local::now();
    let per_row = roles.len().min(3);
    for chunk in roles.chunks(per_row) {
        ui.columns(per_row, |c| {
            for (ui, role) in c.iter_mut().zip(chunk) {
                agent_card(ui, s, role, now);
            }
        });
        ui.add_space(6.0);
    }
}

fn agent_card(ui: &mut Ui, s: &Snapshot, role: &str, now: DateTime<Local>) {
    let hb = s.heartbeats.get(role);
    let paused = s.pauses.get(role).map(String::as_str).or_else(|| hb.filter(|h| h.state == "paused").and_then(|h| h.reason()));
    let (color, state) = match (hb.map(|h| h.state.as_str()), paused) {
        (_, Some(_)) => (AMBER, "pausiert"),
        (Some("working"), _) => (BLUE, "arbeitet"),
        (Some(_), _) => (GREEN, "bereit"),
        (None, _) => (GREY, "kein Lebenszeichen"),
    };
    theme::card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            dot(ui, color, 3.5);
            ui.label(RichText::new(role_label(role)).size(12.5).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(state).size(11.0).color(color));
            });
        });
        let doing = match paused {
            Some(reason) => reason.to_string(),
            None => hb.map(detail_text).filter(|t| !t.is_empty()).unwrap_or_else(|| "wartet auf Arbeit".into()),
        };
        ui.add(egui::Label::new(RichText::new(doing).size(11.5).color(if paused.is_some() { MUTED } else { theme::TEXT })).truncate());
        let since = hb.and_then(|h| h.since).map(|t| format!("seit {}", relative(t, now).trim_start_matches("vor ")) ).unwrap_or_default();
        let week = s.usage.as_ref().and_then(|r| r.roles.get(role).map(|slots| (slots[1].tokens(), r.busy_ms.get(role).copied().unwrap_or(0))));
        let usage = week.map(|(t, ms)| format!("{} Tokens · {} aktiv (7 T.)", short(t), hours(ms))).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(RichText::new(usage).size(11.0).color(MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(since).size(11.0).color(MUTED));
            });
        });
    });
}

/// `{repo: o/r, issue: 12}` → "o/r · 12".
fn detail_text(h: &crate::core::agent_files::Heartbeat) -> String {
    h.detail.values().filter_map(|v| match v {
        serde_json::Value::String(s) if !s.is_empty() => Some(s.clone()),
        serde_json::Value::Number(n) => Some(format!("#{n}")),
        _ => None,
    }).collect::<Vec<_>>().join(" · ")
}

/// 5_400_000 ms → "1,5 h"; under an hour in minutes.
pub fn hours(ms: u64) -> String {
    let min = ms / 60_000;
    if min < 60 {
        format!("{min} min")
    } else {
        format!("{:.1} h", ms as f64 / 3_600_000.0).replace('.', ",")
    }
}

/// The newest finished issues: outcome, title, repo, cost, duration, age.
pub fn recent_tasks(ui: &mut Ui, s: &Snapshot) {
    theme::card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        if s.history.is_empty() {
            muted(ui, "Noch keine abgeschlossenen Issues.");
            return;
        }
        let now = Local::now();
        for (i, e) in s.history.iter().take(TASK_ROWS).enumerate() {
            if i > 0 {
                ui.separator();
            }
            ui.horizontal(|ui| {
                let (icon, color) = if e.completed { ("✔", GREEN) } else { ("◐", AMBER) };
                ui.label(RichText::new(icon).size(11.0).color(color));
                let age = history_time(e).and_then(|t| t.and_local_timezone(Local).single()).map(|t| relative(t, now)).unwrap_or_default();
                let repo = e.repository.rsplit('/').next().unwrap_or("").to_string();
                let meta = format!("{repo} #{} · {} · {}", e.number, e.duration_sec.map(|d| hours(d as u64 * 1000)).unwrap_or_default(), age);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(meta).size(11.0).color(MUTED));
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let title = RichText::new(&e.title).size(11.5);
                        match &e.pr_url {
                            Some(url) => {
                                if ui.add(egui::Label::new(title.color(theme::ACCENT)).truncate().sense(egui::Sense::click())).on_hover_text(url).clicked() {
                                    crate::collector::open(url);
                                }
                            }
                            None => {
                                ui.add(egui::Label::new(title).truncate());
                            }
                        }
                    });
                });
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_in_minutes_or_hours() {
        assert_eq!(hours(25 * 60_000), "25 min");
        assert_eq!(hours(5_400_000), "1,5 h");
    }
}
