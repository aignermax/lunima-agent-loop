//! Tokens: what each role spent (today, 7 and 28 days, from the session logs) and where the
//! Claude subscription's limits stand against the pacing plan.

use super::theme::{self, MUTED};
use super::widgets::{card, muted, page_title, stat};
use crate::core::snapshot::Snapshot;
use crate::core::team::role_label;
use eframe::egui::{self, RichText, Ui};
use team_core::usage::{self, Limits, Report, Totals, Window};

pub fn show(ui: &mut Ui, s: &Snapshot) {
    page_title(ui, "Tokens", "Verbrauch pro Rolle aus den Sitzungsprotokollen · Limits aus der letzten Claude-Sitzung · alle 90 s aktualisiert");
    limits(ui, s);
    ui.add_space(12.0);
    match &s.usage {
        None => muted(ui, "Wird ausgewertet …"),
        Some(report) => {
            summary(ui, report);
            ui.add_space(12.0);
            roles(ui, report);
            ui.add_space(12.0);
            kinds(ui, report);
        }
    }
}

/// `1234567` → "1,2 M".
pub fn short(n: u64) -> String {
    match n {
        n if n >= 1_000_000_000 => format!("{:.1} Mrd", n as f64 / 1e9).replace('.', ","),
        n if n >= 1_000_000 => format!("{:.1} M", n as f64 / 1e6).replace('.', ","),
        n if n >= 1_000 => format!("{:.0} k", n as f64 / 1e3),
        n => n.to_string(),
    }
}

fn limits(ui: &mut Ui, s: &Snapshot) {
    card(ui, Some("Claude-Abo"), |ui| {
        let Some(l) = s.limits.get(usage::CLAUDE) else {
            muted(ui, "Noch keine Angabe — die erste Claude-Sitzung meldet die Auslastung.");
            return;
        };
        let now = chrono::Utc::now().timestamp();
        let (enabled, reserve) = s.cfg().map(|c| (c.pacing.enabled, c.pacing.reserve_percent)).unwrap_or((true, 15));
        window_row(ui, "5 Stunden", l.five_hour, now, None);
        let plan = l.seven_day.filter(|w| w.resets_at > now).map(|w| usage::weekly_plan(&w, now, f64::from(reserve) / 100.0));
        window_row(ui, "7 Tage", l.seven_day, now, plan);
        ui.add_space(4.0);
        let pacing = pacing_text(l, now, enabled, reserve);
        ui.label(RichText::new(pacing).color(MUTED).size(12.5));
    });
}

fn pacing_text(l: &Limits, now: i64, enabled: bool, reserve: u32) -> String {
    if !enabled {
        return "Pacing aus: die Rollen arbeiten bis zum harten Limit.".into();
    }
    match usage::hold(l, now, f64::from(reserve) / 100.0) {
        Some(h) => format!("Pacing hält neue Claude-Arbeit an: {} — bis {}.", h.reason, at(h.until)),
        None => format!("Im Plan: das Wochenbudget wird gleichmäßig bis zum Reset verteilt, {reserve} % bleiben frei für dich."),
    }
}

fn at(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0).map(|t| t.with_timezone(&chrono::Local).format("%d.%m. %H:%M").to_string()).unwrap_or_default()
}

fn window_row(ui: &mut Ui, name: &str, w: Option<Window>, now: i64, plan: Option<f64>) {
    ui.horizontal(|ui| {
        ui.add_sized([80.0, 18.0], egui::Label::new(RichText::new(name).color(MUTED)));
        let Some(w) = w.filter(|w| w.resets_at > now) else {
            muted(ui, "zurückgesetzt — neue Angabe mit der nächsten Sitzung");
            return;
        };
        let color = if plan.is_some_and(|p| w.utilization > p) || w.utilization >= usage::FIVE_HOUR_STOP { theme::WARN } else { theme::OK };
        let bar = egui::ProgressBar::new(w.utilization as f32).desired_width(260.0).fill(color).text(format!("{:.0} %", w.utilization * 100.0));
        ui.add(bar);
        let plan = plan.map(|p| format!(" · Plan jetzt {:.0} %", p * 100.0)).unwrap_or_default();
        muted(ui, format!("Reset {}{plan}", at(w.resets_at)));
    });
}

fn summary(ui: &mut Ui, r: &Report) {
    let all = |i: usize| r.roles.values().fold(Totals::default(), |mut t, slots| {
        t.sessions += slots[i].sessions;
        t.input += slots[i].input;
        t.cache_read += slots[i].cache_read;
        t.cache_write += slots[i].cache_write;
        t.output += slots[i].output;
        t
    });
    let (today, week, month) = (all(0), all(1), all(2));
    let cached = if month.tokens() > 0 { month.cache_read as f64 / month.tokens() as f64 * 100.0 } else { 0.0 };
    ui.columns(4, |c| {
        stat(&mut c[0], "Heute", &short(today.tokens()), &format!("{} Sitzungen", today.sessions));
        stat(&mut c[1], "7 Tage", &short(week.tokens()), &format!("{} Sitzungen", week.sessions));
        stat(&mut c[2], "28 Tage", &short(month.tokens()), &format!("{} Sitzungen", month.sessions));
        stat(&mut c[3], "Cache-Anteil (28 T.)", &format!("{cached:.0} %"), "gelesener Kontext");
    });
}

fn roles(ui: &mut Ui, r: &Report) {
    card(ui, Some("Pro Rolle"), |ui| {
        let mut rows: Vec<_> = r.roles.iter().collect();
        rows.sort_by_key(|(_, slots)| std::cmp::Reverse(slots[1].tokens()));
        egui::Grid::new("token-roles").num_columns(6).striped(true).spacing([18.0, 4.0]).show(ui, |ui| {
            for h in ["Rolle", "Heute", "7 Tage", "28 Tage", "Ø pro Sitzung", "Ausgabe (7 T.)"] {
                ui.label(RichText::new(h).color(MUTED).size(12.0));
            }
            ui.end_row();
            for (role, slots) in rows {
                ui.label(label(role));
                for t in slots {
                    ui.label(if t.sessions == 0 { "–".to_string() } else { format!("{} ({})", short(t.tokens()), t.sessions) });
                }
                let per = slots[2].tokens().checked_div(slots[2].sessions).unwrap_or(0);
                ui.label(short(per));
                ui.label(short(slots[1].output));
                ui.end_row();
            }
        });
        ui.add_space(4.0);
        muted(ui, "Tokens (Sitzungen). Gezählt wird die Abschlussmeldung jeder Sitzung; laufende und abgebrochene fehlen.");
    });
}

fn label(role: &str) -> String {
    match role {
        "chat" => "Chat".into(),
        r => match role_label(r) {
            "Rolle" => r.to_string(),
            l => l.to_string(),
        },
    }
}

fn kinds(ui: &mut Ui, r: &Report) {
    card(ui, Some("Wofür (28 Tage)"), |ui| {
        let mut rows: Vec<_> = r.kinds.iter().collect();
        rows.sort_by_key(|(_, t)| std::cmp::Reverse(t.tokens()));
        let total: u64 = rows.iter().map(|(_, t)| t.tokens()).sum::<u64>().max(1);
        egui::Grid::new("token-kinds").num_columns(4).striped(true).spacing([18.0, 4.0]).show(ui, |ui| {
            for (key, t) in rows.into_iter().take(14) {
                let (role, kind) = key.split_once('/').unwrap_or((key, ""));
                ui.label(format!("{} · {}", label(role), kind_label(kind)));
                ui.label(short(t.tokens()));
                ui.label(format!("{:.0} %", t.tokens() as f64 / total as f64 * 100.0));
                ui.label(RichText::new(format!("{} Sitzungen", t.sessions)).color(MUTED));
                ui.end_row();
            }
        });
    });
}

fn kind_label(kind: &str) -> &str {
    match kind {
        "issue" => "Umsetzung",
        "review" => "Code-Review",
        "retry" => "Nachbesserung",
        "qafix" => "QA-Fix",
        "po-merge" => "Merge-Check",
        "product-owner" => "Durchlauf",
        k => k,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_counts_read_short() {
        assert_eq!(short(950), "950");
        assert_eq!(short(12_400), "12 k");
        assert_eq!(short(1_250_000), "1,2 M");
        assert_eq!(short(3_400_000_000), "3,4 Mrd");
    }

    #[test]
    fn the_pacing_line_says_why_new_work_waits() {
        let now = 1_800_000_000;
        let ahead = Limits { observed_at: now, five_hour: None, seven_day: Some(Window { utilization: 0.7, resets_at: now + 5 * 86400 }) };
        assert!(pacing_text(&ahead, now, true, 15).starts_with("Pacing hält neue Claude-Arbeit an: Wochenbudget zu 70 %"));
        assert!(pacing_text(&ahead, now, false, 15).starts_with("Pacing aus"));
        let on_plan = Limits { seven_day: Some(Window { utilization: 0.1, resets_at: now + 5 * 86400 }), ..ahead };
        assert!(pacing_text(&on_plan, now, true, 15).contains("15 % bleiben frei"));
    }
}
