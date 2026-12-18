//! Small charts painted with egui's painter: stacked day bars with a legend, and a slim
//! horizontal share bar. No plotting crate: the dashboard needs nothing more.

use super::theme::{self, MUTED};
use chrono::NaiveDate;
use eframe::egui::{self, Color32, CornerRadius, Rect, RichText, Sense, Ui};

/// One series of a stacked chart.
pub struct Series<'a> {
    pub label: &'a str,
    pub color: Color32,
}

/// Height of the bar area.
const PLOT_H: f32 = 96.0;

/// Stacked bars, one per day (oldest first), with first/middle/last date and a legend.
/// `values[day][series]`; `max` scales the bars (None = the tallest day).
pub fn day_bars(ui: &mut Ui, days: &[NaiveDate], values: &[Vec<f32>], series: &[Series], max: Option<f32>, hover: impl Fn(usize) -> String) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, PLOT_H), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.line_segment([rect.left_bottom(), rect.right_bottom()], egui::Stroke::new(1.0_f32, theme::BORDER));
    let top = max.unwrap_or_else(|| values.iter().map(|v| v.iter().sum::<f32>()).fold(0.0, f32::max)).max(1e-6);
    let n = days.len().max(1) as f32;
    let slot = rect.width() / n;
    let bar = (slot * 0.62).clamp(3.0, 28.0);
    let mut hovered = None;
    for (i, v) in values.iter().enumerate() {
        let x = rect.left() + slot * (i as f32 + 0.5);
        let mut y = rect.bottom();
        for (j, value) in v.iter().enumerate() {
            if *value <= 0.0 {
                continue;
            }
            let h = value / top * (PLOT_H - 4.0);
            let r = Rect::from_min_max(egui::pos2(x - bar / 2.0, y - h), egui::pos2(x + bar / 2.0, y));
            painter.rect_filled(r, CornerRadius::ZERO, series.get(j).map_or(MUTED, |s| s.color));
            y -= h;
        }
        let column = Rect::from_min_max(egui::pos2(x - slot / 2.0, rect.top()), egui::pos2(x + slot / 2.0, rect.bottom()));
        if response.hovered() && response.hover_pos().is_some_and(|p| column.contains(p)) {
            hovered = Some(i);
            painter.rect_filled(column, CornerRadius::ZERO, theme::tint(theme::TEXT, 8));
        }
    }
    if let Some(i) = hovered {
        response.on_hover_text(format!("{}\n{}", days[i].format("%d.%m."), hover(i)));
    }
    axis(ui, days);
    legend(ui, series);
}

/// First, middle and last date under a chart.
fn axis(ui: &mut Ui, days: &[NaiveDate]) {
    let (Some(first), Some(last)) = (days.first(), days.last()) else { return };
    let mid = days[days.len() / 2];
    ui.horizontal(|ui| {
        let w = ui.available_width();
        let label = |d: &NaiveDate| RichText::new(d.format("%d.%m.").to_string()).size(11.0).color(MUTED);
        ui.label(label(first));
        ui.add_space((w / 2.0 - 56.0).max(0.0));
        ui.label(label(&mid));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(label(last));
        });
    });
}

pub fn legend(ui: &mut Ui, series: &[Series]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for s in series {
            super::widgets::dot(ui, s.color, 3.0);
            ui.label(RichText::new(s.label).size(11.0).color(MUTED));
            ui.add_space(6.0);
        }
    });
}

/// A slim bar split by share, e.g. tasks by status right now.
pub fn share_bar(ui: &mut Ui, parts: &[(f32, Color32)]) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(4), theme::BORDER);
    let total: f32 = parts.iter().map(|(v, _)| v).sum();
    if total <= 0.0 {
        return;
    }
    let mut x = rect.left();
    for (v, color) in parts {
        let w = v / total * rect.width();
        if w > 0.0 {
            painter.rect_filled(Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(x + w, rect.bottom())), CornerRadius::ZERO, *color);
        }
        x += w;
    }
}

/// The last `n` days up to `today`, oldest first.
pub fn last_days(today: NaiveDate, n: i64) -> Vec<NaiveDate> {
    (0..n).rev().map(|i| today - chrono::Duration::days(i)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_days_end_today_oldest_first() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        let d = last_days(today, 14);
        assert_eq!((d.len(), d[0], d[13]), (14, NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(), today));
    }
}
