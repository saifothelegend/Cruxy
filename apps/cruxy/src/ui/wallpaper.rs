//! The Transparency plugin's background: see-through (your desktop), a
//! wallpaper picture, or solid; and the wallpaper search (wallhaven.cc's
//! public API, safe-for-work pictures only).
//!
//! The search uses a plain HTTP client of its own: nothing of your Discord
//! login goes to wallhaven.cc.

use crate::style::Theme;
use eframe::egui::{
    self,
    load::{SizeHint, TexturePoll},
    pos2, vec2, Color32, LayerId, Rect, RichText, Stroke,
};
use plugins::plugins::fx_plugins::TRANSPARENCY_ID;
use plugins::PluginHost;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::fx::TRANSPARENT_WINDOW;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Solid = 0,
    SeeThrough = 1,
    Wallpaper = 2,
}

static MODE: AtomicU8 = AtomicU8::new(0);

/// The background this frame.
pub fn mode() -> Mode {
    match MODE.load(Relaxed) {
        1 => Mode::SeeThrough,
        2 => Mode::Wallpaper,
        _ => Mode::Solid,
    }
}

/// The background the plugin asks for (see-through only works in a window
/// that was made see-through at start).
pub fn mode_of(plugins: &PluginHost) -> Mode {
    let Some(e) = plugins.enabled(TRANSPARENCY_ID) else { return Mode::Solid };
    match e.settings.text("mode").as_str() {
        "wallpaper" => Mode::Wallpaper,
        "solid" => Mode::Solid,
        _ if TRANSPARENT_WINDOW.load(Relaxed) => Mode::SeeThrough,
        _ => Mode::Solid,
    }
}

#[derive(Default)]
struct Bg {
    wallpaper: String,
    /// The Windows backdrop last applied.
    applied: Option<String>,
}

thread_local! {
    static BG: RefCell<Bg> = RefCell::new(Bg::default());
}

/// Once a frame: read the plugin, and switch Windows' backdrop when it changed.
pub fn sync(plugins: &PluginHost, hwnd: isize) {
    let mode = mode_of(plugins);
    MODE.store(mode as u8, Relaxed);
    let e = plugins.enabled(TRANSPARENCY_ID);
    let wallpaper = e.map(|e| e.settings.text("wallpaper").trim().to_string()).unwrap_or_default();
    // Blur only behind a see-through background.
    let backdrop = match (mode, e) {
        (Mode::SeeThrough, Some(e)) => e.settings.text("backdrop"),
        _ => "none".to_string(),
    };
    BG.with(|b| {
        let mut b = b.borrow_mut();
        if b.wallpaper != wallpaper {
            b.wallpaper = wallpaper;
        }
        if TRANSPARENT_WINDOW.load(Relaxed) && hwnd != 0 && b.applied.as_deref() != Some(backdrop.as_str()) {
            #[cfg(windows)]
            super::fx::set_backdrop(hwnd, &backdrop);
            log::info!("transparency: background {mode:?}, backdrop {backdrop}");
            b.applied = Some(backdrop);
        }
    });
}

/// Paint the wallpaper behind everything (before the panels are drawn).
pub fn paint(ctx: &egui::Context) {
    if mode() != Mode::Wallpaper {
        return;
    }
    let Some(url) = BG.with(|b| Some(b.borrow().wallpaper.clone()).filter(|u| u.starts_with("https://"))) else { return };
    let screen = ctx.screen_rect();
    let painter = ctx.layer_painter(LayerId::background());
    painter.rect_filled(screen, 0.0, Color32::BLACK);
    match ctx.try_load_texture(&url, egui::TextureOptions::LINEAR, SizeHint::default()) {
        Ok(TexturePoll::Ready { texture }) => {
            painter.image(texture.id, screen, cover_uv(texture.size, screen.size()), Color32::WHITE);
        }
        Ok(TexturePoll::Pending { .. }) => ctx.request_repaint_after(Duration::from_millis(200)),
        Err(_) => {}
    }
}

/// The part of a picture of `size` that fills `area` without stretching
/// (CSS `background-size: cover`, centred).
fn cover_uv(size: egui::Vec2, area: egui::Vec2) -> Rect {
    if size.x <= 0.0 || size.y <= 0.0 || area.x <= 0.0 || area.y <= 0.0 {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    let (pic, win) = (size.x / size.y, area.x / area.y);
    if pic > win {
        let w = win / pic;
        Rect::from_min_max(pos2((1.0 - w) / 2.0, 0.0), pos2((1.0 + w) / 2.0, 1.0))
    } else {
        let h = pic / win;
        Rect::from_min_max(pos2(0.0, (1.0 - h) / 2.0), pos2(1.0, (1.0 + h) / 2.0))
    }
}

// ---- The wallpaper search ---------------------------------------------------

#[derive(Clone)]
struct Item {
    thumb: String,
    full: String,
    resolution: String,
}

#[derive(Default)]
struct Found {
    busy: bool,
    error: Option<String>,
    items: Vec<Item>,
    page: u32,
    last_page: u32,
}

struct Search {
    query: String,
    asked: Option<String>,
    found: Arc<Mutex<Found>>,
}

thread_local! {
    static SEARCH: RefCell<Search> = RefCell::new(Search { query: String::new(), asked: None, found: Default::default() });
}

const MAX_FILE: u64 = 20 * 1024 * 1024;

/// Quick searches under the search box: (label, query).
const IDEAS: &[(&str, &str)] = &[
    ("Purple", "purple"),
    ("Dark", "dark minimalism"),
    ("Space", "space"),
    ("Nature", "nature landscape"),
    ("City", "city night"),
    ("Neon", "neon"),
    ("Anime", "anime scenery"),
    ("Abstract", "abstract"),
];

/// Tags never asked for, on top of wallhaven's own safe-for-work rating.
const EXCLUDED_TAGS: &[&str] = &[
    "ecchi", "nude", "topless", "lingerie", "underwear", "panties", "bra", "bikini", "swimsuit", "cleavage", "ass", "thighs",
    "stockings", "pantyhose", "feet", "sideboob", "underboob", "fanservice", "nsfw",
];

/// What's sent to wallhaven: the words typed, minus the excluded tags.
fn safe_query(query: &str) -> String {
    let mut q = query.trim().to_string();
    for tag in EXCLUDED_TAGS {
        q.push_str(" -");
        q.push_str(tag);
    }
    q.trim().to_string()
}

/// A result safe to show: rated safe-for-work by wallhaven, not a photo of
/// people, not too big, with https links.
fn safe_item(x: &serde_json::Value) -> Option<Item> {
    if x["purity"].as_str()? != "sfw" || x["category"].as_str() == Some("people") || x["file_size"].as_u64().unwrap_or(u64::MAX) > MAX_FILE {
        return None;
    }
    let tags_bad = x["tags"].as_array().is_some_and(|tags| tags.iter().filter_map(|t| t["name"].as_str()).any(|n| EXCLUDED_TAGS.contains(&n.to_ascii_lowercase().as_str())));
    if tags_bad {
        return None;
    }
    let full = x["path"].as_str()?.to_string();
    let thumb = x["thumbs"]["large"].as_str().or(x["thumbs"]["small"].as_str())?.to_string();
    (full.starts_with("https://") && thumb.starts_with("https://")).then(|| Item { thumb, full, resolution: x["resolution"].as_str().unwrap_or("").to_string() })
}

fn fetch(ctx: egui::Context, query: String, page: u32, found: Arc<Mutex<Found>>) {
    if let Ok(mut f) = found.lock() {
        f.busy = true;
        f.error = None;
        if page == 1 {
            f.items.clear();
        }
    }
    let _ = std::thread::Builder::new().name("cruxy-wallpapers".into()).spawn(move || {
        let result = search(&query, page);
        if let Ok(mut f) = found.lock() {
            f.busy = false;
            match result {
                Ok((items, last_page)) => {
                    f.items.extend(items);
                    f.page = page;
                    f.last_page = last_page;
                }
                Err(e) => f.error = Some(e),
            }
        }
        ctx.request_repaint();
    });
}

/// One page of wallhaven.cc results: (pictures, last page). Safe-for-work
/// only (`purity=100`), general and anime (no photos of people).
fn search(query: &str, page: u32) -> Result<(Vec<Item>, u32), String> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).user_agent("Cruxy").build().map_err(|e| e.to_string())?;
        let page = page.to_string();
        let sorting = if query.trim().is_empty() { "toplist" } else { "relevance" };
        let q = safe_query(query);
        let url = reqwest::Url::parse_with_params(
            "https://wallhaven.cc/api/v1/search",
            &[("q", q.as_str()), ("purity", "100"), ("categories", "110"), ("atleast", "1920x1080"), ("sorting", sorting), ("page", page.as_str())],
        )
        .map_err(|e| e.to_string())?;
        let bytes = client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(|e| format!("Couldn't reach wallhaven.cc ({e})"))?.bytes().await.map_err(|e| e.to_string())?;
        let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let items = v["data"].as_array().map(|a| a.iter().filter_map(safe_item).collect()).unwrap_or_default();
        Ok((items, v["meta"]["last_page"].as_u64().unwrap_or(1) as u32))
    })
}

/// A rounded button in the theme's accent (filled) or quiet (outlined).
pub(super) fn button(ui: &mut egui::Ui, t: &Theme, label: &str, filled: bool) -> egui::Response {
    let font = crate::style::medium(14.0);
    let w = ui.painter().layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE).size().x;
    let (rect, r) = ui.allocate_exact_size(vec2(w + 32.0, 36.0), egui::Sense::click());
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.12);
    let (fill, stroke, text) = if filled {
        (t.accent.lerp_to_gamma(Color32::WHITE, 0.12 * hover), Stroke::NONE, Color32::WHITE)
    } else {
        (t.bg_hover.gamma_multiply(0.6 + 0.6 * hover), Stroke::new(1.0_f32, t.border_subtle), t.header_primary)
    };
    ui.painter().rect(rect, 8.0, fill, stroke);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, font, text);
    r
}

/// A quick-search chip.
pub(super) fn chip(ui: &mut egui::Ui, t: &Theme, label: &str, on: bool) -> egui::Response {
    let font = egui::FontId::proportional(13.0);
    let w = ui.painter().layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE).size().x;
    let (rect, r) = ui.allocate_exact_size(vec2(w + 24.0, 28.0), egui::Sense::click());
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered() || on, 0.12);
    let fill = if on { t.accent.gamma_multiply(0.35) } else { t.bg_hover.gamma_multiply(0.5 + hover) };
    let stroke = Stroke::new(1.0_f32, if on { t.accent } else { t.border_subtle });
    ui.painter().rect(rect, 14.0, fill, stroke);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, label, font, if on { Color32::WHITE } else { t.header_secondary });
    r
}

/// One picture in the grid: rounded, lifts and shows its size on hover,
/// ringed in the accent when it's the current wallpaper.
fn tile(ui: &mut egui::Ui, t: &Theme, item: &Item, size: egui::Vec2, current: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click());
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.15);
    let shown = rect.expand(3.0 * hover);
    let p = ui.painter();
    // A placeholder while the picture loads.
    p.rect_filled(shown, 10.0, t.bg_hover);
    egui::Image::new(item.thumb.as_str()).rounding(10.0).show_loading_spinner(true).paint_at(ui, shown);
    let p = ui.painter();
    if hover > 0.0 {
        // A dark band along the bottom with the picture's size.
        let band = Rect::from_min_max(pos2(shown.left(), shown.bottom() - 30.0), shown.max);
        p.rect_filled(band, egui::Rounding { sw: 10.0, se: 10.0, ..Default::default() }, Color32::from_black_alpha((170.0 * hover) as u8));
        p.text(band.left_center() + vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, &item.resolution, egui::FontId::proportional(12.0), Color32::WHITE.gamma_multiply(hover));
        p.text(band.right_center() - vec2(10.0, 0.0), egui::Align2::RIGHT_CENTER, crate::i18n::tr("Use"), crate::style::medium(12.0), Color32::WHITE.gamma_multiply(hover));
    }
    if current {
        p.rect_stroke(shown.expand(2.0), 12.0, Stroke::new(3.0_f32, t.accent));
        let badge = Rect::from_min_size(shown.left_top() + vec2(8.0, 8.0), vec2(64.0, 20.0));
        p.rect_filled(badge, 10.0, t.accent);
        p.text(badge.center(), egui::Align2::CENTER_CENTER, crate::i18n::tr("✓ Current"), crate::style::medium(11.0), Color32::WHITE);
    } else if hover > 0.0 {
        p.rect_stroke(shown, 10.0, Stroke::new(1.5_f32, t.accent.gamma_multiply(hover)));
    }
    r
}

/// The wallpaper search, under the Transparency plugin's settings. Gives the
/// picture picked (or "" to remove the wallpaper).
pub fn search_ui(ui: &mut egui::Ui, t: &Theme, current: &str) -> Option<String> {
    let mut picked = None;
    SEARCH.with(|s| {
        let mut s = s.borrow_mut();
        let s = &mut *s;
        let ctx = ui.ctx().clone();
        ui.add_space(10.0);
        egui::Frame::none().show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Header, with the current wallpaper on the right.
            ui.horizontal(|ui| {
                let (g, _) = ui.allocate_exact_size(vec2(34.0, 34.0), egui::Sense::hover());
                ui.painter().rect_filled(g, 10.0, t.accent.gamma_multiply(0.22));
                glyph(ui.painter(), g.shrink(8.0), t.accent);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(crate::i18n::tr("Wallpaper")).font(crate::style::medium(20.0)).color(t.header_primary));
                    ui.label(RichText::new(crate::i18n::tr("From wallhaven.cc · safe-for-work only · click one to use it")).size(12.5).color(t.text_muted));
                });
                if current.starts_with("https://") {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if button(ui, t, crate::i18n::tr("Remove"), false).clicked() {
                            picked = Some(String::new());
                        }
                        ui.add_space(6.0);
                        ui.add(egui::Image::new(current).rounding(8.0).fit_to_exact_size(vec2(96.0, 54.0)));
                    });
                }
            });
            ui.add_space(12.0);
            // The search box and button.
            let mut go = false;
            ui.horizontal(|ui| {
                let field = ui.available_width() - 110.0;
                let edit = egui::Frame::none().fill(t.input_bg).rounding(8.0).inner_margin(egui::Margin::symmetric(12.0, 9.0)).stroke(Stroke::new(1.0_f32, t.border_subtle)).show(ui, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut s.query).frame(false).hint_text(crate::i18n::tr("Search wallpapers…")).desired_width(field - 24.0).font(egui::FontId::proportional(15.0)))
                });
                go |= edit.inner.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.add_space(6.0);
                go |= button(ui, t, crate::i18n::tr("Search"), true).clicked();
            });
            ui.add_space(8.0);
            // Quick searches.
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for (label, q) in IDEAS {
                    let on = s.asked.as_deref() == Some(*q);
                    if chip(ui, t, crate::i18n::tr(label), on).clicked() {
                        s.query = q.to_string();
                        go = true;
                    }
                }
            });
            // Opening the settings shows the top pictures straight away.
            if go || s.asked.is_none() {
                s.asked = Some(s.query.trim().to_string());
                fetch(ctx.clone(), s.query.clone(), 1, s.found.clone());
            }
            ui.add_space(14.0);
            let Ok(found) = s.found.lock() else { return };
            if let Some(e) = &found.error {
                ui.colored_label(t.danger, e);
            }
            // The grid: as many 16:9 tiles across as fit, at least 170 px wide.
            let gap = 10.0;
            let width = ui.available_width();
            let cols = ((width + gap) / (170.0 + gap)).floor().max(1.0);
            let w = ((width - gap * (cols - 1.0)) / cols).floor();
            let size = vec2(w, (w * 9.0 / 16.0).round());
            let skeletons = if found.busy && found.items.is_empty() { cols as usize * 2 } else { 0 };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(gap, gap);
                for item in &found.items {
                    if tile(ui, t, item, size, item.full == current).clicked() {
                        picked = Some(item.full.clone());
                    }
                }
                // Placeholders that pulse while the first page loads.
                let pulse = 0.5 + 0.5 * ((ctx.input(|i| i.time) * 3.0).sin() as f32);
                for _ in 0..skeletons {
                    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                    ui.painter().rect_filled(rect, 10.0, t.bg_hover.gamma_multiply(0.5 + 0.5 * pulse));
                }
                if skeletons > 0 {
                    ctx.request_repaint();
                }
            });
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                if found.busy && !found.items.is_empty() {
                    ui.spinner();
                } else if !found.busy && found.items.is_empty() && found.error.is_none() {
                    ui.label(RichText::new(crate::i18n::tr("No wallpapers found. Try another word.")).color(t.text_muted));
                } else if !found.busy && found.page < found.last_page {
                    let next = found.page + 1;
                    if button(ui, t, crate::i18n::tr("Show more"), false).clicked() {
                        let query = s.asked.clone().unwrap_or_default();
                        drop(found);
                        fetch(ctx.clone(), query, next, s.found.clone());
                    }
                }
            });
        });
    });
    picked
}

/// A picture glyph: a frame with a sun and two hills.
pub fn glyph(p: &egui::Painter, r: Rect, c: Color32) {
    let s = r.width().min(r.height());
    let b = Rect::from_center_size(r.center(), vec2(s, s * 0.82));
    p.rect_stroke(b, s * 0.16, Stroke::new(s * 0.1, c));
    p.circle_filled(pos2(b.left() + b.width() * 0.7, b.top() + b.height() * 0.32), s * 0.09, c);
    let base = b.bottom() - s * 0.14;
    let x = |f: f32| b.left() + b.width() * f;
    let y = |f: f32| b.top() + b.height() * f;
    p.add(egui::Shape::convex_polygon(vec![pos2(x(0.14), base), pos2(x(0.4), y(0.42)), pos2(x(0.66), base)], c, Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![pos2(x(0.5), base), pos2(x(0.68), y(0.6)), pos2(x(0.86), base)], c, Stroke::NONE));
}

thread_local! {
    static OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Opens the wallpaper picker (Home's "Wallpaper" button).
pub fn open() {
    OPEN.with(|o| o.set(true));
}

impl crate::app::Cruxy {
    /// The wallpaper picker: the search and its grid, and below them what's
    /// behind the chat (the wallpaper, your desktop, or nothing). A pick
    /// switches the Transparency plugin on and to the wallpaper at once.
    pub fn wallpaper_dialog_ui(&mut self, ctx: &egui::Context) {
        if !OPEN.with(|o| o.get()) {
            return;
        }
        let t = self.theme.clone();
        let entry = self.plugins.entries().iter().position(|e| e.meta.id == TRANSPARENCY_ID);
        let on = self.plugins.enabled(TRANSPARENCY_ID).is_some();
        let current = self.plugins.enabled(TRANSPARENCY_ID).map(|e| e.settings.text("wallpaper")).unwrap_or_default();
        let mode = mode_of(&self.plugins);
        let screen = ctx.screen_rect();
        let width = (screen.width() - 80.0).clamp(360.0, 860.0);
        let tall = (screen.height() - 220.0).max(220.0);
        let mut picked: Option<String> = None;
        let mut set_mode: Option<&str> = None;
        let mut done = false;
        let dim = super::guild_pages::modal_frame(ctx, &t, "wallpaper_dialog", width, |ui| {
            egui::Frame::none().inner_margin(egui::Margin { left: 22.0, right: 22.0, top: 12.0, bottom: 10.0 }).show(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("wallpaper_dialog_scroll").max_height(tall).auto_shrink([false, true]).show(ui, |ui| {
                    picked = search_ui(ui, &t, &current);
                });
            });
            // Footer: what's behind the chat, and Done.
            let footer = egui::Frame::none().fill(t.bg_secondary).rounding(egui::Rounding { nw: 0.0, ne: 0.0, sw: 12.0, se: 12.0 }).inner_margin(egui::Margin::symmetric(22.0, 14.0));
            footer.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(RichText::new(crate::i18n::tr("Background")).font(crate::style::medium(14.0)).color(t.header_secondary));
                    ui.add_space(6.0);
                    let mut modes = vec![("Wallpaper", "wallpaper", Mode::Wallpaper)];
                    if TRANSPARENT_WINDOW.load(Relaxed) {
                        modes.push(("See-through", "see-through", Mode::SeeThrough));
                    }
                    modes.push(("Off", "solid", Mode::Solid));
                    for (label, key, m) in modes {
                        let lit = if m == Mode::Solid { !on || mode == Mode::Solid } else { on && mode == m };
                        if chip(ui, &t, crate::i18n::tr(label), lit).clicked() {
                            set_mode = Some(key);
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        done |= button(ui, &t, crate::i18n::tr("Done"), true).clicked();
                    });
                });
            });
        });
        done |= dim || ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let Some(i) = entry else {
            OPEN.with(|o| o.set(!done));
            return;
        };
        let mut changed = false;
        if let Some(url) = picked {
            if !url.is_empty() {
                if !on {
                    self.plugins.set_enabled(i, true);
                }
                self.plugins.set_setting(i, "mode", plugins::SettingValue::Text("wallpaper".into()));
            }
            self.plugins.set_setting(i, "wallpaper", plugins::SettingValue::Text(url));
            changed = true;
        }
        if let Some(key) = set_mode {
            if key == "solid" {
                if on {
                    self.plugins.set_setting(i, "mode", plugins::SettingValue::Text(key.into()));
                }
            } else {
                if !on {
                    self.plugins.set_enabled(i, true);
                }
                self.plugins.set_setting(i, "mode", plugins::SettingValue::Text(key.into()));
            }
            changed = true;
        }
        if changed {
            self.apply_theme();
        }
        OPEN.with(|o| o.set(!done));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_picture_is_cropped_at_the_sides() {
        let uv = cover_uv(vec2(3840.0, 1080.0), vec2(1920.0, 1080.0));
        assert!((uv.width() - 0.5).abs() < 1e-4 && (uv.height() - 1.0).abs() < 1e-4);
        assert!((uv.center().x - 0.5).abs() < 1e-4);
    }

    #[test]
    fn a_tall_picture_is_cropped_top_and_bottom() {
        let uv = cover_uv(vec2(1000.0, 1000.0), vec2(2000.0, 1000.0));
        assert!((uv.height() - 0.5).abs() < 1e-4 && (uv.width() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn only_safe_pictures_get_through() {
        let ok = serde_json::json!({"purity": "sfw", "category": "general", "file_size": 1000, "path": "https://w.wallhaven.cc/a.jpg", "thumbs": {"large": "https://th.wallhaven.cc/a.jpg"}, "resolution": "1920x1080"});
        assert!(safe_item(&ok).is_some());
        let mut sketchy = ok.clone();
        sketchy["purity"] = "sketchy".into();
        assert!(safe_item(&sketchy).is_none());
        let mut people = ok.clone();
        people["category"] = "people".into();
        assert!(safe_item(&people).is_none());
        let mut tagged = ok.clone();
        tagged["tags"] = serde_json::json!([{"name": "Bikini"}]);
        assert!(safe_item(&tagged).is_none());
        let mut no_rating = ok.clone();
        no_rating.as_object_mut().unwrap().remove("purity");
        assert!(safe_item(&no_rating).is_none(), "no rating, not shown");
    }

    #[test]
    fn the_query_leaves_out_unsafe_tags() {
        let q = safe_query("  anime ");
        assert!(q.starts_with("anime -"));
        assert!(q.contains("-ecchi") && q.contains("-nude"));
    }
}
