//! The memory card on the overview: how full the computer is and how close that is to the
//! agent's two floors, what the agent uses per role, the largest other programs, the last
//! 24 hours, and helper processes left behind by sessions that no longer exist.

use super::theme::{self, MUTED};
use super::widgets::{card, pill};
use crate::collector::{Action, Handle};
use crate::core::memory::{format_bytes, format_mb, MemoryView, ProcId, Usage};
use crate::core::memory_history::{Sample, SPAN_SECS};
use eframe::egui::{self, Color32, CornerRadius, Rect, RichText, Sense, Stroke, Ui};

const AGENT: Color32 = theme::ACCENT;
const OTHER: Color32 = Color32::from_rgb(0x4A, 0x50, 0x5C);
const CHART_H: f32 = 70.0;

pub fn show(ui: &mut Ui, view: Option<&MemoryView>, history: &[Sample], handle: &Handle) {
    card(ui, None, |ui| {
        let Some(v) = view else {
            super::widgets::muted(ui, "Arbeitsspeicher wird gemessen …");
            return;
        };
        headline(ui, v);
        ui.add_space(6.0);
        bar(ui, v);
        ui.add_space(8.0);
        ui.columns(2, |c| {
            agent_list(&mut c[0], v);
            others_list(&mut c[1], v);
        });
        ui.add_space(8.0);
        chart(ui, v, history);
        if !v.orphans.is_empty() {
            ui.add_space(8.0);
            orphans(ui, v, handle);
        }
    });
}

/// Free memory against the agent's floors, in words.
fn status(v: &MemoryView) -> (&'static str, Color32) {
    if v.available_mb < v.kill_floor_mb {
        ("Notbremse: der Agent bricht laufende Arbeit ab", theme::ERROR)
    } else if v.available_mb < v.start_floor_mb {
        ("Knapp: der Agent startet keine neue Arbeit", theme::WARN)
    } else {
        ("Genug frei", theme::OK)
    }
}

fn headline(ui: &mut Ui, v: &MemoryView) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Arbeitsspeicher").size(13.0).strong());
        ui.label(RichText::new(format!("{} von {} belegt · {} frei", format_mb(v.used_mb()), format_mb(v.total_mb), format_mb(v.available_mb))).color(MUTED).size(12.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (text, color) = status(v);
            pill(ui, text, color);
        });
    });
}

/// One bar for the whole computer: agent, everything else, free; with the two floors marked
/// where free memory would reach them.
fn bar(ui: &mut Ui, v: &MemoryView) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 14.0), Sense::hover());
    let painter = ui.painter_at(rect.expand(2.0));
    painter.rect_filled(rect, CornerRadius::same(4), theme::BORDER);
    let total = v.total_mb.max(1) as f32;
    let agent_mb = v.agent.as_ref().map_or(0, |a| a.bytes / (1024 * 1024)) as f32;
    let used = v.used_mb() as f32;
    let x = |mb: f32| rect.left() + (mb / total).clamp(0.0, 1.0) * rect.width();
    painter.rect_filled(Rect::from_min_max(rect.min, egui::pos2(x(used), rect.bottom())), CornerRadius::same(4), OTHER);
    painter.rect_filled(Rect::from_min_max(rect.min, egui::pos2(x(agent_mb.min(used)), rect.bottom())), CornerRadius::same(4), AGENT);
    for (floor, color) in [(v.start_floor_mb, theme::WARN), (v.kill_floor_mb, theme::ERROR)] {
        let fx = x(total - floor as f32);
        painter.line_segment([egui::pos2(fx, rect.top() - 2.0), egui::pos2(fx, rect.bottom() + 2.0)], Stroke::new(2.0_f32, color));
    }
    response.on_hover_text(format!(
        "Team-Agent: {}\nAndere Programme: {}\nFrei: {}\n\nGelbe Linie: ab hier startet der Agent keine neue Arbeit ({} frei)\nRote Linie: ab hier bricht er laufende Arbeit ab ({} frei)\nEinstellbar unter Einstellungen → Budgets.",
        format_mb(agent_mb as u64),
        format_mb((used - agent_mb).max(0.0) as u64),
        format_mb(v.available_mb),
        format_mb(v.start_floor_mb),
        format_mb(v.kill_floor_mb)
    ));
    super::charts::legend(ui, &[super::charts::Series { label: "Team-Agent", color: AGENT }, super::charts::Series { label: "Andere Programme", color: OTHER }, super::charts::Series { label: "Grenze neue Arbeit", color: theme::WARN }, super::charts::Series { label: "Notbremse", color: theme::ERROR }]);
}

/// A row: label, detail, size, and a slim bar relative to `max`.
fn usage_row(ui: &mut Ui, u: &Usage, max: u64, color: Color32) {
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(RichText::new(&u.label).size(12.0)).truncate());
        if !u.detail.is_empty() {
            ui.add(egui::Label::new(RichText::new(&u.detail).size(11.0).color(MUTED)).truncate());
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(format_bytes(u.bytes)).size(12.0));
        });
    });
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 3.0), Sense::hover());
    let w = if max == 0 { 0.0 } else { u.bytes as f32 / max as f32 * rect.width() };
    ui.painter().rect_filled(Rect::from_min_size(rect.min, egui::vec2(w, rect.height())), CornerRadius::same(1), color);
    ui.add_space(3.0);
}

fn agent_list(ui: &mut Ui, v: &MemoryView) {
    match &v.agent {
        None => {
            ui.label(RichText::new("Team-Agent").size(12.0).strong());
            super::widgets::muted(ui, "läuft gerade nicht");
        }
        Some(a) => {
            ui.label(RichText::new(format!("Team-Agent · {}", format_bytes(a.bytes))).size(12.0).strong());
            let max = a.roles.first().map_or(0, |r| r.bytes);
            for r in &a.roles {
                usage_row(ui, r, max, AGENT);
            }
        }
    }
}

fn others_list(ui: &mut Ui, v: &MemoryView) {
    ui.label(RichText::new("Größte andere Programme").size(12.0).strong());
    let max = v.others.first().map_or(0, |o| o.bytes);
    for o in &v.others {
        usage_row(ui, o, max, OTHER);
    }
}

/// Used memory over 24 hours with the agent's share and the two floors.
fn chart(ui: &mut Ui, v: &MemoryView, history: &[Sample]) {
    ui.label(RichText::new("Letzte 24 Stunden").size(12.0).strong());
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), CHART_H), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, theme::BORDER));
    let total = v.total_mb.max(1) as f32;
    let now = chrono::Utc::now().timestamp();
    let x = |at: i64| rect.right() - ((now - at) as f32 / SPAN_SECS as f32).clamp(0.0, 1.0) * rect.width();
    let y = |mb: u64| rect.bottom() - (mb as f32 / total).clamp(0.0, 1.0) * rect.height();
    let step = (rect.width() / (SPAN_SECS as f32 / 60.0)).max(1.0);
    for s in history {
        let (sx, top, agent) = (x(s.at), y(s.used_mb), y(s.agent_mb));
        painter.rect_filled(Rect::from_min_max(egui::pos2(sx - step, top), egui::pos2(sx, rect.bottom())), CornerRadius::ZERO, OTHER);
        painter.rect_filled(Rect::from_min_max(egui::pos2(sx - step, agent), egui::pos2(sx, rect.bottom())), CornerRadius::ZERO, AGENT);
    }
    for (floor, color) in [(v.start_floor_mb, theme::WARN), (v.kill_floor_mb, theme::ERROR)] {
        let fy = y(v.total_mb.saturating_sub(floor));
        painter.line_segment([egui::pos2(rect.left(), fy), egui::pos2(rect.right(), fy)], Stroke::new(1.0_f32, theme::tint(color, 160)));
    }
    if history.is_empty() {
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, "Der Verlauf beginnt jetzt", egui::FontId::proportional(11.0), MUTED);
    }
    if let Some(pos) = response.hover_pos() {
        let at = now - ((rect.right() - pos.x) / rect.width() * SPAN_SECS as f32) as i64;
        if let Some(s) = history.iter().min_by_key(|s| (s.at - at).abs()).filter(|s| (s.at - at).abs() <= 300) {
            painter.line_segment([egui::pos2(x(s.at), rect.top()), egui::pos2(x(s.at), rect.bottom())], Stroke::new(1.0_f32, theme::tint(theme::TEXT, 60)));
            let when = chrono::DateTime::from_timestamp(s.at, 0).map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string()).unwrap_or_default();
            response.on_hover_text(format!("{when}\nbelegt: {}\nTeam-Agent: {}", format_mb(s.used_mb), format_mb(s.agent_mb)));
        }
    }
    ui.horizontal(|ui| {
        let label = |t: &str| RichText::new(t).size(11.0).color(MUTED);
        ui.label(label("vor 24 Std."));
        ui.add_space((ui.available_width() / 2.0 - 60.0).max(0.0));
        ui.label(label("vor 12 Std."));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(label("jetzt"));
        });
    });
}

/// Left-behind helpers with a two-step cleanup: the first click asks, the second ends them.
fn orphans(ui: &mut Ui, v: &MemoryView, handle: &Handle) {
    // the processes shown when Max clicked "Beenden …": exactly these are ended on "Ja"
    let confirm_id = egui::Id::new("memory-orphans-confirm");
    let mut confirming: Option<Vec<ProcId>> = ui.data(|d| d.get_temp(confirm_id));
    let mut names: Vec<String> = Vec::new();
    for o in &v.orphans {
        let n = v.orphans.iter().filter(|x| x.label == o.label).count();
        let name = if n > 1 { format!("{} ×{n}", o.label) } else { o.label.clone() };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let count = v.orphans.len();
    ui.horizontal(|ui| {
        pill(ui, "Aufräumen", theme::WARN);
        let what = if count == 1 { "Ein alter Hilfsprozess".to_string() } else { format!("{count} alte Hilfsprozesse") };
        ui.add(egui::Label::new(RichText::new(format!("{what} ohne Sitzung belegen {} ({})", format_bytes(v.orphan_bytes()), names.join(", "))).size(12.0)).truncate())
            .on_hover_text("Hilfsserver (MCP, codegraph) von KI-Sitzungen, die nicht mehr laufen. Sie tun nichts mehr und können weg. Prozesse einer laufenden Sitzung zählen hier nie dazu.");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(ids) = confirming.clone() {
                if ui.button("Abbrechen").clicked() {
                    confirming = None;
                }
                let yes = egui::Button::new(RichText::new("Ja, beenden").color(Color32::WHITE).strong()).fill(theme::ERROR).corner_radius(CornerRadius::same(8));
                if ui.add(yes).clicked() {
                    handle.send(Action::CleanupOrphans(ids));
                    confirming = None;
                }
            } else if ui.button("Beenden …").clicked() {
                confirming = Some(v.orphans.iter().flat_map(|o| o.ids.iter().copied()).collect());
            }
        });
    });
    ui.data_mut(|d| match confirming {
        Some(ids) => d.insert_temp(confirm_id, ids),
        None => d.remove::<Vec<ProcId>>(confirm_id),
    });
}
