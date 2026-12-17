//! The app icon picker (Home's "App icon" button): a search of Iconify's
//! free icon sets (api.iconify.design, no account), or a picture of your
//! own. The pick becomes Cruxy's icon (src/app_icon.rs).
//!
//! The search uses a plain HTTP client of its own: nothing of your Discord
//! login goes to Iconify.

use super::wallpaper::{button, chip};
use crate::app_icon;
use crate::style::Theme;
use eframe::egui::{self, pos2, vec2, Color32, Rect, RichText, Stroke};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
struct Item {
    /// "prefix:name".
    name: String,
    svg: Arc<Vec<u8>>,
    mono: bool,
}

#[derive(Default)]
struct Found {
    busy: bool,
    error: Option<String>,
    items: Vec<Item>,
    /// Where the next page starts, and how many there are in all.
    next: u32,
    total: u32,
}

struct Search {
    query: String,
    asked: Option<String>,
    found: Arc<Mutex<Found>>,
    /// Tile pictures drawn so far: (name, tile colour) → texture.
    previews: HashMap<(String, String), egui::TextureHandle>,
}

thread_local! {
    static SEARCH: RefCell<Search> = RefCell::new(Search { query: String::new(), asked: None, found: Default::default(), previews: HashMap::new() });
    static OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

const PAGE: u32 = 64;
const MAX_SVG: usize = 64 * 1024;
const PREVIEW: u32 = 96;

/// Shown before anything is searched.
const STARTERS: &[&str] = &[
    "fluent-emoji-flat:fire", "fluent-emoji-flat:ghost", "fluent-emoji-flat:alien-monster", "fluent-emoji-flat:rocket", "fluent-emoji-flat:crown", "fluent-emoji-flat:cat-face",
    "fluent-emoji-flat:fox", "fluent-emoji-flat:gem-stone", "fluent-emoji-flat:high-voltage", "fluent-emoji-flat:star", "fluent-emoji-flat:skull", "fluent-emoji-flat:video-game",
    "fluent-emoji-flat:purple-heart", "fluent-emoji-flat:smiling-face-with-sunglasses", "fluent-emoji-flat:robot", "fluent-emoji-flat:ringed-planet", "mdi:controller", "mdi:ghost",
    "mdi:lightning-bolt", "mdi:cat", "mdi:rocket-launch", "mdi:crown", "mdi:heart", "mdi:star-four-points", "mdi:fire", "mdi:skull", "mdi:diamond-stone", "mdi:headphones",
    "mdi:sword-cross", "mdi:alien", "mdi:music", "mdi:paw",
];

/// Quick searches under the search box: (label, query).
const IDEAS: &[(&str, &str)] = &[
    ("Games", "game"),
    ("Animals", "animal"),
    ("Space", "planet"),
    ("Fire", "fire"),
    ("Ghosts", "ghost"),
    ("Hearts", "heart"),
    ("Music", "music"),
    ("Faces", "face"),
];

/// The tiles behind one-colour icons: (label, colour); the theme's accent first.
const TILES: &[(&str, [u8; 3])] = &[
    ("Purple", [0x8b, 0x5c, 0xf6]),
    ("Blue", [0x3b, 0x82, 0xf6]),
    ("Teal", [0x14, 0xb8, 0xa6]),
    ("Green", [0x22, 0xc5, 0x5e]),
    ("Orange", [0xf9, 0x73, 0x16]),
    ("Red", [0xef, 0x44, 0x44]),
    ("Pink", [0xec, 0x48, 0x99]),
    ("Black", [0x18, 0x18, 0x1b]),
];

/// Opens the picker.
pub fn open() {
    OPEN.with(|o| o.set(true));
}

/// An icon's name as Iconify writes it: "set:icon", lower-case letters,
/// digits and dashes (it goes into the URL's path).
fn valid_name(name: &str) -> bool {
    let ok = |s: &str| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    matches!(name.split_once(':'), Some((set, icon)) if ok(set) && ok(icon))
}

fn hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

fn parse_hex(s: &str) -> Option<Color32> {
    let s = s.strip_prefix('#')?;
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// The tile colour the prefs keep: "" the theme's accent, "none" no tile,
/// or "#rrggbb".
fn tile_colour(pref: &str, accent: Color32) -> Option<Color32> {
    match pref {
        "" => Some(accent),
        "none" => None,
        s => parse_hex(s).or(Some(accent)),
    }
}

fn fetch(ctx: egui::Context, query: String, start: u32, found: Arc<Mutex<Found>>) {
    if let Ok(mut f) = found.lock() {
        f.busy = true;
        f.error = None;
        if start == 0 {
            f.items.clear();
        }
    }
    let _ = std::thread::Builder::new().name("cruxy-icons".into()).spawn(move || {
        let result = search(&query, start);
        if let Ok(mut f) = found.lock() {
            f.busy = false;
            match result {
                Ok((items, total)) => {
                    f.items.extend(items);
                    f.next = start + PAGE;
                    f.total = total;
                }
                Err(e) => f.error = Some(e),
            }
        }
        ctx.request_repaint();
    });
}

/// One page of icons: (icons with their SVGs, how many match in all). An
/// empty query gives the starter set.
fn search(query: &str, start: u32) -> Result<(Vec<Item>, u32), String> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).user_agent("Cruxy").build().map_err(|e| e.to_string())?;
        let (names, total): (Vec<String>, u32) = if query.trim().is_empty() {
            (STARTERS.iter().map(|s| s.to_string()).collect(), STARTERS.len() as u32)
        } else {
            let start = start.to_string();
            let limit = PAGE.to_string();
            let url = reqwest::Url::parse_with_params("https://api.iconify.design/search", &[("query", query.trim()), ("limit", limit.as_str()), ("start", start.as_str())])
                .map_err(|e| e.to_string())?;
            let bytes = client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(|e| format!("Couldn't reach Iconify ({e})"))?.bytes().await.map_err(|e| e.to_string())?;
            let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            let names = v["icons"].as_array().map(|a| a.iter().filter_map(|n| n.as_str()).map(str::to_string).collect()).unwrap_or_default();
            (names, v["total"].as_u64().unwrap_or(0) as u32)
        };
        // The SVGs, a few at a time, kept in the search's order.
        let mut set = tokio::task::JoinSet::new();
        for (i, name) in names.into_iter().filter(|n| valid_name(n)).enumerate() {
            let client = client.clone();
            set.spawn(async move {
                let (prefix, icon) = name.split_once(':')?;
                let url = format!("https://api.iconify.design/{prefix}/{icon}.svg");
                let svg = client.get(url).send().await.ok()?.error_for_status().ok()?.bytes().await.ok()?;
                // Some draw nothing here (shapes resvg can't do): left out.
                let shows = svg.len() <= MAX_SVG && svg.starts_with(b"<svg") && app_icon::coverage(&svg) > 0.03;
                shows.then(|| (i, Item { mono: app_icon::is_mono(&svg), svg: Arc::new(svg.to_vec()), name }))
            });
        }
        let mut items = Vec::new();
        while let Some(r) = set.join_next().await {
            if let Ok(Some(x)) = r {
                items.push(x);
            }
        }
        items.sort_by_key(|(i, _)| *i);
        Ok((items.into_iter().map(|(_, x)| x).collect(), total))
    })
}

/// What was picked in the dialog.
enum Pick {
    Icon(Item),
    Picture,
    Reset,
    Tile(String),
}

/// One icon in the grid: its picture as it will look, lifting on hover,
/// ringed when it's the current one.
fn tile(ui: &mut egui::Ui, t: &Theme, tex: Option<&egui::TextureHandle>, size: f32, current: bool, name: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(size, size), egui::Sense::click());
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(name);
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.15);
    let p = ui.painter();
    p.rect(rect, 12.0, t.bg_hover.gamma_multiply(0.35 + 0.5 * hover), Stroke::new(1.0_f32, if current { t.accent } else { t.border_subtle.gamma_multiply(0.6 + 0.4 * hover) }));
    let inner = rect.shrink(12.0 - 3.0 * hover);
    match tex {
        Some(tex) => {
            p.image(tex.id(), inner, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            p.rect_filled(inner, 10.0, t.bg_hover.gamma_multiply(0.6));
        }
    }
    if current {
        p.rect_stroke(rect.expand(2.0), 14.0, Stroke::new(3.0_f32, t.accent));
    }
    r
}

/// A round colour swatch for the tile colour.
fn swatch(ui: &mut egui::Ui, t: &Theme, c: Option<Color32>, on: bool, tip: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(26.0, 26.0), egui::Sense::click());
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip);
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.12);
    let p = ui.painter();
    let c0 = rect.center();
    match c {
        Some(c) => {
            p.circle_filled(c0, 10.0 + hover, c);
        }
        // "None": an empty circle with a slash.
        None => {
            p.circle_stroke(c0, 9.5 + hover, Stroke::new(1.5_f32, t.text_muted));
            p.line_segment([c0 + vec2(-6.5, 6.5), c0 + vec2(6.5, -6.5)], Stroke::new(1.5_f32, t.text_muted));
        }
    }
    if on {
        p.circle_stroke(c0, 13.0, Stroke::new(2.0_f32, t.header_primary));
    }
    r
}

/// A small app-icon glyph: a rounded square with a sparkle.
pub fn glyph(p: &egui::Painter, r: Rect, c: Color32) {
    let s = r.width().min(r.height());
    let b = Rect::from_center_size(r.center(), vec2(s, s) * 0.9);
    p.rect_stroke(b, s * 0.24, Stroke::new(s * 0.1, c));
    let m = b.center();
    let k = s * 0.24;
    p.add(egui::Shape::convex_polygon(vec![m + vec2(0.0, -k), m + vec2(k * 0.28, -k * 0.28), m + vec2(k, 0.0), m + vec2(k * 0.28, k * 0.28), m + vec2(0.0, k), m + vec2(-k * 0.28, k * 0.28), m + vec2(-k, 0.0), m + vec2(-k * 0.28, -k * 0.28)], c, Stroke::NONE));
}

impl crate::app::Cruxy {
    /// The app icon picker: the search and its grid, your own picture or
    /// Cruxy's logo again, and the tile colour for one-colour icons.
    pub fn icon_dialog_ui(&mut self, ctx: &egui::Context) {
        if !OPEN.with(|o| o.get()) {
            return;
        }
        let t = self.theme.clone();
        let current = self.prefs.app_icon.clone();
        let tile_c = tile_colour(&self.prefs.app_icon_bg, t.accent);
        let tile_pref = self.prefs.app_icon_bg.clone();
        let tile_key = tile_c.map(hex).unwrap_or_default();
        let screen = ctx.screen_rect();
        let width = (screen.width() - 80.0).clamp(360.0, 820.0);
        // What's left for the grid under the header, search and footer.
        let tall = (screen.height() - 330.0).max(160.0);
        let mut pick: Option<Pick> = None;
        let mut done = false;
        let dim = super::guild_pages::modal_frame(ctx, &t, "icon_dialog", width, |ui| {
            egui::Frame::none().inner_margin(egui::Margin { left: 22.0, right: 22.0, top: 22.0, bottom: 10.0 }).show(ui, |ui| {
                SEARCH.with(|s| {
                    let mut s = s.borrow_mut();
                    let s = &mut *s;
                    // Header, with the icon now on the right.
                    ui.horizontal(|ui| {
                        let (g, _) = ui.allocate_exact_size(vec2(34.0, 34.0), egui::Sense::hover());
                        ui.painter().rect_filled(g, 10.0, t.accent.gamma_multiply(0.22));
                        glyph(ui.painter(), g.shrink(8.0), t.accent);
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(crate::i18n::tr("App icon")).font(crate::style::medium(20.0)).color(t.header_primary));
                            ui.label(RichText::new(crate::i18n::tr("Icons from Iconify, or a picture of your own · for the taskbar, Start menu and desktop")).size(12.5).color(t.text_muted));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !current.is_empty() && button(ui, &t, crate::i18n::tr("Use Cruxy's"), false).clicked() {
                                pick = Some(Pick::Reset);
                            }
                        });
                    });
                    ui.add_space(12.0);
                    let ctx = ui.ctx().clone();
                    let mut go = false;
                    ui.horizontal(|ui| {
                        let side = 110.0 + 150.0;
                        let field = (ui.available_width() - side).max(120.0);
                        let edit = egui::Frame::none().fill(t.input_bg).rounding(8.0).inner_margin(egui::Margin::symmetric(12.0, 9.0)).stroke(Stroke::new(1.0_f32, t.border_subtle)).show(ui, |ui| {
                            ui.add(egui::TextEdit::singleline(&mut s.query).frame(false).hint_text(crate::i18n::tr("Search icons…")).desired_width(field - 24.0).font(egui::FontId::proportional(15.0)))
                        });
                        go |= edit.inner.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        ui.add_space(6.0);
                        go |= button(ui, &t, crate::i18n::tr("Search"), true).clicked();
                        ui.add_space(2.0);
                        if button(ui, &t, crate::i18n::tr("From a file…"), false).clicked() {
                            pick = Some(Pick::Picture);
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        for (label, q) in IDEAS {
                            let on = s.asked.as_deref() == Some(*q);
                            if chip(ui, &t, crate::i18n::tr(label), on).clicked() {
                                s.query = q.to_string();
                                go = true;
                            }
                        }
                    });
                    if go || s.asked.is_none() {
                        s.asked = Some(s.query.trim().to_string());
                        fetch(ctx.clone(), s.query.clone(), 0, s.found.clone());
                    }
                    ui.add_space(12.0);
                    egui::ScrollArea::vertical().id_salt("icon_dialog_scroll").max_height(tall).auto_shrink([false, true]).show(ui, |ui| {
                        let Ok(found) = s.found.lock() else { return };
                        if let Some(e) = &found.error {
                            ui.colored_label(t.danger, e);
                        }
                        let gap = 10.0;
                        let width = ui.available_width();
                        let cols = ((width + gap) / (84.0 + gap)).floor().max(1.0);
                        let size = ((width - gap * (cols - 1.0)) / cols).floor();
                        // Draw a few new tile pictures a frame, so typing stays smooth.
                        let mut drawn = 0;
                        let mut waiting = false;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(gap, gap);
                            for item in &found.items {
                                let bg = if item.mono { tile_c } else { None };
                                let key = (item.name.clone(), if item.mono { tile_key.clone() } else { String::new() });
                                if !s.previews.contains_key(&key) {
                                    if drawn < 12 {
                                        drawn += 1;
                                        if let Some(rgba) = app_icon::compose(item.svg.as_slice(), bg, PREVIEW) {
                                            let img = egui::ColorImage::from_rgba_unmultiplied([PREVIEW as usize; 2], &rgba);
                                            let tex = ctx.load_texture(format!("app-icon-{}-{}", key.0, key.1), img, egui::TextureOptions::LINEAR);
                                            s.previews.insert(key.clone(), tex);
                                        }
                                    } else {
                                        waiting = true;
                                    }
                                }
                                if tile(ui, &t, s.previews.get(&key), size, item.name == current, &item.name).clicked() {
                                    pick = Some(Pick::Icon(item.clone()));
                                }
                            }
                            let skeletons = if found.busy && found.items.is_empty() { cols as usize * 2 } else { 0 };
                            let pulse = 0.5 + 0.5 * ((ctx.input(|i| i.time) * 3.0).sin() as f32);
                            for _ in 0..skeletons {
                                let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
                                ui.painter().rect_filled(rect, 12.0, t.bg_hover.gamma_multiply(0.3 + 0.4 * pulse));
                            }
                            if skeletons > 0 {
                                ctx.request_repaint_after(Duration::from_millis(33));
                            }
                        });
                        if waiting {
                            ctx.request_repaint();
                        }
                        ui.add_space(12.0);
                        ui.vertical_centered(|ui| {
                            if found.busy && !found.items.is_empty() {
                                ui.spinner();
                            } else if !found.busy && found.items.is_empty() && found.error.is_none() {
                                ui.label(RichText::new(crate::i18n::tr("No icons found. Try another word.")).color(t.text_muted));
                            } else if !found.busy && found.next < found.total && s.asked.as_deref().is_some_and(|q| !q.is_empty()) {
                                let next = found.next;
                                if button(ui, &t, crate::i18n::tr("Show more"), false).clicked() {
                                    let query = s.asked.clone().unwrap_or_default();
                                    drop(found);
                                    fetch(ctx.clone(), query, next, s.found.clone());
                                }
                            }
                        });
                    });
                });
            });
            // Footer: the tile colour for one-colour icons, and Done.
            let footer = egui::Frame::none().fill(t.bg_secondary).rounding(egui::Rounding { nw: 0.0, ne: 0.0, sw: 12.0, se: 12.0 }).inner_margin(egui::Margin::symmetric(22.0, 14.0));
            footer.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(RichText::new(crate::i18n::tr("Tile")).font(crate::style::medium(14.0)).color(t.header_secondary)).on_hover_text(crate::i18n::tr("The colour behind one-colour icons"));
                    ui.add_space(6.0);
                    // (label, colour, what the prefs keep)
                    let mut colours: Vec<(&str, Option<Color32>, String)> = vec![("Theme colour", Some(t.accent), String::new())];
                    colours.extend(TILES.iter().map(|(l, [r, g, b])| {
                        let c = Color32::from_rgb(*r, *g, *b);
                        (*l, Some(c), hex(c))
                    }));
                    colours.push(("None", None, "none".into()));
                    for (label, c, key) in colours {
                        if swatch(ui, &t, c, key == tile_pref, crate::i18n::tr(label)).clicked() {
                            pick = Some(Pick::Tile(key));
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        done |= button(ui, &t, crate::i18n::tr("Done"), true).clicked();
                    });
                });
            });
        });
        done |= dim || ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if let Some(p) = pick {
            self.use_app_icon(ctx, p, tile_c, t.accent);
        }
        OPEN.with(|o| o.set(!done));
    }

    fn use_app_icon(&mut self, ctx: &egui::Context, pick: Pick, tile_c: Option<Color32>, accent: Color32) {
        let Some(dir) = self.config_dir.clone() else { return };
        let result: Result<Option<(String, Vec<u8>, Option<Vec<u8>>)>, String> = match pick {
            Pick::Icon(item) => {
                let bg = if item.mono { tile_c } else { None };
                app_icon::compose(item.svg.as_slice(), bg, app_icon::SIZE).map(|rgba| Some((item.name.clone(), rgba, Some(item.svg.to_vec())))).ok_or_else(|| "Couldn't draw that icon".to_string())
            }
            Pick::Picture => {
                let Some(path) = rfd::FileDialog::new().set_title(crate::i18n::tr("Choose an app icon")).add_filter(crate::i18n::tr("Images"), &["png", "jpg", "jpeg", "webp", "gif"]).pick_file() else { return };
                std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| app_icon::from_picture(&b)).map(|rgba| Some(("picture".to_string(), rgba, None)))
            }
            Pick::Reset => Ok(None),
            Pick::Tile(c) => {
                self.prefs.app_icon_bg = c;
                self.save_prefs();
                // The current one-colour icon on the new tile.
                let svg = (self.prefs.app_icon.contains(':')).then(|| app_icon::saved_svg(&dir)).flatten();
                match svg {
                    Some(svg) if app_icon::is_mono(&svg) => {
                        let bg = tile_colour(&self.prefs.app_icon_bg, accent);
                        app_icon::compose(&svg, bg, app_icon::SIZE).map(|rgba| Some((self.prefs.app_icon.clone(), rgba, Some(svg)))).ok_or_else(|| "Couldn't draw that icon".to_string())
                    }
                    _ => return,
                }
            }
        };
        match result {
            Ok(Some((name, rgba, svg))) => match app_icon::save(&dir, &rgba, svg.as_deref()) {
                Ok(ico) => {
                    self.prefs.app_icon = name;
                    self.save_prefs();
                    app_icon::apply(ctx, self.hwnd, Some(&rgba), Some(ico), !self.demo);
                    log::info!("app icon: now {}", self.prefs.app_icon);
                }
                Err(e) => self.toast(format!("Couldn't keep the icon: {e}"), true),
            },
            Ok(None) => {
                self.prefs.app_icon.clear();
                self.save_prefs();
                app_icon::apply(ctx, self.hwnd, None, None, !self.demo);
                log::info!("app icon: Cruxy's logo again");
            }
            Err(e) => self.toast(format!("Couldn't use that picture: {e}"), true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_icon_names_go_into_urls() {
        assert!(valid_name("mdi:cat") && valid_name("fluent-emoji-flat:cat-face") && valid_name("ic:baseline-4k"));
        for bad in ["mdi", "mdi:", ":cat", "mdi:../x", "mdi:cat?x=1", "MDI:cat", "mdi:cat/../../a", "a:b:c"] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert!(STARTERS.iter().all(|n| valid_name(n)));
    }

    #[test]
    fn tile_colours_round_trip() {
        let c = Color32::from_rgb(0x8b, 0x5c, 0xf6);
        assert_eq!(parse_hex(&hex(c)), Some(c));
        assert_eq!(parse_hex("none"), None);
        let accent = Color32::from_rgb(1, 2, 3);
        assert_eq!(tile_colour("", accent), Some(accent));
        assert_eq!(tile_colour("none", accent), None);
        assert_eq!(tile_colour("#8b5cf6", accent), Some(c));
    }
}
