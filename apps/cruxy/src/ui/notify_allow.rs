//! Cruxy's Server Notifications plugin (Cruxy's NotificationAllowList):
//! the servers you tick may notify you, every other one is muted with a
//! real Discord mute (so your phone follows), servers you join later too.

use crate::app::Cruxy;
use crate::style::Theme;
use crate::ui::guild_menu::GuildAct;
use discord::model::Id;
use eframe::egui::{self, vec2, Color32, RichText, Sense, Stroke};
use plugins::plugins::fx_plugins::NOTIFY_ALLOW_ID;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// How often the mutes are checked against your picks.
const CHECK: Duration = Duration::from_secs(5);

thread_local! {
    static LAST: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// The ticked servers, from the plugin's "allowed" value.
pub fn allowed(settings: &plugins::PluginSettings) -> HashSet<u64> {
    settings.list("allowed").iter().filter_map(|s| s.parse().ok()).collect()
}

pub fn to_value(ids: &HashSet<u64>) -> plugins::SettingValue {
    let mut v: Vec<u64> = ids.iter().copied().collect();
    v.sort_unstable();
    plugins::SettingValue::Text(v.iter().map(u64::to_string).collect::<Vec<_>>().join(","))
}

impl Cruxy {
    /// Every few seconds while the plugin is on: mute the servers you didn't
    /// tick and unmute the ones you did (only those not already so).
    pub fn enforce_notify_allow(&mut self) {
        let Some(entry) = self.plugins.enabled(NOTIFY_ALLOW_ID) else { return };
        if self.store.me.is_none() || self.store.guilds.is_empty() || LAST.with(|l| l.get().is_some_and(|t| t.elapsed() < CHECK)) {
            return;
        }
        LAST.with(|l| l.set(Some(Instant::now())));
        // Nothing until you've picked (turning the plugin on mustn't mute
        // every server before you had a chance to tick any).
        if !entry.settings.values().contains_key("allowed") {
            return;
        }
        let allow = allowed(&entry.settings);
        let guilds: Vec<Id> = self.store.guilds.keys().copied().collect();
        // A few at a time, so a long server list doesn't hit Discord's rate limit.
        let mut budget = 5;
        for g in guilds {
            if budget == 0 {
                break;
            }
            let muted = self.store.guild_muted(g);
            match (allow.contains(&g.0), muted) {
                (true, true) => {
                    log::info!("notifications: unmuting server {g} (allowed)");
                    self.guild_act(g, GuildAct::Unmute);
                    budget -= 1;
                }
                (false, false) => {
                    log::info!("notifications: muting server {g} (not allowed)");
                    self.guild_act(g, GuildAct::Mute(0));
                    budget -= 1;
                }
                _ => {}
            }
        }
    }

    /// The servers to pick from: (id, name, icon), in your server list's order.
    pub fn notify_allow_guilds(&self) -> Vec<(Id, String, Option<String>)> {
        let mut ids: Vec<Id> = self.store.guild_order.iter().copied().filter(|g| self.store.guilds.contains_key(g)).collect();
        let mut rest: Vec<Id> = self.store.guilds.keys().copied().filter(|g| !ids.contains(g)).collect();
        rest.sort_by_key(|g| self.store.guilds[g].guild.name.to_lowercase());
        ids.extend(rest);
        ids.into_iter().map(|g| (g, self.store.guilds[&g].guild.name.clone(), self.store.guilds[&g].guild.icon_url(32))).collect()
    }
}

/// The plugin card's server picker. Returns the new picks when they changed.
pub fn picker_ui(ui: &mut egui::Ui, t: &Theme, guilds: &[(Id, String, Option<String>)], allow: &HashSet<u64>) -> Option<HashSet<u64>> {
    let mut out = None;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(crate::i18n::trf("{n} of {total} servers can notify you", &[("n", &guilds.iter().filter(|g| allow.contains(&g.0 .0)).count()), ("total", &guilds.len())])).strong().color(t.header_primary));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Button::new(RichText::new(crate::i18n::tr("Mute all")).color(t.text_normal))).clicked() {
                out = Some(HashSet::new());
            }
            if ui.add(egui::Button::new(RichText::new(crate::i18n::tr("Allow all")).color(t.text_normal))).clicked() {
                out = Some(guilds.iter().map(|g| g.0 .0).collect());
            }
        });
    });
    ui.add_space(4.0);
    egui::ScrollArea::vertical().id_salt("notify_allow_list").max_height(320.0).show(ui, |ui| {
        for (id, name, icon) in guilds {
            let on = allow.contains(&id.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
            let p = ui.painter();
            if resp.hovered() {
                p.rect_filled(rect, 6.0, t.bg_hover);
            }
            // Icon (or the server's initials).
            let ic = egui::Rect::from_center_size(rect.left_center() + vec2(22.0, 0.0), vec2(28.0, 28.0));
            p.rect_filled(ic, 9.0, t.bg_tertiary);
            let initials: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(3).collect();
            p.text(ic.center(), egui::Align2::CENTER_CENTER, initials, egui::FontId::proportional(11.0), t.text_normal);
            if let Some(url) = icon {
                egui::Image::new(url.as_str()).rounding(9.0).paint_at(ui, ic);
            }
            let p = ui.painter();
            p.text(rect.left_center() + vec2(46.0, 0.0), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(14.0), if on { t.header_primary } else { t.text_muted });
            p.text(
                rect.right_center() - vec2(56.0, 0.0),
                egui::Align2::RIGHT_CENTER,
                if on { crate::i18n::tr("Notifies") } else { crate::i18n::tr("Muted") },
                egui::FontId::proportional(12.0),
                if on { t.accent } else { t.text_muted },
            );
            // The checkbox.
            let b = egui::Rect::from_center_size(rect.right_center() - vec2(24.0, 0.0), vec2(20.0, 20.0));
            if on {
                p.rect_filled(b, 5.0, t.accent);
                p.line_segment([b.left_center() + vec2(4.5, 0.5), b.center() + vec2(-1.0, 5.0)], Stroke::new(2.2_f32, Color32::WHITE));
                p.line_segment([b.center() + vec2(-1.0, 5.0), b.right_top() + vec2(-4.5, 5.0)], Stroke::new(2.2_f32, Color32::WHITE));
            } else {
                p.rect_stroke(b, 5.0, Stroke::new(1.5_f32, t.text_muted));
            }
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                let mut next = allow.clone();
                if on {
                    next.remove(&id.0);
                } else {
                    next.insert(id.0);
                }
                out = Some(next);
            }
        }
    });
    out
}
