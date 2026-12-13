//! The Animations plugin's own effects (its popup styles live in `motion`):
//! the page coming in when you switch channel / DM / server, and the window
//! edge glowing when you join or leave a call.

use eframe::egui::{self, emath::TSTransform, layers::ShapeIdx, Color32, LayerId, Order, Rect, Stroke};
use plugins::plugins::fx_plugins::ANIMATIONS_ID;
use plugins::PluginHost;
use std::cell::RefCell;
use std::sync::atomic::Ordering::Relaxed;

use super::motion;

/// The window was made see-through at start (the Transparency plugin was on).
pub static TRANSPARENT_WINDOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The Transparency plugin's backdrop under the window, once it exists:
/// Windows 11's Acrylic or Mica blur ("none": the desktop as it is).
#[cfg(windows)]
pub fn set_backdrop(hwnd: isize, kind: &str) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    #[repr(C)]
    struct Margins([i32; 4]);
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmExtendFrameIntoClientArea(hwnd: isize, margins: *const Margins) -> i32;
    }
    // DWMWA_SYSTEMBACKDROP_TYPE: 1 none, 2 Mica, 3 Acrylic.
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    let value: i32 = match kind {
        "mica" => 2,
        "acrylic" => 3,
        _ => 1,
    };
    let dark: i32 = 1;
    unsafe {
        // The backdrop shows through the whole window, or (none) nowhere.
        let m = if value != 1 { -1 } else { 0 };
        DwmExtendFrameIntoClientArea(hwnd, &Margins([m, m, m, m]));
        DwmSetWindowAttribute(hwnd as _, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const i32 as *const core::ffi::c_void, 4);
        DwmSetWindowAttribute(hwnd as _, DWMWA_SYSTEMBACKDROP_TYPE, &value as *const i32 as *const core::ffi::c_void, 4);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Off,
    Fade,
    SlideUp,
    SlideSide,
    Zoom,
}

struct State {
    on: bool,
    page: Page,
    calls: bool,
    /// When the page last changed.
    page_since: Option<f64>,
    /// Whether you were in a call last frame (None before the first).
    in_call: Option<bool>,
    /// (since, joined)
    glow: Option<(f64, bool)>,
    /// Highlights fade in and out.
    hovers: bool,
    /// A ring spreads from each click.
    ripple: bool,
    /// egui's own animations slower and eased (toggles, sections, scroll jumps).
    smooth: bool,
    /// What `smooth` last set (so it's only set on a change).
    smooth_applied: Option<bool>,
}

thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State { on: false, page: Page::Off, calls: false, page_since: None, in_call: None, glow: None, hovers: false, ripple: false, smooth: false, smooth_applied: None }) };
}

fn still() -> bool {
    super::REDUCED_MOTION.load(Relaxed)
}

/// Read the plugin's switch and settings; once a frame.
pub fn sync(ctx: &egui::Context, plugins: &PluginHost) {
    let entry = plugins.enabled(ANIMATIONS_ID);
    let (style, speed) = match entry {
        Some(e) => (
            match e.settings.text("popups").as_str() {
                "zoom" => 1,
                "bouncy" => 2,
                "drop" => 3,
                _ => 0,
            },
            match e.settings.text("speed").as_str() {
                "slow" => 65,
                "fast" => 160,
                _ => 100,
            },
        ),
        None => (0, 100),
    };
    motion::STYLE.store(style, Relaxed);
    motion::SPEED.store(speed, Relaxed);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.on = entry.is_some();
        s.page = match entry.map(|e| e.settings.text("page")).as_deref() {
            Some("fade") => Page::Fade,
            Some("slide-up") => Page::SlideUp,
            Some("slide-side") => Page::SlideSide,
            Some("zoom") => Page::Zoom,
            _ => Page::Off,
        };
        s.calls = entry.is_some_and(|e| e.settings.bool("calls"));
        let quiet = still();
        s.hovers = !quiet && entry.is_some_and(|e| e.settings.bool("hovers"));
        s.ripple = !quiet && entry.is_some_and(|e| e.settings.bool("ripple"));
        s.smooth = !quiet && entry.is_some_and(|e| e.settings.bool("smooth"));
        if s.smooth_applied != Some(s.smooth) {
            s.smooth_applied = Some(s.smooth);
            let smooth = s.smooth;
            ctx.style_mut(|st| {
                if smooth {
                    st.animation_time = 0.2;
                    st.scroll_animation = egui::style::ScrollAnimation::new(1400.0, egui::Rangef::new(0.18, 0.45));
                } else {
                    st.animation_time = 1.0 / 12.0;
                    st.scroll_animation = egui::style::ScrollAnimation::default();
                }
            });
        }
    });
}

/// You moved to another channel / DM / server page.
pub fn page_changed(now: f64) {
    STATE.with(|s| s.borrow_mut().page_since = Some(now));
}

/// Where the page's shapes start (call before drawing it).
pub fn page_begin(ui: &egui::Ui) -> (LayerId, ShapeIdx) {
    let layer = ui.layer_id();
    (layer, ui.ctx().graphics(|g| g.get(layer).map_or(ShapeIdx(0), |l| l.next_idx())))
}

/// Move what was drawn since `page_begin` into place.
pub fn page_end(ui: &egui::Ui, (layer, start): (LayerId, ShapeIdx), area: Rect) {
    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let Some((page, x)) = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let since = s.page_since?;
        let x = ((now - since) as f32 * motion::speed() / 0.32).clamp(0.0, 1.0);
        if x >= 1.0 || !s.on || s.page == Page::Off || still() {
            s.page_since = None;
            return None;
        }
        Some((s.page, x))
    }) else {
        return;
    };
    let e = motion::ease_out(x);
    let rest = 1.0 - e;
    let transform = match page {
        Page::SlideUp => TSTransform::from_translation(egui::vec2(0.0, 26.0 * rest)),
        Page::SlideSide => TSTransform::from_translation(egui::vec2(40.0 * rest, 0.0)),
        Page::Zoom => {
            let scale = 0.94 + 0.06 * e;
            TSTransform::new(area.center().to_vec2() * (1.0 - scale), scale)
        }
        _ => TSTransform::IDENTITY,
    };
    let alpha = 0.15 + 0.85 * e;
    ctx.graphics_mut(|g| {
        let Some(list) = g.get_mut(layer) else { return };
        let end = list.next_idx();
        for i in start.0..end.0 {
            // The shape moves; its clip stays, so the page slides within its panel.
            list.mutate_shape(ShapeIdx(i), |c| {
                if transform != TSTransform::IDENTITY {
                    c.shape.transform(transform);
                }
                egui::epaint::shape_transform::adjust_colors(&mut c.shape, move |col| {
                    if *col != Color32::PLACEHOLDER {
                        *col = col.gamma_multiply(alpha);
                    }
                });
            });
        }
    });
    ctx.request_repaint();
}

/// Once a frame: notice joining / leaving a call and draw the glow.
pub fn call_tick(ctx: &egui::Context, in_call: bool, joined: Color32, left: Color32) {
    let now = ctx.input(|i| i.time);
    let glow = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let was = s.in_call.replace(in_call);
        if s.on && s.calls && !still() && was.is_some_and(|w| w != in_call) {
            s.glow = Some((now, in_call));
        }
        if !s.on || !s.calls {
            s.glow = None;
        }
        let (since, joined) = s.glow?;
        let x = ((now - since) as f32 * motion::speed() / 1.1).clamp(0.0, 1.0);
        if x >= 1.0 {
            s.glow = None;
            return None;
        }
        Some((x, joined))
    });
    let Some((x, was_join)) = glow else { return };
    let color = if was_join { joined } else { left };
    // In fast, out slow.
    let strength = if x < 0.15 { x / 0.15 } else { 1.0 - motion::ease_out((x - 0.15) / 0.85) };
    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::new("fx_call_glow")));
    let screen = ctx.screen_rect();
    for i in 0..14 {
        let a = strength * (1.0 - i as f32 / 14.0).powi(2) * 0.55;
        painter.rect_stroke(screen.shrink(i as f32 * 2.0 + 1.0), 8.0, Stroke::new(2.0_f32, color.gamma_multiply(a)));
    }
    ctx.request_repaint();
}

// ---- Every small movement: highlights fade, clicks ripple -------------------

/// A hover / selection highlight on screen (or fading off it).
struct Lit {
    layer: LayerId,
    clip: Rect,
    shape: egui::epaint::RectShape,
    /// Its full colour.
    color: Color32,
    /// 0 (invisible) to 1 (fully in).
    shown: f32,
    /// Still drawn by the app this frame.
    live: bool,
}

struct Ripple {
    at: egui::Pos2,
    since: f64,
}

thread_local! {
    static LIT: RefCell<Vec<Lit>> = const { RefCell::new(Vec::new()) };
    static RIPPLES: RefCell<Vec<Ripple>> = const { RefCell::new(Vec::new()) };
}

const FADE_IN: f32 = 0.12;
const FADE_OUT: f32 = 0.2;
/// How far a highlight can move between frames and still be the same one
/// (a list scrolling under it).
const SAME_WITHIN: f32 = 48.0;

/// Once a frame, after everything is drawn and before `motion::end_frame`:
/// every rectangle filled with one of the theme's highlight `colors` fades
/// in when it appears and out when it goes, so hovers, selections and
/// pressed states ease instead of snapping, everywhere in the app.
pub fn tween_highlights(ctx: &egui::Context, colors: &[Color32]) {
    let on = STATE.with(|s| {
        let s = s.borrow();
        s.on && s.hovers
    });
    if !on {
        LIT.with(|l| l.borrow_mut().clear());
        return;
    }
    let (dt, scrolling) = ctx.input(|i| (i.stable_dt.clamp(0.0, 0.1), i.smooth_scroll_delta != egui::Vec2::ZERO || i.raw_scroll_delta != egui::Vec2::ZERO));
    let k = motion::speed();
    let big = ctx.screen_rect().area() * 0.4;
    let mut layers: Vec<LayerId> = ctx.memory(|m| m.areas().visible_layer_ids()).into_iter().filter(|l| l.order != Order::Tooltip && l.order != Order::Debug).collect();
    if !layers.contains(&LayerId::background()) {
        layers.push(LayerId::background());
    }
    let busy = LIT.with(|lit| {
        let mut lit = lit.borrow_mut();
        for l in lit.iter_mut() {
            l.live = false;
        }
        ctx.graphics_mut(|g| {
            for &layer in &layers {
                let Some(list) = g.get_mut(layer) else { continue };
                let n = list.next_idx().0;
                for i in 0..n {
                    list.mutate_shape(ShapeIdx(i), |c| {
                        let egui::Shape::Rect(r) = &mut c.shape else { return };
                        if r.fill.a() == 0 || r.rect.area() > big || !colors.contains(&r.fill) {
                            return;
                        }
                        // The same highlight as last frame (maybe scrolled a little), or a new one.
                        let found = lit.iter_mut().position(|l| {
                            !l.live && l.layer == layer && l.color == r.fill && (l.shape.rect.size() - r.rect.size()).length() < 1.0 && (l.shape.rect.center() - r.rect.center()).length() < SAME_WITHIN
                        });
                        let l = match found {
                            Some(i) => &mut lit[i],
                            None => {
                                lit.push(Lit { layer, clip: c.clip_rect, shape: r.clone(), color: r.fill, shown: 0.0, live: true });
                                lit.last_mut().unwrap()
                            }
                        };
                        l.live = true;
                        l.clip = c.clip_rect;
                        l.shape = r.clone();
                        l.shown = (l.shown + dt * k / FADE_IN).min(1.0);
                        r.fill = l.color.gamma_multiply(motion::ease_out(l.shown));
                    });
                }
            }
            // Gone this frame: fade out where they were (not while a list
            // scrolls: they'd hang behind it).
            lit.retain_mut(|l| {
                if l.live {
                    return true;
                }
                if scrolling || !layers.contains(&l.layer) {
                    return false;
                }
                l.shown -= dt * k / FADE_OUT;
                if l.shown <= 0.0 {
                    return false;
                }
                let mut ghost = l.shape.clone();
                ghost.fill = l.color.gamma_multiply(motion::ease_out(l.shown));
                ghost.stroke = Stroke::NONE;
                g.entry(l.layer).add(l.clip, egui::Shape::Rect(ghost));
                true
            });
        });
        // Don't keep hundreds of still highlights around.
        if lit.len() > 400 {
            lit.retain(|l| l.live);
        }
        lit.iter().any(|l| !l.live || l.shown < 1.0)
    });
    if busy {
        ctx.request_repaint();
    }
}

/// Once a frame: a ring spreading from each click, in `color`.
pub fn ripples(ctx: &egui::Context, color: Color32) {
    let on = STATE.with(|s| {
        let s = s.borrow();
        s.on && s.ripple
    });
    let now = ctx.input(|i| i.time);
    if on {
        if let Some(at) = ctx.input(|i| i.pointer.primary_clicked().then(|| i.pointer.interact_pos()).flatten()) {
            RIPPLES.with(|r| r.borrow_mut().push(Ripple { at, since: now }));
        }
    }
    let k = motion::speed();
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, egui::Id::new("fx_ripples")));
    let busy = RIPPLES.with(|r| {
        let mut r = r.borrow_mut();
        if !on {
            r.clear();
        }
        r.retain(|rip| {
            let x = ((now - rip.since) as f32 * k / 0.45).clamp(0.0, 1.0);
            if x >= 1.0 {
                return false;
            }
            let e = motion::ease_out(x);
            painter.circle_filled(rip.at, 4.0 + 26.0 * e, color.gamma_multiply(0.18 * (1.0 - e)));
            painter.circle_stroke(rip.at, 4.0 + 30.0 * e, Stroke::new(2.0_f32, color.gamma_multiply(0.55 * (1.0 - e))));
            true
        });
        !r.is_empty()
    });
    if busy {
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::motion::ease_out_back;

    #[test]
    fn bouncy_overshoots_then_settles() {
        assert!(ease_out_back(0.0).abs() < 1e-5);
        assert!((ease_out_back(1.0) - 1.0).abs() < 1e-5);
        assert!((10..20).any(|i| ease_out_back(i as f32 / 20.0) > 1.0), "it overshoots before settling");
    }

    #[test]
    fn a_new_highlight_fades_in_instead_of_snapping() {
        use super::*;
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.on = true;
            s.hovers = true;
        });
        let ctx = egui::Context::default();
        let hover = Color32::from_white_alpha(30);
        let mut fill = None;
        let _ = ctx.run(Default::default(), |ctx| {
            ctx.layer_painter(LayerId::background()).rect_filled(Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(100.0, 30.0)), 4.0, hover);
            tween_highlights(ctx, &[hover]);
            fill = ctx.graphics(|g| {
                g.get(LayerId::background()).and_then(|l| l.all_entries().next()).map(|e| match &e.shape {
                    egui::Shape::Rect(r) => r.fill,
                    _ => Color32::RED,
                })
            });
        });
        let fill = fill.expect("the highlight is still there");
        assert!(fill.a() < hover.a(), "first frame is only part of the way in: {fill:?}");
    }
}
