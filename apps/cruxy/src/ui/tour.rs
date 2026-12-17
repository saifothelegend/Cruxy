//! The first-run tour: a few cards, each pointing at a part of the window
//! (a spotlight, the rest dimmed), with Back, Next and Skip. It runs once
//! after the first sign-in; Settings → About takes it again.

use crate::app::Cruxy;
use crate::style::Theme;
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Frame, Margin, Order, Rect, RichText, Rounding, Sense, Stroke};
use std::cell::Cell;
use std::time::Duration;

struct Step {
    /// The part it points at (see [`mark`]); none: a card in the middle.
    anchor: Option<&'static str>,
    title: &'static str,
    body: &'static str,
    /// Go Home first (the part is on the Friends page).
    home: bool,
}

const STEPS: &[Step] = &[
    Step {
        anchor: None,
        title: "Welcome to Cruxy",
        body: "A fast, native Discord client with themes, plugins and a game overlay. Here's a quick look around: it takes half a minute.",
        home: false,
    },
    Step {
        anchor: Some("servers"),
        title: "Your servers",
        body: "Every server you're in is down this side. The button at the top is Home: your friends and direct messages.",
        home: false,
    },
    Step {
        anchor: Some("wallpaper"),
        title: "Make it yours",
        body: "Pick a wallpaper for the whole app here. Search thousands of pictures, click one, and it's on.",
        home: true,
    },
    Step {
        anchor: Some("settings"),
        title: "Settings and plugins",
        body: "Your account, the purple, black and see-through themes, and Cruxy Plugins: Animations, Transparency, Game Overlay, USRBG, Server Notifications and more.",
        home: false,
    },
    Step {
        anchor: None,
        title: "The game overlay",
        body: "Switch on the Game Overlay plugin to see your call, messages and quest progress over your game. In game, press Shift + ` to unlock it and drag each piece where you want it.",
        home: false,
    },
    Step {
        anchor: None,
        title: "Go Live and quests",
        body: "Stream a game or your screen to a voice channel with Go Live, and watch friends' streams in the overlay at up to 60 fps. Quests count up while you really play.",
        home: false,
    },
    Step {
        anchor: None,
        title: "You're all set",
        body: "That's the tour. You can take it again any time from Settings → About.",
        home: false,
    },
];

thread_local! {
    /// The step showing, and since when (the context's clock).
    static AT: Cell<Option<(usize, f64)>> = const { Cell::new(None) };
    /// Started (or skipped) once this run: the first-run check is done.
    static CHECKED: Cell<bool> = const { Cell::new(false) };
}

/// Take the tour (again), from the first card.
pub fn start() {
    AT.with(|a| a.set(Some((0, f64::NAN))));
    CHECKED.with(|c| c.set(true));
}

/// Where a part the tour points at was drawn this frame.
pub fn mark(ctx: &egui::Context, name: &'static str, rect: Rect) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(("tour_mark", name)), (rect, pass)));
}

fn marked(ctx: &egui::Context, name: &str) -> Option<Rect> {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<(Rect, u64)>(egui::Id::new(("tour_mark", name)))).filter(|(_, at)| pass.saturating_sub(*at) <= 2).map(|(r, _)| r)
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

enum Go {
    Back,
    Next,
    Done,
}

impl Cruxy {
    pub fn tour_ui(&mut self, ctx: &egui::Context) {
        // The first time Cruxy opens signed in (or with CRUXY_DEV_TOUR=1).
        if !CHECKED.with(Cell::get) && self.store.me_id().is_some() {
            CHECKED.with(|c| c.set(true));
            if !self.prefs.tour_done || crate::diagnostics::dev_var("CRUXY_DEV_TOUR").is_ok() {
                start();
            }
        }
        let Some((step, since)) = AT.with(Cell::get) else { return };
        let now = ctx.input(|i| i.time);
        let since = if since.is_nan() {
            AT.with(|a| a.set(Some((step, now))));
            now
        } else {
            since
        };
        let s = &STEPS[step.min(STEPS.len() - 1)];
        if s.home && (self.current_guild.is_some() || !self.friends_open) {
            self.select_guild(None);
            self.select_channel(None);
            self.friends_open = true;
        }
        let t = self.theme.clone();
        let screen = ctx.screen_rect();
        let target = s.anchor.and_then(|a| marked(ctx, a)).map(|r| r.expand(6.0).intersect(screen.shrink(2.0)));
        // The spotlight glides from one part to the next (and shrinks to
        // nothing for a card in the middle).
        let goal = target.unwrap_or_else(|| Rect::from_center_size(screen.center(), egui::Vec2::ZERO));
        let glide = |k: u8, v: f32| ctx.animate_value_with_time(egui::Id::new(("tour_hole", k)), v, 0.32);
        let hole = Rect::from_min_max(pos2(glide(0, goal.min.x), glide(1, goal.min.y)), pos2(glide(2, goal.max.x), glide(3, goal.max.y)));
        let appear = ease(((now - since) / 0.28) as f32);
        let mut go = None;

        // The dim, with the spotlight cut out; it takes every click.
        let dim = egui::Area::new(egui::Id::new("tour_dim")).order(Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            ui.allocate_exact_size(screen.size(), Sense::click());
            let p = ui.painter();
            let dim = Color32::from_black_alpha(185);
            if hole.width() < 2.0 || hole.height() < 2.0 {
                p.rect_filled(screen, 0.0, dim);
            } else {
                p.rect_filled(Rect::from_min_max(screen.min, pos2(screen.right(), hole.top())), 0.0, dim);
                p.rect_filled(Rect::from_min_max(pos2(screen.left(), hole.bottom()), screen.max), 0.0, dim);
                p.rect_filled(Rect::from_min_max(pos2(screen.left(), hole.top()), pos2(hole.left(), hole.bottom())), 0.0, dim);
                p.rect_filled(Rect::from_min_max(pos2(hole.right(), hole.top()), pos2(screen.right(), hole.bottom())), 0.0, dim);
                // A ring that breathes.
                let breathe = 0.5 + 0.5 * ((now * 2.4).sin() as f32);
                p.rect_stroke(hole, 10.0, Stroke::new(2.0_f32, t.accent));
                p.rect_stroke(hole.expand(3.0 + 3.0 * breathe), 13.0, Stroke::new(2.0_f32, t.accent.gamma_multiply(0.35 * (1.0 - breathe) + 0.1)));
            }
        });

        // The card: beside the spotlight where it fits, else under it, else
        // in the middle.
        let size = vec2(380.0_f32.min(screen.width() - 32.0), ctx.data(|d| d.get_temp::<f32>(egui::Id::new("tour_card_h"))).unwrap_or(230.0));
        let at = match target {
            Some(h) if h.right() + 20.0 + size.x <= screen.right() - 16.0 => pos2(h.right() + 20.0, h.center().y - size.y / 2.0),
            Some(h) if h.left() - 20.0 - size.x >= screen.left() + 16.0 => pos2(h.left() - 20.0 - size.x, h.center().y - size.y / 2.0),
            Some(h) if h.bottom() + 20.0 + size.y <= screen.bottom() - 16.0 => pos2(h.center().x - size.x / 2.0, h.bottom() + 20.0),
            Some(h) => pos2(h.center().x - size.x / 2.0, h.top() - 20.0 - size.y),
            None => screen.center() - size / 2.0,
        };
        let at = pos2(at.x.clamp(screen.left() + 16.0, screen.right() - 16.0 - size.x), at.y.clamp(screen.top() + 16.0, (screen.bottom() - 16.0 - size.y).max(screen.top() + 16.0)));
        let at = at + vec2(0.0, 14.0 * (1.0 - appear));
        let card = egui::Area::new(egui::Id::new("tour_card")).order(Order::Foreground).fixed_pos(at).show(ctx, |ui| {
            ui.multiply_opacity(appear);
            Frame::none()
                .fill(t.surface_high)
                .rounding(14.0)
                .stroke(Stroke::new(1.0_f32, t.accent.gamma_multiply(0.55)))
                .shadow(egui::Shadow { offset: vec2(0.0, 10.0), blur: 34.0, spread: 0.0, color: Color32::from_black_alpha(120) })
                .show(ui, |ui| {
                    ui.set_width(size.x);
                    // An accent bar along the top.
                    let top = ui.max_rect();
                    ui.painter().rect_filled(Rect::from_min_size(top.min, vec2(size.x, 4.0)), Rounding { nw: 14.0, ne: 14.0, sw: 0.0, se: 0.0 }, t.accent);
                    Frame::none().inner_margin(Margin { left: 22.0, right: 22.0, top: 20.0, bottom: 18.0 }).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        let label = if step == 0 { crate::i18n::tr("WELCOME").to_string() } else { crate::i18n::trf("STEP {n} OF {total}", &[("n", &step), ("total", &(STEPS.len() - 1))]) };
                        ui.label(RichText::new(label).font(heavy(11.5)).color(t.accent));
                        ui.label(RichText::new(crate::i18n::tr(s.title)).font(heavy(21.0)).color(t.header_primary));
                        ui.add_space(2.0);
                        ui.label(RichText::new(crate::i18n::tr(s.body)).size(14.5).color(t.text_normal));
                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            // Where you are: a dot a step, the current one long.
                            let (dots, _) = ui.allocate_exact_size(vec2(STEPS.len() as f32 * 12.0 + 10.0, 28.0), Sense::hover());
                            let mut x = dots.left();
                            for i in 0..STEPS.len() {
                                let w = ctx.animate_value_with_time(egui::Id::new(("tour_dot", i)), if i == step { 18.0 } else { 6.0 }, 0.25);
                                let c = if i <= step { t.accent } else { t.text_muted.gamma_multiply(0.45) };
                                ui.painter().rect_filled(Rect::from_min_size(pos2(x, dots.center().y - 3.0), vec2(w, 6.0)), 3.0, c);
                                x += w + 6.0;
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let last = step + 1 == STEPS.len();
                                let next = if last { "Let's go" } else if step == 0 { "Show me" } else { "Next" };
                                if button(ui, &t, crate::i18n::tr(next), true).clicked() {
                                    go = Some(if last { Go::Done } else { Go::Next });
                                }
                                if step > 0 && button(ui, &t, crate::i18n::tr("Back"), false).clicked() {
                                    go = Some(Go::Back);
                                }
                                if !last && link(ui, &t, crate::i18n::tr("Skip")).clicked() {
                                    go = Some(Go::Done);
                                }
                            });
                        });
                    });
                });
        });
        // (The card is a sublayer of the dim: always just above it.)
        ctx.set_sublayer(dim.response.layer_id, card.response.layer_id);
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("tour_card_h"), card.response.rect.height()));

        ctx.input(|i| {
            if i.key_pressed(egui::Key::Escape) {
                go = Some(Go::Done);
            } else if i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::Enter) {
                go = Some(if step + 1 == STEPS.len() { Go::Done } else { Go::Next });
            } else if i.key_pressed(egui::Key::ArrowLeft) && step > 0 {
                go = Some(Go::Back);
            }
        });
        match go {
            Some(Go::Next) => AT.with(|a| a.set(Some((step + 1, f64::NAN)))),
            Some(Go::Back) => AT.with(|a| a.set(Some((step - 1, f64::NAN)))),
            Some(Go::Done) => {
                AT.with(|a| a.set(None));
                if !self.prefs.tour_done {
                    self.prefs.tour_done = true;
                    // (The demo shares your settings: it doesn't tick this off for you.)
                    if !self.demo {
                        crate::features::save_prefs(self.config_dir.as_deref(), &self.prefs);
                    }
                }
            }
            None => {}
        }
        // The ring breathes slowly: 30 frames a second is plenty (and a
        // card with no ring needs none once it's in).
        if target.is_some() || appear < 1.0 {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }
}

fn button(ui: &mut egui::Ui, t: &Theme, label: &str, filled: bool) -> egui::Response {
    let font = crate::style::medium(14.0);
    let w = ui.painter().layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE).size().x;
    let (rect, r) = ui.allocate_exact_size(vec2(w + 30.0, 34.0), Sense::click());
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.12);
    let (fill, stroke, text) = if filled {
        (t.accent.lerp_to_gamma(Color32::WHITE, 0.14 * hover), Stroke::NONE, Color32::WHITE)
    } else {
        (t.bg_hover.gamma_multiply(0.5 + 0.6 * hover), Stroke::new(1.0_f32, t.border_subtle), t.header_primary)
    };
    ui.painter().rect(rect.translate(vec2(0.0, -hover)), 8.0, fill, stroke);
    ui.painter().text(rect.center() - vec2(0.0, hover), Align2::CENTER_CENTER, label, font, text);
    r
}

fn link(ui: &mut egui::Ui, t: &Theme, label: &str) -> egui::Response {
    let font = FontId::proportional(14.0);
    let w = ui.painter().layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE).size().x;
    let (rect, r) = ui.allocate_exact_size(vec2(w + 12.0, 34.0), Sense::click());
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    let c = if r.hovered() { t.header_primary } else { t.text_muted };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, font, c);
    r
}

/// gg sans Bold at `size`.
fn heavy(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(crate::style::BOLD.into()))
}
