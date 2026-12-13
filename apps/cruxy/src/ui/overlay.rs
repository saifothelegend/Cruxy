//! Cruxy's Game Overlay (the GameOverlay plugin), drawn the way Discord's
//! in-game overlay looks: nothing but floating pieces over the game. Voice
//! bubbles (round avatars with their decorations, a green ring on whoever's
//! talking, a red badge when muted or deafened; an animated avatar or
//! decoration moves while its owner talks), the call's cameras and screen
//! shares as rounded video tiles, what you're playing with the quests
//! counting, and message pop-ups. Everything eases in and out.
//!
//! Set up like Discord's: the lock key (Shift + ` until you record another),
//! avatar size, when names and users show, where notifications go (their own
//! corner, next to the voice widget, or nowhere), plus opacity and size.
//! Unlocked, it takes clicks: mute, deafen, camera, Go Live with the game,
//! leave, watch streams, and drag the overlay anywhere on the screen.
//!
//! Light on purpose: it's a window of its own that redraws by itself, only
//! while something on it moves or changes (never the app's main window), and
//! a small thread watches the lock key, the pointer and the window in front,
//! waking it only when one of those changes. Nothing goes into the game's
//! process (anti-cheat safe), so it shows over windowed and borderless
//! games, not exclusive fullscreen ones.

use crate::app::Cruxy;
use crate::style::icon_font;
use discord::model::Id;
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, ViewportBuilder, ViewportCommand, ViewportId};
use plugins::plugins::fx_plugins::GAME_OVERLAY_ID;
use plugins::{PluginSettings, SettingValue};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, Once};
use std::time::{Duration, Instant};

const TITLE: &str = "Cruxy overlay";
const NOTICES_TITLE: &str = "Cruxy notices";
/// The overlay window's size (points); everything sits in its corner and the
/// rest is see-through and click-through.
const SIZE: egui::Vec2 = egui::Vec2 { x: 420.0, y: 900.0 };
/// The notifications' own window, in their corner.
const NOTICES_SIZE: egui::Vec2 = egui::Vec2 { x: 380.0, y: 260.0 };
const MARGIN: f32 = 16.0;
/// How long a message pop-up stays.
const POPUP: Duration = Duration::from_secs(6);
/// How long joining / leaving / appearing animations take (seconds).
const EASE: f32 = 0.28;
/// How long the "… to unlock" hint shows when a game comes up.
const HINT: Duration = Duration::from_secs(5);
const SPEAKING: Color32 = Color32::from_rgb(0x23, 0xa5, 0x5a);
/// The overlay's background colour, which Windows makes see-through and
/// click-through (a colour key: OpenGL windows here don't get per-pixel
/// alpha). Nothing drawn is ever exactly this colour.
const KEY: Color32 = Color32::from_rgb(1, 2, 3);
/// KEY as a Windows COLORREF (0x00BBGGRR).
#[cfg(windows)]
const KEY_REF: u32 = 0x0003_0201;
const DANGER: Color32 = Color32::from_rgb(0xda, 0x37, 0x3c);
const LIVE: Color32 = Color32::from_rgb(0xed, 0x42, 0x45);
const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;
/// The ` / ~ key.
const VK_OEM_3: u32 = 0xC0;

// Segoe Fluent Icons / MDL2 code points (the icon font falls back to them).
const MIC: &str = "\u{E720}";
const HEADPHONES: &str = "\u{E7F6}";
const VIDEO: &str = "\u{E714}";
const SCREEN: &str = "\u{E7F4}";
const HANG_UP: &str = "\u{E778}";

fn overlay_id() -> ViewportId {
    ViewportId::from_hash_of("cruxy-game-overlay")
}

fn notices_id() -> ViewportId {
    ViewportId::from_hash_of("cruxy-game-overlay-notices")
}

/// Message pop-ups waiting to show: (title, text, when).
static POPUPS: Mutex<VecDeque<(String, String, Instant)>> = Mutex::new(VecDeque::new());
/// The lock key toggled it: the overlay takes clicks.
static UNLOCKED: AtomicBool = AtomicBool::new(false);
/// The overlay is on screen (the thread only works then).
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The notifications' own window is up.
static NOTICES_UP: AtomicBool = AtomicBool::new(false);
/// Unlocked, the pointer is over something drawn (only then does the window
/// take clicks).
static OVER: AtomicBool = AtomicBool::new(false);
/// The overlay is being dragged: it keeps the clicks until it's dropped.
static DRAGGING: AtomicBool = AtomicBool::new(false);
/// The lock key: up to four Windows key codes, one per byte, held together.
static LOCK_KEYS: AtomicU32 = AtomicU32::new(VK_SHIFT | VK_OEM_3 << 8);
/// What's drawn, in screen pixels (left, top, right, bottom), for the thread.
static HOT: Mutex<Vec<[f32; 4]>> = Mutex::new(Vec::new());
static WATCH: Once = Once::new();
static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(Default::default);

/// A message that notified you: shown in the overlay too (if it's up).
pub fn popup(title: &str, body: &str) {
    if let Ok(mut q) = POPUPS.lock() {
        q.push_back((title.to_string(), body.chars().take(160).collect(), Instant::now()));
        while q.len() > 3 {
            q.pop_front();
        }
    }
}

// ---- the lock key ---------------------------------------------------------

fn pack(keys: &[u32]) -> u32 {
    keys.iter().take(4).enumerate().fold(0, |acc, (i, k)| acc | (k & 0xff) << (8 * i))
}

fn unpack(v: u32) -> Vec<u32> {
    (0..4).map(|i| (v >> (8 * i)) & 0xff).filter(|k| *k != 0).collect()
}

/// The plugin's lock key: Windows key codes held together (Shift + ` by default).
pub fn lock_keys(s: &PluginSettings) -> Vec<u32> {
    let keys: Vec<u32> = s.list("lockKey").iter().filter_map(|k| k.parse().ok()).filter(|k| (1..256).contains(k)).take(4).collect();
    if keys.is_empty() {
        vec![VK_SHIFT, VK_OEM_3]
    } else {
        keys
    }
}

/// "Shift + `".
pub fn keys_name(keys: &[u32]) -> String {
    keys.iter()
        .map(|k| match *k {
            VK_SHIFT => "Shift".to_string(),
            VK_CONTROL => "Ctrl".to_string(),
            VK_MENU => "Alt".to_string(),
            k => crate::hotkey::name(k),
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

/// How the plugin keeps a lock key.
pub fn keys_value(keys: &[u32]) -> SettingValue {
    SettingValue::Text(keys.iter().map(u32::to_string).collect::<Vec<_>>().join(","))
}

/// While a new lock key is being recorded: the keys held right now, once a
/// key that isn't Shift, Ctrl or Alt is down (with those held before it).
pub fn held_keys() -> Option<Vec<u32>> {
    let key = (4..=254u32).filter(|vk| !matches!(vk, 7 | 0x10..=0x12 | 0x1b | 0x5b | 0x5c | 0xa0..=0xa5)).find(|vk| crate::hotkey::pressed(*vk))?;
    let mut keys: Vec<u32> = [VK_CONTROL, VK_MENU, VK_SHIFT].into_iter().filter(|m| crate::hotkey::pressed(*m)).collect();
    keys.push(key);
    Some(keys)
}

/// The one small thread: every 25 ms while the overlay is up it reads the
/// lock key (the game has the keyboard), and, unlocked, whether the pointer
/// is over something drawn; it keeps both windows see-through, never
/// focused and on top. It wakes the overlay only when something changed.
fn watch(ctx: &egui::Context) {
    let ctx = ctx.clone();
    WATCH.call_once(move || {
        let _ = std::thread::Builder::new().name("cruxy-overlay".into()).spawn(move || {
            let mut was_down = false;
            let mut last_fg = 0u64;
            let mut styled = Styled::default();
            let mut tick = 0u32;
            loop {
                if !ACTIVE.load(Relaxed) {
                    was_down = false;
                    OVER.store(false, Relaxed);
                    DRAGGING.store(false, Relaxed);
                    styled = Styled::default();
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }
                tick = tick.wrapping_add(1);
                let keys = unpack(LOCK_KEYS.load(Relaxed));
                let down = !keys.is_empty() && keys.iter().all(|k| crate::hotkey::pressed(*k));
                if down && !was_down {
                    UNLOCKED.fetch_xor(true, Relaxed);
                    DRAGGING.store(false, Relaxed);
                    // (The app decides whether there's a window at all.)
                    ctx.request_repaint();
                    ctx.request_repaint_of(overlay_id());
                }
                was_down = down;
                let unlocked = UNLOCKED.load(Relaxed);
                let over = unlocked
                    && (DRAGGING.load(Relaxed) || cursor_pos().is_some_and(|(x, y)| {
                        let (x, y) = (x as f32, y as f32);
                        HOT.lock().is_ok_and(|h| h.iter().any(|r| x >= r[0] - 4.0 && x <= r[2] + 4.0 && y >= r[1] - 4.0 && y <= r[3] + 4.0))
                    }));
                let changed = OVER.swap(over, Relaxed) != over;
                let became_over = changed && over;
                if changed {
                    ctx.request_repaint_of(overlay_id());
                }
                // Alt + Tab away from the game (or back): the app looks again.
                if tick % 10 == 0 {
                    let fg = foreground_hwnd();
                    if fg != last_fg {
                        last_fg = fg;
                        ctx.request_repaint();
                    }
                }
                let top = tick % 80 == 0;
                styled.overlay = style_window(TITLE, styled.overlay, !over, top);
                // The window takes clicks from now on: tell it where the
                // pointer is (Windows only would once it moved again, and a
                // click before that would have no position).
                if became_over {
                    if let (Some((h, _)), Some(c)) = (styled.overlay, cursor_pos()) {
                        pointer_moved(h, c);
                    }
                }
                if NOTICES_UP.load(Relaxed) {
                    styled.notices = style_window(NOTICES_TITLE, styled.notices, true, top);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        });
    });
}

/// The windows the thread has styled, as (window, click-through).
#[derive(Default)]
struct Styled {
    overlay: Option<(isize, bool)>,
    notices: Option<(isize, bool)>,
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

// ---- what the app hands the overlay -----------------------------------------

#[derive(Clone, Copy, PartialEq, Default, Hash)]
enum Names {
    #[default]
    Always,
    Speaking,
    Never,
}

/// How it looks, from the plugin's settings.
#[derive(Clone, Default)]
struct Look {
    right: bool,
    bottom: bool,
    opacity: f32,
    scale: f32,
    small: bool,
    names: Names,
    accent: Color32,
    lock_name: String,
    /// The notifications' corner (their own window), when it isn't the
    /// voice widget's.
    notices: Option<(bool, bool)>,
}

#[derive(Clone)]
struct Member {
    id: u64,
    name: String,
    /// The still avatar, and the GIF that plays while they talk.
    avatar: String,
    avatar_gif: Option<String>,
    /// Their avatar decoration's asset.
    deco: Option<String>,
    color: Color32,
    speaking: bool,
    muted: bool,
    deafened: bool,
    streaming: bool,
    watching: bool,
}

struct Row {
    m: Member,
    joined: Instant,
    left: Option<Instant>,
}

#[derive(Clone)]
struct QuestLine {
    name: String,
    progress: f32,
}

#[derive(Clone)]
struct Video {
    key: String,
    tex: egui::TextureHandle,
    label: String,
    live: bool,
    speaking: bool,
    /// The streamer (for "stop watching"), when it's a stream.
    streamer: Option<u64>,
    /// 0..1 while it eases in.
    vis: f32,
}

#[derive(Clone, Copy, Hash)]
struct Controls {
    muted: bool,
    deafened: bool,
    camera: bool,
    live: bool,
    can_live: bool,
}

enum Action {
    Mute,
    Deafen,
    Camera,
    GoLive,
    StopGoLive,
    Leave,
    Watch(u64),
    StopWatch(u64),
    Lock,
    DragStart,
    DragMove,
    DragEnd,
    /// Dropped after a drag: where the overlay's pieces are now (screen points).
    Place(Rect),
}

/// What the app last gathered for the overlay.
#[derive(Clone, Default)]
struct Input {
    look: Look,
    game: Option<(String, i64)>,
    quests: Vec<QuestLine>,
    channel: Option<String>,
    videos: Vec<Video>,
    controls: Option<Controls>,
    /// Message pop-ups go in this window (beside the voice widget).
    popups_here: bool,
}

/// Shared between the app (which gathers what to show) and the overlay's
/// window (which draws it, on its own schedule).
#[derive(Default)]
struct Shared {
    input: Input,
    rows: Vec<Row>,
    videos_seen: HashMap<String, Instant>,
    shown_at: Option<Instant>,
    hint_until: Option<Instant>,
    /// Clicks, for the app.
    actions: Vec<Action>,
    /// A drag: the pointer (screen pixels) and the window (points) at its start.
    drag: Option<((i32, i32), Pos2)>,
    /// Where the drag has the window now.
    dragged_to: Option<Pos2>,
    /// What the window last drew from (it redraws when this changes).
    fingerprint: u64,
}

impl Cruxy {
    /// Once a frame of the app's: gathers what the overlay shows and keeps
    /// its windows up. The overlay draws (and animates) by itself.
    pub fn game_overlay(&mut self, ctx: &egui::Context) {
        // Dev aid: CRUXY_DEV_VIEW=overlay shows it always, with samples.
        let dev = crate::diagnostics::dev_var("CRUXY_DEV_VIEW").as_deref() == Ok("overlay");
        let settings = match self.plugins.enabled(GAME_OVERLAY_ID) {
            Some(entry) => entry.settings.clone(),
            None if dev => {
                use plugins::Plugin;
                let mut d = plugins::PluginSettings::new(plugins::plugins::fx_plugins::GameOverlay.settings(), Default::default());
                d.set("when", SettingValue::Text("always".into()));
                if let Ok(v) = crate::diagnostics::dev_var("CRUXY_DEV_OVERLAY_NOTICES") {
                    d.set("notifyPosition", SettingValue::Text(v));
                }
                d
            }
            None => {
                self.hide_overlay();
                return;
            }
        };
        if dev {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| {
                popup("Cruxy (#general, Test Server)", "This is how a message looks in the game overlay.");
                if crate::diagnostics::dev_var("CRUXY_DEV_OVERLAY_UNLOCKED").is_ok() {
                    UNLOCKED.store(true, Relaxed);
                }
            });
        }
        let s = &settings;
        let keys = lock_keys(s);
        LOCK_KEYS.store(pack(&keys), Relaxed);
        watch(ctx);
        let fg = crate::games::foreground_pid();
        let game_in_front = self.running_games.iter().find(|g| g.pids.contains(&fg)).cloned();
        let in_call = self.voice.is_some();
        let show = match s.text("when").as_str() {
            "always" => true,
            "call" => fg != std::process::id() && (game_in_front.is_some() || in_call),
            _ => game_in_front.is_some(),
        };
        // Old pop-ups go even while hidden (a game coming back shows no stale ones).
        let popups_waiting = POPUPS.lock().map(|mut q| {
            q.retain(|(_, _, at)| at.elapsed() < POPUP);
            !q.is_empty()
        });
        let popups_waiting = popups_waiting.unwrap_or(false);
        if !show {
            self.hide_overlay();
            return;
        }
        ACTIVE.store(true, Relaxed);
        let unlocked = UNLOCKED.load(Relaxed);
        let now = Instant::now();

        // Who's in the call.
        let only_speaking = s.text("users") == "speaking";
        let mut members: Vec<Member> = if s.bool("voice") {
            let me = self.store.me_id().map(|i| i.0);
            self.overlay_members().into_iter().filter(|m| !only_speaking || m.speaking || Some(m.id) == me).collect()
        } else {
            Vec::new()
        };
        if dev && members.is_empty() {
            members = dev_members();
        }
        let mut videos = if s.bool("videos") { self.overlay_videos(ctx) } else { Vec::new() };
        if dev && videos.is_empty() {
            videos.push(dev_video(ctx));
        }
        let corner = |p: &str| (p.ends_with("right"), p.starts_with("bottom"));
        let texts = s.bool("notifications");
        let notify = s.text("notifyPosition");
        let popups_here = texts && notify == "with";
        let notices = (texts && notify.contains('-')).then(|| corner(&notify));
        let (mut right, mut bottom) = corner(&s.text("position"));
        let dragged = parse_pos(&s.text("pos"));
        if let Some((fx, fy)) = dragged {
            (right, bottom) = (fx > 0.5, fy > 0.5);
        }
        let look = Look {
            right,
            bottom,
            opacity: s.number("opacity").clamp(0.3, 1.0) as f32,
            scale: s.number("scale").clamp(0.7, 1.6) as f32,
            small: s.text("avatarSize") == "small",
            names: match s.text("names").as_str() {
                "speaking" => Names::Speaking,
                "never" => Names::Never,
                _ => Names::Always,
            },
            accent: self.theme.accent,
            lock_name: keys_name(&keys),
            notices,
        };
        let game = s
            .bool("game")
            .then(|| game_in_front.as_ref().or(self.running_games.first()).map(|g| (g.name.clone(), g.started_ms)))
            .flatten()
            .or_else(|| dev.then(|| ("Test Game".to_string(), chrono::Utc::now().timestamp_millis() - 754_000)));
        let input = Input {
            look,
            quests: if s.bool("game") { self.counting_quests() } else { Vec::new() },
            game,
            channel: self.voice.as_ref().map(|v| match v.guild {
                Some(_) => self.store.channel_name(v.channel),
                None => crate::i18n::tr("Call").to_string(),
            }),
            controls: (self.voice.is_some() || dev).then(|| Controls {
                muted: self.self_mute || self.self_deaf,
                deafened: self.self_deaf,
                camera: self.camera.on.is_some() || self.camera.pending,
                live: self.go_live.is_some(),
                can_live: game_in_front.is_some() && self.can_go_live(),
            }),
            videos,
            popups_here,
        };

        // Into the shared state: who joined or left (they ease in and out),
        // which videos are new, and whether the window has to redraw.
        let (nothing, redraw, actions) = {
            let Ok(mut sh) = SHARED.lock() else { return };
            let first = sh.shown_at.is_none();
            sh.shown_at.get_or_insert(now);
            if first && game_in_front.is_some() {
                sh.hint_until = Some(now + HINT);
            }
            for m in &members {
                match sh.rows.iter_mut().find(|r| r.m.id == m.id) {
                    Some(r) => {
                        r.m = m.clone();
                        if r.left.take().is_some() {
                            r.joined = now;
                        }
                    }
                    None => sh.rows.push(Row { m: m.clone(), joined: now, left: None }),
                }
            }
            for r in sh.rows.iter_mut() {
                if r.left.is_none() && !members.iter().any(|m| m.id == r.m.id) {
                    r.left = Some(now);
                }
            }
            sh.rows.retain(|r| r.left.map_or(true, |l| l.elapsed().as_secs_f32() < EASE));
            let keys: Vec<String> = input.videos.iter().map(|v| v.key.clone()).collect();
            sh.videos_seen.retain(|k, _| keys.contains(k));
            for k in keys {
                sh.videos_seen.entry(k).or_insert(now);
            }
            let hint = sh.hint_until.is_some_and(|u| u > now);
            let nothing = input.game.is_none()
                && input.quests.is_empty()
                && sh.rows.is_empty()
                && input.videos.is_empty()
                && !(popups_here && popups_waiting)
                && !hint
                && !unlocked;
            let fp = fingerprint(&input, &sh.rows, unlocked);
            let redraw = fp != sh.fingerprint || !input.videos.is_empty();
            sh.fingerprint = fp;
            sh.input = input;
            (nothing, redraw, std::mem::take(&mut sh.actions))
        };

        // Where it goes: its corner of the screen the game is on, or where
        // it was dragged to (that point is the corner of its pieces nearest
        // the screen's edge).
        let ppp = ctx.pixels_per_point();
        let area = screen_area(ppp);
        let size = vec2(SIZE.x.min(area.width() - 2.0 * MARGIN), SIZE.y.min(area.height() - 2.0 * MARGIN));
        let anchor = match dragged {
            Some((fx, fy)) => area.min + vec2(fx * area.width(), fy * area.height()),
            None => pos2(if right { area.right() - MARGIN } else { area.left() + MARGIN }, if bottom { area.bottom() - MARGIN } else { area.top() + MARGIN }),
        };
        let at = pos2(if right { anchor.x - size.x } else { anchor.x }, if bottom { anchor.y - size.y } else { anchor.y });
        let builder = |title: &str, at: Pos2, size: egui::Vec2| {
            ViewportBuilder::default()
                .with_title(title)
                .with_decorations(false)
                .with_transparent(true)
                .with_always_on_top()
                // (Click-through is the thread's: see `style_window`.)
                .with_mouse_passthrough(true)
                .with_taskbar(false)
                .with_resizable(false)
                .with_active(false)
                .with_position(at)
                .with_inner_size(size)
        };
        if !nothing {
            ctx.show_viewport_deferred(overlay_id(), builder(TITLE, at, size), |ctx, _| overlay_ui(ctx));
            if redraw {
                ctx.request_repaint_of(overlay_id());
            }
        } else if let Ok(mut h) = HOT.lock() {
            h.clear();
        }
        let notices_up = notices.is_some() && popups_waiting;
        if let Some((nr, nb)) = notices.filter(|_| notices_up) {
            let size = vec2(NOTICES_SIZE.x.min(area.width() - 2.0 * MARGIN), NOTICES_SIZE.y.min(area.height() - 2.0 * MARGIN));
            let x = if nr { area.right() - MARGIN - size.x } else { area.left() + MARGIN };
            let y = if nb { area.bottom() - MARGIN - size.y } else { area.top() + MARGIN };
            ctx.show_viewport_deferred(notices_id(), builder(NOTICES_TITLE, pos2(x, y), size), |ctx, _| notices_ui(ctx));
            if !NOTICES_UP.load(Relaxed) || redraw {
                ctx.request_repaint_of(notices_id());
            }
        }
        NOTICES_UP.store(notices_up, Relaxed);

        self.overlay_actions(actions, game_in_front.map(|g| g.name), area);
        if dev {
            // (The samples talk on a clock of their own.)
            ctx.request_repaint_after(Duration::from_millis(400));
        }
    }

    fn hide_overlay(&mut self) {
        ACTIVE.store(false, Relaxed);
        UNLOCKED.store(false, Relaxed);
        NOTICES_UP.store(false, Relaxed);
        if let Ok(mut h) = HOT.lock() {
            h.clear();
        }
        if let Ok(mut sh) = SHARED.lock() {
            let actions = std::mem::take(&mut sh.actions);
            *sh = Shared::default();
            drop(actions);
        }
    }

    fn overlay_actions(&mut self, actions: Vec<Action>, game: Option<String>, area: Rect) {
        for a in actions {
            match a {
                Action::Mute => self.toggle_self_mute(),
                Action::Deafen => self.toggle_self_deaf(),
                Action::Camera => {
                    if self.camera.on.is_some() || self.camera.pending {
                        self.stop_camera();
                    } else {
                        self.start_camera();
                    }
                }
                Action::GoLive => {
                    if let Some(name) = &game {
                        self.go_live_window(foreground_hwnd(), name.clone());
                    }
                }
                Action::StopGoLive => self.stop_go_live(),
                Action::Leave => self.leave_voice(),
                Action::Watch(u) => self.watch_stream(Id(u)),
                Action::StopWatch(u) => self.stop_watch(Id(u)),
                Action::Lock => UNLOCKED.store(false, Relaxed),
                Action::Place(pieces) => {
                    // The corner of the pieces nearest the screen's edges.
                    let right = pieces.center().x > area.center().x;
                    let bottom = pieces.center().y > area.center().y;
                    let p = pos2(if right { pieces.right() } else { pieces.left() }, if bottom { pieces.bottom() } else { pieces.top() });
                    let fx = ((p.x - area.left()) / area.width().max(1.0)).clamp(0.0, 1.0);
                    let fy = ((p.y - area.top()) / area.height().max(1.0)).clamp(0.0, 1.0);
                    if let Some(i) = self.plugins.entries().iter().position(|e| e.meta.id == GAME_OVERLAY_ID) {
                        self.plugins.set_setting(i, "pos", SettingValue::Text(format!("{fx:.4},{fy:.4}")));
                    }
                }
                Action::DragStart | Action::DragMove | Action::DragEnd => {}
            }
        }
    }

    fn counting_quests(&self) -> Vec<QuestLine> {
        let Some(Ok(list)) = &self.quests else { return Vec::new() };
        self.quests_counting
            .iter()
            .filter_map(|(id, _)| list.quests.iter().find(|q| q.id == *id))
            .map(|q| QuestLine { name: q.config.messages.quest_name.clone(), progress: q.progress() })
            .collect()
    }

    fn overlay_name(&self, gid: Option<Id>, channel: Id, id: Id) -> String {
        let user = if Some(id) == self.store.me_id() { self.store.me.clone() } else { self.store.users.get(&id).cloned() };
        self.store.nick_in(gid, Some(channel), id).or_else(|| user.as_ref().map(|u| u.display_name().to_string())).unwrap_or_else(|| "…".into())
    }

    fn overlay_members(&self) -> Vec<Member> {
        let Some(v) = self.voice.as_ref() else { return Vec::new() };
        let (channel, gid) = (v.channel, v.guild);
        let me = self.store.me_id();
        let mut ids = self.store.voice.get(&channel).cloned().unwrap_or_default();
        if let Some(me) = me {
            ids.retain(|u| *u != me);
            ids.insert(0, me);
        }
        let palette = [0x5865f2u32, 0x9d5cff, 0x23a55a, 0xf0b232, 0xeb459e, 0x3ba5d8];
        ids.into_iter()
            .map(|id| {
                let user = if Some(id) == me { self.store.me.clone() } else { self.store.users.get(&id).cloned() };
                let flags = self.store.voice_flags_in(channel, id);
                let mine = Some(id) == me;
                let (muted, deafened) = if mine { (self.self_mute || self.self_deaf, self.self_deaf) } else { (flags.muted, flags.deafened) };
                let c = palette[(id.0 >> 22) as usize % palette.len()];
                let animated = user.as_ref().is_some_and(|u| u.avatar.as_deref().is_some_and(|h| h.starts_with("a_")));
                Member {
                    id: id.0,
                    name: self.overlay_name(gid, channel, id),
                    avatar: user.as_ref().map(|u| u.avatar_or_default(64)).unwrap_or_default(),
                    avatar_gif: user.as_ref().filter(|_| animated).map(|u| u.avatar_animated(64)),
                    deco: user.as_ref().and_then(|u| u.avatar_decoration_data.as_ref()).map(|d| d.asset.clone()).filter(|a| !a.is_empty()),
                    color: Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8),
                    speaking: self.is_speaking(id),
                    muted,
                    deafened,
                    streaming: if mine { self.go_live.is_some() } else { flags.streaming },
                    watching: self.watching.iter().any(|w| w.streamer == id),
                }
            })
            .collect()
    }

    /// The call's cameras (yours too) and the streams you watch.
    fn overlay_videos(&mut self, ctx: &egui::Context) -> Vec<Video> {
        let mut out = Vec::new();
        let Some((channel, gid)) = self.voice.as_ref().map(|v| (v.channel, v.guild)) else { return out };
        let me = self.store.me_id();
        let ids = self.store.voice.get(&channel).cloned().unwrap_or_default();
        for id in ids.into_iter().filter(|i| Some(*i) != me) {
            if let Some(tex) = self.camera.remote_texture(ctx, id.0) {
                out.push(Video { key: format!("cam-{}", id.0), tex, label: self.overlay_name(gid, channel, id), live: false, speaking: self.is_speaking(id), streamer: None, vis: 1.0 });
            }
        }
        if let Some(tex) = self.camera_texture(ctx) {
            let speaking = me.is_some_and(|m| self.is_speaking(m));
            out.push(Video { key: "cam-me".into(), tex, label: crate::i18n::tr("You").to_string(), live: false, speaking, streamer: None, vis: 1.0 });
        }
        let streams: Vec<(Id, Option<egui::TextureHandle>)> = self.watching.iter().map(|w| (w.streamer, w.frame.clone())).collect();
        for (streamer, frame) in streams {
            if let Some(tex) = frame {
                out.push(Video { key: format!("live-{}", streamer.0), tex, label: self.overlay_name(gid, channel, streamer), live: true, speaking: false, streamer: Some(streamer.0), vis: 1.0 });
            }
        }
        out
    }
}

/// A dragged position: "x,y" as fractions of the screen.
fn parse_pos(text: &str) -> Option<(f32, f32)> {
    let (x, y) = text.split_once(',')?;
    let (x, y) = (x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?);
    (x.is_finite() && y.is_finite()).then(|| (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)))
}

/// Everything the overlay draws from, hashed: it redraws when this changes.
fn fingerprint(input: &Input, rows: &[Row], unlocked: bool) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    let l = &input.look;
    (l.right, l.bottom, l.opacity.to_bits(), l.scale.to_bits(), l.small, l.names, l.accent.to_array(), &l.lock_name, l.notices).hash(&mut h);
    (&input.game, &input.channel, input.controls, input.popups_here, unlocked).hash(&mut h);
    for q in &input.quests {
        (&q.name, (q.progress * 1000.0) as i32).hash(&mut h);
    }
    for r in rows {
        let m = &r.m;
        (m.id, &m.name, &m.avatar, &m.avatar_gif, &m.deco, m.speaking, m.muted, m.deafened, m.streaming, m.watching, r.left.is_some()).hash(&mut h);
    }
    for v in &input.videos {
        (&v.key, &v.label, v.live, v.speaking).hash(&mut h);
    }
    if let Ok(q) = POPUPS.lock() {
        q.len().hash(&mut h);
        q.back().map(|p| p.2).hash(&mut h);
    }
    h.finish()
}

// ---- the overlay's own windows ----------------------------------------------

/// One frame of the overlay's window (on its own schedule).
fn overlay_ui(ctx: &egui::Context) {
    let Ok(mut sh) = SHARED.lock() else { return };
    let now = Instant::now();
    let unlocked = UNLOCKED.load(Relaxed);
    let input = sh.input.clone();
    let appear = sh.shown_at.map_or(1.0, |t| ease(t.elapsed().as_secs_f32() / EASE));
    let hint = sh.hint_until.map_or(0.0, |u| {
        let left = u.saturating_duration_since(now).as_secs_f32();
        ease(left / 0.4).min(ease((HINT.as_secs_f32() - left) / EASE))
    });
    let hint_next = sh.hint_until.map(|u| u.saturating_duration_since(now).as_secs_f32() - 0.4).filter(|t| *t > 0.0);
    let rows: Vec<(Member, f32)> = sh
        .rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let vin = ease((r.joined.elapsed().as_secs_f32() - i as f32 * 0.035) / EASE);
            let vout = r.left.map_or(1.0, |l| 1.0 - ease(l.elapsed().as_secs_f32() / EASE));
            (r.m.clone(), vin.min(vout))
        })
        .collect();
    let mut videos = input.videos.clone();
    for v in &mut videos {
        v.vis = sh.videos_seen.get(&v.key).map_or(1.0, |t| ease(t.elapsed().as_secs_f32() / EASE));
    }
    let popups = if input.popups_here { popup_ages() } else { Vec::new() };
    let view = View {
        look: &input.look,
        appear,
        unlocked,
        hint,
        game: input.game.clone(),
        quests: &input.quests,
        channel: input.channel.clone(),
        rows,
        videos,
        controls: input.controls,
        popups,
    };
    let mut actions = Vec::new();
    let mut out = Drawn::default();
    egui::CentralPanel::default().frame(egui::Frame::none()).show(ctx, |ui| out = draw(ui, &view, &mut actions));

    // The window's place on screen (it may be mid-drag).
    let ppp = ctx.pixels_per_point();
    let outer = ctx.input(|i| i.viewport().outer_rect).map(|r| r.min);
    let origin = sh.dragged_to.or(outer).unwrap_or(Pos2::ZERO);
    if let Ok(mut h) = HOT.lock() {
        *h = out.hot.iter().map(|r| [(origin.x + r.left()) * ppp, (origin.y + r.top()) * ppp, (origin.x + r.right()) * ppp, (origin.y + r.bottom()) * ppp]).collect();
    }
    let mut wake_app = false;
    for a in actions {
        match a {
            Action::DragStart => {
                if let (Some(c), Some(o)) = (cursor_pos(), outer) {
                    sh.drag = Some((c, o));
                    sh.dragged_to = Some(o);
                    DRAGGING.store(true, Relaxed);
                }
            }
            Action::DragMove => {
                if let (Some((c0, o)), Some(c)) = (sh.drag, cursor_pos()) {
                    let to = o + vec2((c.0 - c0.0) as f32, (c.1 - c0.1) as f32) / ppp;
                    sh.dragged_to = Some(to);
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(to));
                }
            }
            Action::DragEnd => {
                DRAGGING.store(false, Relaxed);
                if sh.drag.take().is_some() {
                    let pieces = out.hot.iter().copied().reduce(|a, b| a.union(b));
                    if let Some(p) = pieces {
                        sh.actions.push(Action::Place(p.translate(origin.to_vec2())));
                        wake_app = true;
                    }
                }
                sh.dragged_to = None;
            }
            other => {
                sh.actions.push(other);
                wake_app = true;
            }
        }
    }
    drop(sh);
    if wake_app {
        ctx.request_repaint_of(ViewportId::ROOT);
    }
    // Only while something moves: otherwise when the next thing will (the
    // game's minutes, a pop-up leaving, the hint going), or never.
    let next = [Some(out.next), hint_next].into_iter().flatten().fold(f32::MAX, f32::min);
    if out.animating {
        ctx.request_repaint();
    } else if out.pending {
        ctx.request_repaint_after(Duration::from_millis(150));
    } else if next < 3600.0 {
        ctx.request_repaint_after(Duration::from_secs_f32(next.max(0.016)));
    }
}

/// One frame of the notifications' own window.
fn notices_ui(ctx: &egui::Context) {
    let Some(look) = SHARED.lock().ok().map(|sh| sh.input.look.clone()) else { return };
    let Some((right, bottom)) = look.notices else { return };
    let popups = popup_ages();
    let look = Look { right, bottom, ..look };
    let s = look.scale;
    let pt = Painter { look: &look, s, g: 1.0, pending: Cell::new(false), unlocked: false, hint: 0.0 };
    let mut animating = false;
    let mut next = f32::MAX;
    egui::CentralPanel::default().frame(egui::Frame::none()).show(ctx, |ui| {
        let full = ui.max_rect();
        let p = ui.painter().clone();
        p.rect_filled(full.expand(2.0), 0.0, KEY);
        let width = (320.0 * s).min(full.width());
        let left = if right { full.right() - width } else { full.left() };
        let heights: Vec<f32> = popups.iter().map(|(_, _, age)| popup_height(s, *age)).collect();
        let total: f32 = heights.iter().sum();
        let mut y = if bottom { full.bottom() - total } else { full.top() };
        for ((t, b, age), h) in popups.iter().zip(&heights) {
            draw_popup(&p, &pt, Rect::from_min_size(pos2(left, y), vec2(width, *h)), t, b, *age);
            let (a, n) = popup_timing(*age);
            animating |= a;
            next = next.min(n);
            y += h;
        }
    });
    if popups.is_empty() {
        // All gone: the app closes this window.
        ctx.request_repaint_of(ViewportId::ROOT);
    } else if animating {
        ctx.request_repaint();
    } else {
        ctx.request_repaint_after(Duration::from_secs_f32(next.clamp(0.016, 10.0)));
    }
}

fn popup_ages() -> Vec<(String, String, f32)> {
    POPUPS.lock().map(|q| q.iter().map(|(t, b, at)| (t.clone(), b.clone(), at.elapsed().as_secs_f32())).collect()).unwrap_or_default()
}

/// A pop-up at `age`: (sliding in or out now, seconds until it next starts to).
fn popup_timing(age: f32) -> (bool, f32) {
    let out_at = POPUP.as_secs_f32() - 0.45;
    if age < 0.3 || age >= out_at {
        (true, 0.0)
    } else {
        (false, out_at - age)
    }
}

fn popup_height(s: f32, age: f32) -> f32 {
    let out = ((POPUP.as_secs_f32() - age) / 0.45).clamp(0.0, 1.0);
    (54.0 * s + 6.0 * s) * ease(out)
}

// ---- dev samples (CRUXY_DEV_VIEW=overlay, test builds only) ------------

fn dev_members() -> Vec<Member> {
    let t = chrono::Utc::now().timestamp_millis() / 1200;
    let m = |id: u64, name: &str, c: Color32, speaking: bool, muted: bool, deafened: bool, streaming: bool| Member {
        id,
        name: name.into(),
        avatar: String::new(),
        avatar_gif: None,
        deco: None,
        color: c,
        speaking,
        muted,
        deafened,
        streaming,
        watching: false,
    };
    vec![
        m(1, "You", Color32::from_rgb(0x9d, 0x5c, 0xff), t % 3 == 0, false, false, false),
        m(2, "Nova", Color32::from_rgb(0x58, 0x65, 0xf2), t % 2 == 1, false, false, true),
        m(3, "Kai", Color32::from_rgb(0x23, 0xa5, 0x5a), false, true, false, false),
        m(4, "Zed with a really long display name", Color32::from_rgb(0xeb, 0x45, 0x9e), false, false, true, false),
    ]
}

fn dev_video(ctx: &egui::Context) -> Video {
    thread_local! {
        static TEX: std::cell::RefCell<Option<egui::TextureHandle>> = const { std::cell::RefCell::new(None) };
    }
    let tex = TEX.with(|t| {
        t.borrow_mut()
            .get_or_insert_with(|| {
                let (w, h) = (320usize, 180usize);
                let mut img = egui::ColorImage::new([w, h], Color32::BLACK);
                for y in 0..h {
                    for x in 0..w {
                        let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
                        img.pixels[y * w + x] = Color32::from_rgb((40.0 + 120.0 * fx) as u8, (30.0 + 60.0 * fy) as u8, (120.0 + 100.0 * (1.0 - fx)) as u8);
                    }
                }
                ctx.load_texture("cruxy-overlay-dev-video", img, egui::TextureOptions::LINEAR)
            })
            .clone()
    });
    Video { key: "dev".into(), tex, label: "Nova".into(), live: true, speaking: false, streamer: None, vis: 1.0 }
}

// ---- drawing --------------------------------------------------------------

/// What one frame of the overlay shows.
struct View<'a> {
    look: &'a Look,
    /// The overlay easing in (0..1).
    appear: f32,
    unlocked: bool,
    /// The "… to unlock" hint's visibility.
    hint: f32,
    game: Option<(String, i64)>,
    quests: &'a [QuestLine],
    channel: Option<String>,
    rows: Vec<(Member, f32)>,
    videos: Vec<Video>,
    controls: Option<Controls>,
    popups: Vec<(String, String, f32)>,
}

/// What drawing a frame found out.
#[derive(Default)]
struct Drawn {
    /// Something is moving: draw the next frame too.
    animating: bool,
    /// Seconds until something changes by itself.
    next: f32,
    /// A picture is still loading.
    pending: bool,
    /// Where something was drawn (window points).
    hot: Vec<Rect>,
}

/// A piece of the overlay, stacked from the corner.
enum Block<'a> {
    Hint,
    Game,
    Controls(&'a Controls),
    Channel(&'a str),
    Row(&'a Member, f32),
    Video(&'a Video),
    Popup(&'a str, &'a str, f32),
}

struct Painter<'a> {
    look: &'a Look,
    s: f32,
    /// Everything's alpha (the overlay easing in).
    g: f32,
    pending: Cell<bool>,
    unlocked: bool,
    /// The "… to unlock" hint's visibility.
    hint: f32,
}

impl Painter<'_> {
    fn font(&self, size: f32) -> FontId {
        FontId::proportional(size * self.s)
    }
    fn bold(&self, size: f32) -> FontId {
        FontId::new(size * self.s, egui::FontFamily::Name(crate::style::BOLD.into()))
    }
    /// The cards' dark fill at the plugin's opacity (over the see-through
    /// key colour it shows as a solid dark grey).
    fn glass(&self, a: f32) -> Color32 {
        Color32::from_rgba_unmultiplied(24, 25, 29, (self.look.opacity.max(0.6) * a.min(1.0) * self.g * 255.0) as u8)
    }
    fn fade(&self, c: Color32, a: f32) -> Color32 {
        c.gamma_multiply(a * self.g)
    }
    /// Paints a picture, noting one that's still loading.
    fn image(&self, ui: &egui::Ui, uri: &str, rect: Rect, rounding: f32, tint: f32) {
        let img = egui::Image::new(uri.to_string()).rounding(rounding).tint(Color32::WHITE.gamma_multiply(tint * self.g));
        if matches!(img.load_for_size(ui.ctx(), rect.size()), Ok(egui::load::TexturePoll::Pending { .. })) {
            self.pending.set(true);
        }
        img.paint_at(ui, rect);
    }
}

/// `text` cut to `max` points wide with an ellipsis.
fn fit(p: &egui::Painter, text: &str, font: &FontId, max: f32) -> String {
    let width = |t: &str| p.layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE).size().x;
    if width(text) <= max {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let t: String = chars.iter().collect::<String>() + "…";
        if width(&t) <= max {
            return t;
        }
    }
    "…".into()
}

/// Text with a soft shadow (readable over any game).
fn shadow_text(p: &egui::Painter, pos: Pos2, anchor: Align2, text: &str, font: FontId, color: Color32) -> Rect {
    p.text(pos + vec2(0.0, 1.0), anchor, text, font.clone(), Color32::from_black_alpha((color.a() as f32 * 0.7) as u8));
    p.text(pos, anchor, text, font, color)
}

fn cover_uv(tex: egui::Vec2, frame: egui::Vec2) -> Rect {
    let (ta, fa) = (tex.x / tex.y.max(1.0), frame.x / frame.y.max(1.0));
    if ta > fa {
        let w = fa / ta;
        Rect::from_min_max(pos2((1.0 - w) / 2.0, 0.0), pos2((1.0 + w) / 2.0, 1.0))
    } else {
        let h = ta / fa;
        Rect::from_min_max(pos2(0.0, (1.0 - h) / 2.0), pos2(1.0, (1.0 + h) / 2.0))
    }
}

/// Draws the overlay.
fn draw(ui: &mut egui::Ui, v: &View, actions: &mut Vec<Action>) -> Drawn {
    let look = v.look;
    let s = look.scale;
    let pt = Painter { look, s, g: v.appear, pending: Cell::new(false), unlocked: v.unlocked, hint: v.hint };
    let full = ui.max_rect();
    let width = (300.0 * s).min(full.width());
    let mut animating = v.appear < 1.0 || (v.hint > 0.0 && v.hint < 1.0);
    let mut next = f32::MAX;

    let mut blocks: Vec<Block> = Vec::new();
    if v.hint > 0.0 || v.unlocked {
        blocks.push(Block::Hint);
    }
    if v.game.is_some() || !v.quests.is_empty() {
        blocks.push(Block::Game);
        if let Some((_, started)) = &v.game {
            // The next minute on the game's clock.
            let ms = (chrono::Utc::now().timestamp_millis() - started).max(0);
            next = next.min((60_000 - ms % 60_000) as f32 / 1000.0);
        }
    }
    if let (true, Some(c)) = (v.unlocked, &v.controls) {
        blocks.push(Block::Controls(c));
    }
    if let (true, Some(name)) = (v.unlocked, &v.channel) {
        blocks.push(Block::Channel(name));
    }
    for (m, vis) in &v.rows {
        animating |= *vis < 1.0;
        blocks.push(Block::Row(m, *vis));
    }
    for vid in &v.videos {
        animating |= vid.vis < 1.0;
        blocks.push(Block::Video(vid));
    }
    for (t, b, age) in &v.popups {
        let (a, n) = popup_timing(*age);
        animating |= a;
        next = next.min(n);
        blocks.push(Block::Popup(t, b, *age));
    }

    let gap = 6.0 * s;
    let row_h = if look.small { 30.0 } else { 38.0 } * s;
    let height = |b: &Block| -> f32 {
        match b {
            Block::Hint => 26.0 * s + gap,
            Block::Game => 30.0 * s + v.quests.len() as f32 * 26.0 * s + gap,
            Block::Controls(_) => 62.0 * s + gap,
            Block::Channel(_) => 20.0 * s,
            Block::Row(_, vis) => row_h * vis,
            Block::Video(vid) => (width * 9.0 / 16.0 + gap) * vid.vis,
            Block::Popup(_, _, age) => popup_height(s, *age),
        }
    };
    let total: f32 = blocks.iter().map(height).sum();
    let slide = (1.0 - v.appear) * 18.0 * s * if look.right { 1.0 } else { -1.0 };
    let left = if look.right { full.right() - width } else { full.left() } + slide;
    let top = if look.bottom { full.bottom() - total } else { full.top() };
    let p = ui.painter().clone();
    p.rect_filled(full.expand(2.0), 0.0, KEY);

    // Laid out first: unlocked, the call, the game and the videos drag the
    // overlay around (under the buttons, which still take their clicks).
    let mut y = top;
    let rects: Vec<Rect> = blocks
        .iter()
        .map(|b| {
            let r = Rect::from_min_size(pos2(left, y), vec2(width, height(b)));
            y += r.height();
            r
        })
        .collect();
    if v.unlocked {
        let handle = blocks
            .iter()
            .zip(&rects)
            .filter(|(b, _)| matches!(b, Block::Game | Block::Channel(_) | Block::Row(..) | Block::Video(_)))
            .map(|(_, r)| *r)
            .reduce(|a, b| a.union(b));
        if let Some(handle) = handle {
            let resp = ui.interact(handle, egui::Id::new("ov_drag"), Sense::drag());
            if resp.drag_started() {
                actions.push(Action::DragStart);
            }
            if resp.dragged() {
                actions.push(Action::DragMove);
            }
            if resp.drag_stopped() {
                actions.push(Action::DragEnd);
            }
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(if resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
            }
        }
    }

    let mut hot = Vec::new();
    for (b, r) in blocks.iter().zip(rects) {
        let drawn = match b {
            Block::Hint => Some(draw_hint(ui, &pt, r, actions)),
            Block::Game => Some(draw_game(&p, &pt, r, v.game.as_ref(), v.quests)),
            Block::Controls(c) => {
                draw_controls(ui, &pt, r, c, actions);
                Some(r.shrink2(vec2(0.0, 2.0)))
            }
            Block::Channel(name) => {
                let x = if look.right { r.right() } else { r.left() + 2.0 * s };
                let anchor = if look.right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER };
                shadow_text(&p, pos2(x, r.center().y), anchor, &name.to_uppercase(), pt.bold(11.0), pt.fade(Color32::from_gray(220), 1.0));
                None
            }
            Block::Row(m, vis) => draw_row(ui, &pt, r, m, *vis, actions),
            Block::Video(vid) => draw_video(ui, &pt, r, vid, actions),
            Block::Popup(t, body, age) => Some(draw_popup(&p, &pt, r, t, body, *age)),
        };
        hot.extend(drawn);
    }
    Drawn { animating, next, pending: pt.pending.get(), hot }
}

fn draw_hint(ui: &mut egui::Ui, pt: &Painter, r: Rect, actions: &mut Vec<Action>) -> Rect {
    let s = pt.s;
    let unlocked = pt.unlocked;
    let a = if unlocked { 1.0 } else { pt.hint };
    let key = &pt.look.lock_name;
    let text = if unlocked {
        crate::i18n::trf("Overlay unlocked · drag to move · {key} to lock", &[("key", key)])
    } else {
        crate::i18n::trf("{key} to unlock the overlay", &[("key", key)])
    };
    let p = ui.painter().clone();
    let font = pt.font(12.0);
    let w = p.layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE).size().x + 22.0 * s;
    let x = if pt.look.right { r.right() - w } else { r.left() };
    let pill = Rect::from_min_size(pos2(x, r.top()), vec2(w, 24.0 * s));
    p.rect(pill, pill.height() / 2.0, pt.glass(a), Stroke::new(1.0_f32, pt.fade(pt.look.accent, a * if unlocked { 0.9 } else { 0.4 })));
    p.text(pill.center(), Align2::CENTER_CENTER, text, font, pt.fade(Color32::WHITE, a));
    if unlocked && ui.interact(pill, egui::Id::new("ov_lock"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        actions.push(Action::Lock);
    }
    pill
}

fn draw_game(p: &egui::Painter, pt: &Painter, r: Rect, game: Option<&(String, i64)>, quests: &[QuestLine]) -> Rect {
    let s = pt.s;
    let mut y = r.top();
    let mut drawn = Rect::NOTHING;
    if let Some((name, started)) = game {
        let mins = (chrono::Utc::now().timestamp_millis() - started).max(0) / 60_000;
        let elapsed = if mins >= 60 { format!("{}h {}m", mins / 60, mins % 60) } else { format!("{mins}m") };
        let name = fit(p, name, &pt.bold(13.0), 180.0 * s);
        let nw = p.layout_no_wrap(name.clone(), pt.bold(13.0), Color32::WHITE).size().x;
        let ew = p.layout_no_wrap(elapsed.clone(), pt.font(12.0), Color32::WHITE).size().x;
        let w = 30.0 * s + nw + 8.0 * s + ew + 12.0 * s;
        let x = if pt.look.right { r.right() - w } else { r.left() };
        let pill = Rect::from_min_size(pos2(x, y), vec2(w, 26.0 * s));
        p.rect_filled(pill, pill.height() / 2.0, pt.glass(1.0));
        p.circle_filled(pos2(pill.left() + 15.0 * s, pill.center().y), 4.5 * s, pt.fade(SPEAKING, 1.0));
        p.text(pos2(pill.left() + 26.0 * s, pill.center().y), Align2::LEFT_CENTER, &name, pt.bold(13.0), pt.fade(Color32::WHITE, 1.0));
        p.text(pos2(pill.left() + 26.0 * s + nw + 8.0 * s, pill.center().y), Align2::LEFT_CENTER, &elapsed, pt.font(12.0), pt.fade(Color32::from_gray(170), 1.0));
        drawn = drawn.union(pill);
        y += 30.0 * s;
    }
    for q in quests {
        let w = 220.0 * s;
        let x = if pt.look.right { r.right() - w } else { r.left() };
        let pill = Rect::from_min_size(pos2(x, y), vec2(w, 22.0 * s));
        p.rect_filled(pill, 8.0 * s, pt.glass(1.0));
        let label = fit(p, &format!("{} · {:.0}%", q.name, q.progress * 100.0), &pt.font(11.0), w - 20.0 * s);
        p.text(pos2(pill.left() + 10.0 * s, pill.top() + 8.0 * s), Align2::LEFT_CENTER, label, pt.font(11.0), pt.fade(Color32::from_gray(225), 1.0));
        let track = Rect::from_min_max(pos2(pill.left() + 10.0 * s, pill.bottom() - 6.0 * s), pos2(pill.right() - 10.0 * s, pill.bottom() - 3.5 * s));
        p.rect_filled(track, 2.0, pt.fade(Color32::from_white_alpha(45), 1.0));
        p.rect_filled(Rect::from_min_max(track.min, pos2(track.left() + track.width() * q.progress.clamp(0.0, 1.0), track.bottom())), 2.0, pt.fade(pt.look.accent, 1.0));
        drawn = drawn.union(pill);
        y += 26.0 * s;
    }
    drawn
}

/// A round overlay button with a hover glow; true when clicked.
fn round_button(ui: &mut egui::Ui, pt: &Painter, center: Pos2, glyph: &str, label: &str, fill: Color32, fg: Color32, id: &str) -> bool {
    let s = pt.s;
    let rect = Rect::from_center_size(center, vec2(40.0 * s, 40.0 * s));
    let resp = ui.interact(rect, egui::Id::new(("ov_btn", id)), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(egui::Id::new(("ov_btn_h", id)), resp.hovered(), 0.12);
    let p = ui.painter();
    p.circle_filled(center, 20.0 * s * (1.0 + 0.06 * hover), fill.lerp_to_gamma(Color32::WHITE, 0.12 * hover));
    p.text(center, Align2::CENTER_CENTER, glyph, icon_font(17.0 * s), fg);
    shadow_text(p, center + vec2(0.0, 30.0 * s), Align2::CENTER_CENTER, label, pt.font(10.5), pt.fade(Color32::from_gray(220), 1.0));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn draw_controls(ui: &mut egui::Ui, pt: &Painter, r: Rect, c: &Controls, actions: &mut Vec<Action>) {
    let s = pt.s;
    let dark = pt.glass(1.2);
    let white = Color32::WHITE;
    let step = 54.0 * s;
    let n = 5.0;
    let x0 = if pt.look.right { r.right() - step * n + step / 2.0 } else { r.left() + step / 2.0 - 4.0 * s };
    let cy = r.top() + 22.0 * s;
    let at = |i: f32| pos2(x0 + step * i, cy);
    let red = |on: bool| if on { DANGER } else { dark };
    if round_button(ui, pt, at(0.0), MIC, if c.muted { "Unmute" } else { "Mute" }, red(c.muted), white, "mute") {
        actions.push(Action::Mute);
    }
    if round_button(ui, pt, at(1.0), HEADPHONES, if c.deafened { "Undeafen" } else { "Deafen" }, red(c.deafened), white, "deaf") {
        actions.push(Action::Deafen);
    }
    let (cam_fill, cam_fg) = if c.camera { (white, Color32::from_rgb(20, 20, 24)) } else { (dark, white) };
    if round_button(ui, pt, at(2.0), VIDEO, if c.camera { "Stop Video" } else { "Camera" }, cam_fill, cam_fg, "cam") {
        actions.push(Action::Camera);
    }
    let live_fill = if c.live { pt.look.accent } else if c.can_live { dark } else { dark.gamma_multiply(0.5) };
    if round_button(ui, pt, at(3.0), SCREEN, if c.live { "Stop Stream" } else { "Go Live" }, live_fill, if c.live || c.can_live { white } else { Color32::from_gray(120) }, "live") {
        if c.live {
            actions.push(Action::StopGoLive);
        } else if c.can_live {
            actions.push(Action::GoLive);
        }
    }
    if round_button(ui, pt, at(4.0), HANG_UP, "Leave", DANGER, white, "leave") {
        actions.push(Action::Leave);
    }
}

/// One person in the call; where it was drawn.
fn draw_row(ui: &mut egui::Ui, pt: &Painter, r: Rect, m: &Member, vis: f32, actions: &mut Vec<Action>) -> Option<Rect> {
    let s = pt.s;
    if vis <= 0.01 {
        return None;
    }
    let small = pt.look.small;
    let a = vis;
    let talk = ui.ctx().animate_bool_with_time(egui::Id::new(("ov_talk", m.id)), m.speaking, 0.14);
    let base = if small { 11.0 } else { 15.0 } * s;
    let rad = base * (1.0 + 0.05 * talk);
    // Slides in from the side it's anchored to.
    let slide = (1.0 - vis) * 16.0 * s * if pt.look.right { 1.0 } else { -1.0 };
    let cy = r.center().y;
    let cx = if pt.look.right { r.right() - base - 2.0 * s } else { r.left() + base + 2.0 * s } + slide;
    let c = pos2(cx, cy);
    let p = ui.painter().clone();
    let avatar = Rect::from_center_size(c, vec2(rad * 2.0, rad * 2.0));
    let mut drawn = avatar.expand(avatar.width() * 0.1);

    // The name pill beside the avatar (Display names: always, only while
    // talking, or never; a LIVE badge stays either way).
    let name_a = match pt.look.names {
        Names::Always => 1.0,
        Names::Speaking => talk,
        Names::Never => 0.0,
    };
    let name_font = if m.speaking { pt.bold(if small { 12.0 } else { 13.0 }) } else { pt.font(if small { 12.0 } else { 13.0 }) };
    let pill_h = if small { 18.0 } else { 22.0 } * s;
    let name = if name_a > 0.01 { fit(&p, &m.name, &name_font, 170.0 * s) } else { String::new() };
    let tw = if name.is_empty() { 0.0 } else { p.layout_no_wrap(name.clone(), name_font.clone(), Color32::WHITE).size().x + 18.0 * s };
    let live_w = if m.streaming { 36.0 * s } else { 0.0 };
    let pw = tw + live_w + if tw == 0.0 && m.streaming { 2.0 * s } else { 0.0 };
    if pw > 0.0 {
        let px = if pt.look.right { c.x - base - 7.0 * s - pw } else { c.x + base + 7.0 * s };
        let pill = Rect::from_min_size(pos2(px, cy - pill_h / 2.0), vec2(pw, pill_h));
        if tw > 0.0 {
            p.rect_filled(pill, pill.height() / 2.0, pt.glass(a * name_a * (0.75 + 0.25 * talk)));
            let text_col = Color32::from_gray(200).lerp_to_gamma(Color32::WHITE, talk);
            p.text(pos2(pill.left() + 9.0 * s, cy), Align2::LEFT_CENTER, &name, name_font, pt.fade(text_col, a * name_a));
        }
        if m.streaming {
            let badge = Rect::from_min_size(pos2(pill.right() - live_w + 2.0 * s, cy - 7.5 * s), vec2(live_w - 8.0 * s, 15.0 * s));
            let resp = ui.interact(badge.expand(3.0), egui::Id::new(("ov_live", m.id)), Sense::click());
            let fill = if m.watching { pt.look.accent } else { LIVE };
            p.rect_filled(badge, 4.0 * s, pt.fade(fill, a));
            p.text(badge.center(), Align2::CENTER_CENTER, "LIVE", pt.bold(9.5), pt.fade(Color32::WHITE, a));
            if pt.unlocked && resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                actions.push(if m.watching { Action::StopWatch(m.id) } else { Action::Watch(m.id) });
            }
        }
        drawn = drawn.union(pill);
    }

    // The avatar: its colour and initial until the picture loads. An
    // animated one moves only while they talk.
    p.circle_filled(c, rad, pt.fade(m.color, a));
    let initial = m.name.chars().next().map(|ch| ch.to_uppercase().to_string()).unwrap_or_default();
    p.text(c, Align2::CENTER_CENTER, initial, pt.bold(if small { 10.0 } else { 12.0 }), pt.fade(Color32::WHITE, a));
    let uri = match (&m.avatar_gif, m.speaking) {
        (Some(gif), true) => crate::ui::anim(gif),
        _ => m.avatar.clone(),
    };
    if !uri.is_empty() {
        pt.image(ui, &uri, avatar, rad, a);
    }
    let p = ui.painter();
    if talk > 0.01 {
        p.circle_stroke(c, rad + 2.5 * s, Stroke::new(if small { 2.0 } else { 2.5 } * s, pt.fade(SPEAKING, a * talk)));
    }
    // Their avatar decoration, around it (moving while they talk).
    if let Some(asset) = &m.deco {
        pt.image(ui, &crate::ui::decoration_asset_uri(asset, m.speaking), avatar.expand(avatar.width() * 0.1), 0.0, a);
    }
    if m.muted || m.deafened {
        let b = c + vec2(rad * 0.72, rad * 0.72);
        let br = if small { 6.0 } else { 7.5 } * s;
        let p = ui.painter();
        p.circle_filled(b, br, pt.fade(Color32::from_rgb(16, 17, 20), a));
        p.circle_filled(b, br - 1.0 * s, pt.fade(DANGER, a));
        let glyph = if m.deafened { crate::style::icon::DEAFENED } else { crate::style::icon::MIC_OFF };
        p.text(b, Align2::CENTER_CENTER, glyph, icon_font(br * 1.15), pt.fade(Color32::WHITE, a));
    }
    Some(drawn)
}

fn draw_video(ui: &mut egui::Ui, pt: &Painter, r: Rect, vid: &Video, actions: &mut Vec<Action>) -> Option<Rect> {
    let s = pt.s;
    let a = vid.vis;
    if a <= 0.01 {
        return None;
    }
    let h = r.width() * 9.0 / 16.0;
    // Eases in: a touch smaller and see-through at first.
    let full = Rect::from_min_size(r.min, vec2(r.width(), h));
    let tile = Rect::from_center_size(full.center(), full.size() * (0.92 + 0.08 * a));
    let round = 10.0 * s;
    let p = ui.painter().clone();
    p.rect_filled(tile, round, pt.glass(a));
    let uv = cover_uv(vid.tex.size_vec2(), tile.size());
    egui::Image::from_texture(egui::load::SizedTexture::new(vid.tex.id(), vid.tex.size_vec2()))
        .uv(uv)
        .rounding(round)
        .tint(Color32::WHITE.gamma_multiply(a * pt.g))
        .paint_at(ui, tile);
    let talk = ui.ctx().animate_bool_with_time(egui::Id::new(("ov_vid_talk", vid.key.as_str())), vid.speaking, 0.14);
    let border = Color32::from_white_alpha(28).lerp_to_gamma(SPEAKING, talk);
    p.rect_stroke(tile, round, Stroke::new(1.0 + 1.5 * talk, pt.fade(border, a)));
    // The name, bottom left; LIVE, top left.
    let font = pt.font(11.5);
    let label = fit(&p, &vid.label, &font, tile.width() - 30.0 * s);
    let lw = p.layout_no_wrap(label.clone(), font.clone(), Color32::WHITE).size().x + 14.0 * s;
    let lp = Rect::from_min_size(pos2(tile.left() + 6.0 * s, tile.bottom() - 26.0 * s), vec2(lw, 20.0 * s));
    p.rect_filled(lp, 10.0 * s, pt.glass(a * 1.1));
    p.text(lp.center(), Align2::CENTER_CENTER, label, font, pt.fade(Color32::WHITE, a));
    if vid.live {
        let b = Rect::from_min_size(tile.left_top() + vec2(6.0 * s, 6.0 * s), vec2(34.0 * s, 16.0 * s));
        p.rect_filled(b, 4.0 * s, pt.fade(LIVE, a));
        p.text(b.center(), Align2::CENTER_CENTER, "LIVE", pt.bold(9.5), pt.fade(Color32::WHITE, a));
        // Unlocked: × closes the stream.
        if let (true, Some(streamer)) = (pt.unlocked, vid.streamer) {
            let x = Rect::from_center_size(tile.right_top() + vec2(-16.0 * s, 16.0 * s), vec2(22.0 * s, 22.0 * s));
            let resp = ui.interact(x, egui::Id::new(("ov_vid_close", vid.key.as_str())), Sense::click());
            let p = ui.painter();
            p.circle_filled(x.center(), 11.0 * s, pt.glass(1.3));
            p.text(x.center(), Align2::CENTER_CENTER, "×", pt.bold(14.0), Color32::WHITE);
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                actions.push(Action::StopWatch(streamer));
            }
        }
    }
    Some(tile)
}

fn draw_popup(p: &egui::Painter, pt: &Painter, r: Rect, title: &str, body: &str, age: f32) -> Rect {
    let s = pt.s;
    let tin = ease(age / 0.3);
    let tout = ease(((POPUP.as_secs_f32() - age) / 0.45).clamp(0.0, 1.0));
    let a = tin.min(tout);
    let slide = (1.0 - tin) * 26.0 * s * if pt.look.right { 1.0 } else { -1.0 };
    let card = Rect::from_min_size(pos2(r.left() + slide, r.top()), vec2(r.width(), 54.0 * s));
    if a <= 0.01 {
        return card;
    }
    p.rect(card, 10.0 * s, pt.glass(a * 1.15), Stroke::new(1.0_f32, pt.fade(Color32::from_white_alpha(22), a)));
    p.rect_filled(Rect::from_min_size(card.min + vec2(0.0, 10.0 * s), vec2(3.0 * s, card.height() - 20.0 * s)), 2.0, pt.fade(pt.look.accent, a));
    let w = card.width() - 24.0 * s;
    p.text(pos2(card.left() + 12.0 * s, card.top() + 17.0 * s), Align2::LEFT_CENTER, fit(p, title, &pt.bold(12.5), w), pt.bold(12.5), pt.fade(Color32::WHITE, a));
    p.text(pos2(card.left() + 12.0 * s, card.top() + 36.0 * s), Align2::LEFT_CENTER, fit(p, body, &pt.font(12.0), w), pt.font(12.0), pt.fade(Color32::from_gray(200), a));
    card
}

// ---- the window -----------------------------------------------------------

/// The pointer's position on screen (physical pixels).
#[cfg(windows)]
fn cursor_pos() -> Option<(i32, i32)> {
    let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    // SAFETY: a plain query into a local.
    (unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p) } != 0).then_some((p.x, p.y))
}

#[cfg(not(windows))]
fn cursor_pos() -> Option<(i32, i32)> {
    None
}

/// The window in front (the game, while the overlay is up).
#[cfg(windows)]
fn foreground_hwnd() -> u64 {
    // SAFETY: a plain query.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as u64 }
}

#[cfg(not(windows))]
fn foreground_hwnd() -> u64 {
    0
}

/// The screen (points) the window in front is on: all of it, as a game
/// covers the taskbar too.
fn screen_area(ppp: f32) -> Rect {
    match monitor_rect() {
        Some(r) => Rect::from_min_max(pos2(r[0] as f32 / ppp, r[1] as f32 / ppp), pos2(r[2] as f32 / ppp, r[3] as f32 / ppp)),
        None => Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0) / ppp),
    }
}

#[cfg(windows)]
fn monitor_rect() -> Option<[i32; 4]> {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: plain queries with a correctly sized MONITORINFO.
    unsafe {
        let m = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(m, &mut info) == 0 {
            return None;
        }
        let r = info.rcMonitor;
        Some([r.left, r.top, r.right, r.bottom])
    }
}

#[cfg(not(windows))]
fn monitor_rect() -> Option<[i32; 4]> {
    None
}

/// Keeps an overlay window as it must be (called by the thread): never
/// focused or in Alt + Tab, layered with the key colour see-through, clicks
/// going through it (`click_through`) or not, and on top (`top`). The style
/// is handled here, not by winit, which drops the layered style whenever it
/// switches click-through (the window would flash black). Returns what it
/// styled, for the next call.
#[cfg(windows)]
fn style_window(title: &str, last: Option<(isize, bool)>, click_through: bool, top: bool) -> Option<(isize, bool)> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetWindowLongPtrW, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_TOPMOST, LWA_COLORKEY, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };
    let wide: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
    // SAFETY: the window is looked up by its title and only restyled / reordered.
    unsafe {
        let h = FindWindowW(std::ptr::null(), wide.as_ptr());
        if h.is_null() {
            return None;
        }
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let mut want = ex | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED) as isize;
        if click_through {
            want |= WS_EX_TRANSPARENT as isize;
        } else {
            want &= !(WS_EX_TRANSPARENT as isize);
        }
        let new_window = last.map(|l| l.0) != Some(h as isize);
        if want != ex {
            SetWindowLongPtrW(h, GWL_EXSTYLE, want);
        }
        if new_window || ex & WS_EX_LAYERED as isize == 0 {
            SetLayeredWindowAttributes(h, KEY_REF, 255, LWA_COLORKEY);
        }
        if top || new_window {
            SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
        }
        Some((h as isize, click_through))
    }
}

/// Tells a window the pointer is at `screen` (pixels), as if it had moved there.
#[cfg(windows)]
fn pointer_moved(h: isize, screen: (i32, i32)) {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_MOUSEMOVE};
    let mut p = POINT { x: screen.0, y: screen.1 };
    // SAFETY: a window of this process, a local POINT, and a posted message.
    unsafe {
        if ScreenToClient(h as _, &mut p) != 0 {
            let lparam = ((p.y as u32 & 0xffff) << 16 | (p.x as u32 & 0xffff)) as isize;
            PostMessageW(h as _, WM_MOUSEMOVE, 0, lparam);
        }
    }
}

#[cfg(not(windows))]
fn pointer_moved(_: isize, _: (i32, i32)) {}

#[cfg(not(windows))]
fn style_window(_: &str, _: Option<(isize, bool)>, _: bool, _: bool) -> Option<(isize, bool)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_keys_pack_and_read_back() {
        let keys = vec![VK_CONTROL, VK_SHIFT, 0x4f];
        assert_eq!(unpack(pack(&keys)), keys);
        assert_eq!(unpack(LOCK_KEYS.load(Relaxed)), vec![VK_SHIFT, VK_OEM_3]);
        let mut s = PluginSettings::new(Vec::new(), Default::default());
        assert_eq!(lock_keys(&s), vec![VK_SHIFT, VK_OEM_3]);
        s.set("lockKey", keys_value(&keys));
        assert_eq!(lock_keys(&s), keys);
        assert_eq!(keys_name(&[VK_SHIFT, VK_OEM_3]), "Shift + `");
    }

    #[test]
    fn dragged_positions_read_back() {
        assert_eq!(parse_pos("0.25,0.9"), Some((0.25, 0.9)));
        assert_eq!(parse_pos(" 2 , -1 "), Some((1.0, 0.0)));
        assert_eq!(parse_pos(""), None);
        assert_eq!(parse_pos("NaN,0"), None);
    }
}
