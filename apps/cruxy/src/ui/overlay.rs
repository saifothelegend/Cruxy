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
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, ViewportBuilder, ViewportId};
use plugins::plugins::fx_plugins::GAME_OVERLAY_ID;
use plugins::{PluginSettings, SettingValue};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, Once};
use std::time::{Duration, Instant};

const TITLE: &str = "Cruxy overlay";
const NOTICES_TITLE: &str = "Cruxy notices";
/// The overlay's window covers the game's screen: its pieces each sit in
/// their own spot and the rest is see-through and click-through.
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
/// A piece of the overlay is being dragged: it keeps the clicks until it's dropped.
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
    /// Where each piece was dragged to ("x,y" fractions of the screen,
    /// the piece's corner nearest the screen's edges), by [`Piece`].
    places: [Option<(f32, f32)>; 3],
    /// How wide streams and cameras are (points, before `scale`; 0: the default).
    video_w: f32,
}

/// Streams' width when nothing else was picked (points, before scale).
const VIDEO_W: f32 = 300.0;
/// What a stream can be resized to.
const VIDEO_W_RANGE: std::ops::RangeInclusive<f32> = 200.0..=1280.0;

/// The overlay's pieces, each dragged on its own: the voice widget (with
/// the call's buttons and message pop-ups), the game & quests, the videos.
/// One that hasn't been dragged sits in the voice widget's corner with it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Piece {
    Voice = 0,
    Game = 1,
    Videos = 2,
}

const PIECES: [Piece; 3] = [Piece::Voice, Piece::Game, Piece::Videos];

/// The plugin settings that keep where each piece was dragged to.
pub const PLACE_KEYS: [&str; 3] = ["pos", "posGame", "posVideos"];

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

/// Where a video's newest picture comes from: the overlay pulls them itself,
/// as fast as they arrive, so a stream isn't held to the app's own pace (the
/// app's window, behind a game, wakes only every half second).
type Feed = Arc<dyn Fn() -> Option<voice::VideoFrame> + Send + Sync>;

/// How often the frame watcher looks for a new picture while videos show.
const VIDEO_POLL: Duration = Duration::from_millis(4);

/// The fastest the overlay animates (it covers the whole screen, and a
/// colour-keyed window costs a copy of all of it every frame): 60 a second,
/// not the display's 144.
const FRAME: Duration = Duration::from_millis(16);

/// The videos' feeds and the picture each last showed: the watcher thread
/// wakes the overlay the moment one has a newer picture, so a stream shows at
/// its own 30 or 60 fps and nothing redraws between its frames.
static FEEDS: Mutex<Vec<(Feed, u64)>> = Mutex::new(Vec::new());
static FEED_WATCH: Once = Once::new();

fn watch_feeds(ctx: &egui::Context) {
    let ctx = ctx.clone();
    FEED_WATCH.call_once(move || {
        let _ = std::thread::Builder::new().name("cruxy-overlay-frames".into()).spawn(move || loop {
            let (any, new) = match FEEDS.lock() {
                Ok(mut feeds) => {
                    let mut new = false;
                    for (feed, seen) in feeds.iter_mut() {
                        if let Some(seq) = feed().map(|f| f.seq).filter(|s| s != seen) {
                            *seen = seq;
                            new = true;
                        }
                    }
                    (!feeds.is_empty(), new)
                }
                Err(_) => (false, false),
            };
            if new {
                ctx.request_repaint_of(overlay_id());
            }
            std::thread::sleep(if any { VIDEO_POLL } else { Duration::from_millis(120) });
        });
    });
}

#[derive(Clone)]
struct Video {
    key: String,
    tex: egui::TextureHandle,
    feed: Option<Feed>,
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
    /// A piece starts moving, from where it is (window points).
    DragStart(Piece, Rect),
    DragMove(egui::Vec2),
    DragEnd,
    /// Dropped after a drag: where the piece goes from now on.
    Place(Piece, (f32, f32)),
    /// A stream's corner dragged: its new width (points, before scale).
    ResizeVideos(f32),
    ResizeEnd,
    /// Let go: the width streams keep from now on.
    VideoWidth(f32),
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
    /// The overlay's own textures for the videos it pulls (the frame number each shows).
    pulled: HashMap<String, (u64, Option<egui::TextureHandle>)>,
    shown_at: Option<Instant>,
    hint_until: Option<Instant>,
    /// Clicks, for the app.
    actions: Vec<Action>,
    /// The piece being dragged, and how far it has moved (points).
    drag: Option<(Piece, egui::Vec2)>,
    /// Places dropped here that the plugin's settings don't have yet.
    local: [Option<(f32, f32)>; 3],
    /// A stream width picked here that the plugin's settings don't have yet.
    local_video_w: Option<f32>,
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
            Some(entry) if dev => {
                let mut d = entry.settings.clone();
                d.set("when", SettingValue::Text("always".into()));
                d
            }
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
            // A sample message every 8 seconds, to see one come and go.
            static LAST: Mutex<Option<Instant>> = Mutex::new(None);
            if let Ok(mut last) = LAST.lock() {
                if last.is_none_or(|t| t.elapsed() >= Duration::from_secs(8)) {
                    *last = Some(Instant::now());
                    popup("Cruxy (#general, Test Server)", "This is how a message looks in the game overlay.");
                }
            }
            ctx.request_repaint_after(Duration::from_millis(500));
            ONCE.call_once(|| {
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
        let (right, bottom) = corner(&s.text("position"));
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
            places: PLACE_KEYS.map(|k| parse_pos(&s.text(k))),
            video_w: (s.number("videoWidth") as f32).clamp(*VIDEO_W_RANGE.start(), *VIDEO_W_RANGE.end()),
        };
        let game = s
            .bool("game")
            .then(|| game_in_front.as_ref().or(self.running_games.first()).map(|g| (g.name.clone(), g.started_ms)))
            .flatten()
            .or_else(|| dev.then(|| ("Test Game".to_string(), chrono::Utc::now().timestamp_millis() - 754_000)));
        let mut input = Input {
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
            // A stream just resized keeps its size until the settings have it.
            if let Some(w) = sh.local_video_w {
                if (input.look.video_w - w).abs() < 0.5 {
                    sh.local_video_w = None;
                } else {
                    input.look.video_w = w;
                }
            }
            // A piece just dropped stays put until the settings have it.
            for (i, local) in sh.local.iter_mut().enumerate() {
                if let Some(l) = *local {
                    if input.look.places[i] == Some(l) {
                        *local = None;
                    } else {
                        input.look.places[i] = Some(l);
                    }
                }
            }
            let fp = fingerprint(&input, &sh.rows, unlocked);
            // (New pictures wake it on their own: see `watch_feeds`.)
            let redraw = fp != sh.fingerprint;
            sh.fingerprint = fp;
            sh.input = input;
            (nothing, redraw, std::mem::take(&mut sh.actions))
        };

        // The window covers the screen the game is on; its pieces sit where
        // they were dragged to, or in the voice widget's corner.
        let ppp = ctx.pixels_per_point();
        let area = screen_area(ppp);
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
            static CAPPED: Once = Once::new();
            CAPPED.call_once(|| {
                eframe::cap_frame_rate(overlay_id(), 60);
                eframe::cap_frame_rate(notices_id(), 60);
            });
            ctx.show_viewport_deferred(overlay_id(), builder(TITLE, area.min, area.size()), |ctx, _| overlay_ui(ctx));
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

        self.overlay_actions(actions, game_in_front.map(|g| g.name));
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

    fn overlay_actions(&mut self, actions: Vec<Action>, game: Option<String>) {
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
                Action::Place(piece, (fx, fy)) => {
                    if let Some(i) = self.plugins.entries().iter().position(|e| e.meta.id == GAME_OVERLAY_ID) {
                        self.plugins.set_setting(i, PLACE_KEYS[piece as usize], SettingValue::Text(format!("{fx:.4},{fy:.4}")));
                    }
                }
                Action::VideoWidth(w) => {
                    if let Some(i) = self.plugins.entries().iter().position(|e| e.meta.id == GAME_OVERLAY_ID) {
                        self.plugins.set_setting(i, "videoWidth", SettingValue::Number(f64::from(w.round())));
                    }
                }
                Action::DragStart(..) | Action::DragMove(_) | Action::DragEnd | Action::ResizeVideos(_) | Action::ResizeEnd => {}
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
                let feed: Option<Feed> = self.camera.feeds().map(|f| Arc::new(move || f.latest(id.0)) as Feed);
            out.push(Video { key: format!("cam-{}", id.0), tex, feed, label: self.overlay_name(gid, channel, id), live: false, speaking: self.is_speaking(id), streamer: None, vis: 1.0 });
            }
        }
        if let Some(tex) = self.camera_texture(ctx) {
            let speaking = me.is_some_and(|m| self.is_speaking(m));
            let feed: Option<Feed> = self.camera.on.clone().map(|c| Arc::new(move || c.preview()) as Feed);
            out.push(Video { key: "cam-me".into(), tex, feed, label: crate::i18n::tr("You").to_string(), live: false, speaking, streamer: None, vis: 1.0 });
        }
        // A stream nobody has drawn yet still has a first picture waiting.
        for w in self.watching.iter_mut().filter(|w| w.frame.is_none()) {
            if let Some(f) = w.handle.as_ref().and_then(|h| h.latest_frame()) {
                crate::golive::upload(ctx, &mut w.frame, &format!("go-live-watch-{}", w.streamer), &f);
            }
        }
        let streams: Vec<(Id, Option<egui::TextureHandle>, Option<Feed>)> = self
            .watching
            .iter()
            .map(|w| (w.streamer, w.frame.clone(), w.handle.clone().map(|h| Arc::new(move || h.latest_frame()) as Feed)))
            .collect();
        for (streamer, frame, feed) in streams {
            if let Some(tex) = frame {
                out.push(Video { key: format!("live-{}", streamer.0), tex, feed, label: self.overlay_name(gid, channel, streamer), live: true, speaking: false, streamer: Some(streamer.0), vis: 1.0 });
            }
        }
        out
    }
}

/// Where a piece at `r` goes from now on: its corner nearest the screen's
/// edges, as fractions of `screen` (rounded the way the settings keep it).
fn place_of(r: Rect, screen: Rect) -> (f32, f32) {
    let right = r.center().x > screen.center().x;
    let bottom = r.center().y > screen.center().y;
    let p = pos2(if right { r.right() } else { r.left() }, if bottom { r.bottom() } else { r.top() });
    let f = |v: f32, lo: f32, len: f32| (((v - lo) / len.max(1.0)).clamp(0.0, 1.0) * 10_000.0).round() / 10_000.0;
    (f(p.x, screen.left(), screen.width()), f(p.y, screen.top(), screen.height()))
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
    l.places.map(|p| p.map(|(x, y)| (x.to_bits(), y.to_bits()))).hash(&mut h);
    l.video_w.to_bits().hash(&mut h);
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
    let keys: Vec<&str> = videos.iter().map(|v| v.key.as_str()).collect();
    sh.pulled.retain(|k, _| keys.contains(&k.as_str()));
    for v in &mut videos {
        v.vis = sh.videos_seen.get(&v.key).map_or(1.0, |t| ease(t.elapsed().as_secs_f32() / EASE));
        // The newest picture, straight from the call.
        let Some(feed) = &v.feed else { continue };
        let slot = sh.pulled.entry(v.key.clone()).or_insert((u64::MAX, None));
        if let Some(f) = feed().filter(|f| f.seq != slot.0) {
            slot.0 = f.seq;
            crate::golive::upload(ctx, &mut slot.1, &format!("overlay-{}", v.key), &f);
        }
        if let Some(t) = &slot.1 {
            v.tex = t.clone();
        }
    }
    if let Ok(mut feeds) = FEEDS.lock() {
        *feeds = videos.iter().filter_map(|v| Some((v.feed.clone()?, sh.pulled.get(&v.key).map_or(u64::MAX, |p| p.0)))).collect();
        // (Tests pull by hand: a watcher would take their pictures.)
        if !feeds.is_empty() && !cfg!(test) {
            watch_feeds(ctx);
        }
    }
    let popups = if input.popups_here { popup_ages() } else { Vec::new() };
    let view = View {
        look: &input.look,
        appear,
        since: sh.shown_at.map_or(10.0, |t| t.elapsed().as_secs_f32()),
        unlocked,
        hint,
        game: input.game.clone(),
        quests: &input.quests,
        channel: input.channel.clone(),
        rows,
        videos,
        controls: input.controls,
        popups,
        drag: sh.drag,
    };
    let mut actions = Vec::new();
    let mut out = Drawn::default();
    egui::CentralPanel::default().frame(egui::Frame::none()).show(ctx, |ui| out = draw(ui, &view, &mut actions));

    // The window's place on screen.
    let ppp = ctx.pixels_per_point();
    let origin = ctx.input(|i| i.viewport().outer_rect).map_or(Pos2::ZERO, |r| r.min);
    let screen = ctx.screen_rect();
    if let Ok(mut h) = HOT.lock() {
        *h = out.hot.iter().map(|r| [(origin.x + r.left()) * ppp, (origin.y + r.top()) * ppp, (origin.x + r.right()) * ppp, (origin.y + r.bottom()) * ppp]).collect();
    }
    let mut wake_app = false;
    for a in actions {
        match a {
            Action::DragStart(piece, at) => {
                // It leaves the corner it shared (if it did) from where it is.
                let place = place_of(at, screen);
                sh.input.look.places[piece as usize] = Some(place);
                sh.local[piece as usize] = Some(place);
                sh.drag = Some((piece, egui::Vec2::ZERO));
                DRAGGING.store(true, Relaxed);
                ctx.request_repaint();
            }
            Action::DragMove(d) => {
                if let Some((_, moved)) = sh.drag.as_mut() {
                    *moved += d;
                    ctx.request_repaint();
                }
            }
            Action::ResizeVideos(w) => {
                DRAGGING.store(true, Relaxed);
                sh.input.look.video_w = w;
                sh.local_video_w = Some(w);
                ctx.request_repaint();
            }
            Action::ResizeEnd => {
                DRAGGING.store(false, Relaxed);
                if let Some(w) = sh.local_video_w {
                    sh.actions.push(Action::VideoWidth(w));
                    wake_app = true;
                }
                ctx.request_repaint();
            }
            Action::DragEnd => {
                DRAGGING.store(false, Relaxed);
                if let Some((piece, _)) = sh.drag.take() {
                    if let Some((_, r)) = out.columns.iter().find(|(p, _)| *p == piece) {
                        let place = place_of(*r, screen);
                        sh.input.look.places[piece as usize] = Some(place);
                        sh.local[piece as usize] = Some(place);
                        sh.actions.push(Action::Place(piece, place));
                        wake_app = true;
                    }
                }
                ctx.request_repaint();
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
        ctx.request_repaint_after(FRAME);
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
        ctx.request_repaint_after(FRAME);
    } else {
        ctx.request_repaint_after(Duration::from_secs_f32(next.clamp(0.016, 10.0)));
    }
}

fn popup_ages() -> Vec<(String, String, f32)> {
    POPUPS.lock().map(|q| q.iter().map(|(t, b, at)| (t.clone(), b.clone(), at.elapsed().as_secs_f32())).collect()).unwrap_or_default()
}

/// A pop-up at `age`: (sliding in or out now, seconds until it next starts to).
fn popup_timing(age: f32) -> (bool, f32) {
    let life = POPUP.as_secs_f32();
    if age < 0.34 || (age > life - 0.42 && age < life) {
        (true, 0.0)
    } else if age < life {
        // In between only its time bar moves: 20 steps a second is smooth
        // enough for a thin bar, and a seventh of the display's 144.
        (false, 0.05)
    } else {
        (false, f32::MAX)
    }
}

fn popup_height(s: f32, age: f32) -> f32 {
    let out = ((POPUP.as_secs_f32() - age) / 0.4).clamp(0.0, 1.0);
    (58.0 * s + 6.0 * s) * ease(out)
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
    Video { key: "dev".into(), tex, feed: None, label: "Nova".into(), live: true, speaking: false, streamer: None, vis: 1.0 }
}

// ---- drawing --------------------------------------------------------------

/// What one frame of the overlay shows.
struct View<'a> {
    look: &'a Look,
    /// The overlay easing in (0..1).
    appear: f32,
    /// Seconds since it came up (its pieces come in one after another).
    since: f32,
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
    /// The piece being dragged, and how far it has moved.
    drag: Option<(Piece, egui::Vec2)>,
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
    /// Where each piece with a spot of its own is (window points).
    columns: Vec<(Piece, Rect)>,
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

impl Block<'_> {
    /// The piece it belongs to (and is dragged with).
    fn piece(&self) -> Piece {
        match self {
            Block::Game => Piece::Game,
            Block::Video(_) => Piece::Videos,
            _ => Piece::Voice,
        }
    }
    /// Unlocked, dragging it moves its piece (buttons on it still click).
    fn handle(&self) -> bool {
        matches!(self, Block::Game | Block::Channel(_) | Block::Row(..) | Block::Video(_))
    }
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

/// Draws the overlay: each piece in its own spot (or the voice widget's
/// corner, if it was never dragged).
fn draw(ui: &mut egui::Ui, v: &View, actions: &mut Vec<Action>) -> Drawn {
    let look = v.look;
    let s = look.scale;
    let full = ui.max_rect();
    let width = (300.0 * s).min(full.width());
    let since = v.since;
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
    let row_h = if look.small { 30.0 } else { 40.0 } * s;
    // Streams and cameras have a width of their own (their corner drags).
    let video_w = (if look.video_w > 0.0 { look.video_w } else { VIDEO_W } * s).min(full.width() * 0.9).max(width.min(full.width()));
    let block_w = |b: &Block| if matches!(b, Block::Video(_)) { video_w } else { width };
    let height = |b: &Block| -> f32 {
        match b {
            Block::Hint => 26.0 * s + gap,
            Block::Game => (if v.game.is_some() { 44.0 * s } else { 0.0 }) + v.quests.len() as f32 * 34.0 * s + gap,
            Block::Controls(_) => 58.0 * s + gap,
            Block::Channel(_) => 22.0 * s,
            Block::Row(_, vis) => row_h * vis,
            Block::Video(vid) => (video_w * 9.0 / 16.0 + gap) * vid.vis,
            Block::Popup(_, _, age) => popup_height(s, *age),
        }
    };
    let p = ui.painter().clone();
    p.rect_filled(full.expand(2.0), 0.0, KEY);

    // Each piece with a spot of its own is a column there; the rest stack
    // in the voice widget's.
    let column_of = |b: &Block| {
        let piece = b.piece();
        if look.places[piece as usize].is_some() {
            piece
        } else {
            Piece::Voice
        }
    };
    let mut hot = Vec::new();
    let mut columns = Vec::new();
    let mut pending = false;
    for col in PIECES {
        let list: Vec<&Block> = blocks.iter().filter(|b| column_of(b) == col).collect();
        if list.is_empty() {
            continue;
        }
        let total: f32 = list.iter().map(|b| height(b)).sum();
        // As wide as its widest piece.
        let width = list.iter().map(|b| block_w(b)).fold(0.0_f32, f32::max);
        let (right, bottom, anchor) = match look.places[col as usize] {
            Some((fx, fy)) => (fx > 0.5, fy > 0.5, full.min + vec2(fx * full.width(), fy * full.height())),
            None => (
                look.right,
                look.bottom,
                pos2(if look.right { full.right() - MARGIN } else { full.left() + MARGIN }, if look.bottom { full.bottom() - MARGIN } else { full.top() + MARGIN }),
            ),
        };
        let moved = v.drag.filter(|(d, _)| *d == col).map_or(egui::Vec2::ZERO, |(_, m)| m);
        let left = (if right { anchor.x - width } else { anchor.x } + moved.x).clamp(full.left(), (full.right() - width).max(full.left()));
        let top = (if bottom { anchor.y - total } else { anchor.y } + moved.y).clamp(full.top(), (full.bottom() - total).max(full.top()));
        let column = Rect::from_min_size(pos2(left, top), vec2(width, total));
        columns.push((col, column));
        let col_look = Look { right, bottom, ..look.clone() };
        let slide = 0.0;

        // Laid out first: unlocked, each piece drags on its own (under the
        // buttons, which still take their clicks).
        let mut y = top;
        let rects: Vec<Rect> = list
            .iter()
            .map(|b| {
                // Narrower pieces keep to the column's side nearest the screen's edge.
                let w = block_w(b);
                let x = if right { left + width - w } else { left };
                let r = Rect::from_min_size(pos2(x + slide, y), vec2(w, height(b)));
                y += r.height();
                r
            })
            .collect();
        if v.unlocked {
            for piece in PIECES {
                let of = |b: &&&Block| b.piece() == piece;
                let Some(handle) = list.iter().zip(&rects).filter(|(b, _)| of(b) && b.handle()).map(|(_, r)| *r).reduce(|a, b| a.union(b)) else { continue };
                let resp = ui.interact(handle, egui::Id::new(("ov_drag", piece as u8)), Sense::drag());
                if resp.drag_started() {
                    // The whole column when it's the piece's own; else just
                    // the piece, which leaves the voice widget's corner.
                    let at = if piece == col { column } else { list.iter().zip(&rects).filter(|(b, _)| of(b)).map(|(_, r)| *r).reduce(|a, b| a.union(b)).unwrap_or(handle) };
                    actions.push(Action::DragStart(piece, at));
                } else if resp.dragged() {
                    actions.push(Action::DragMove(resp.drag_delta()));
                }
                if resp.drag_stopped() {
                    actions.push(Action::DragEnd);
                }
                if resp.hovered() || resp.dragged() {
                    ui.ctx().set_cursor_icon(if resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
                }
            }
        }

        let mut col_hot = Rect::NOTHING;
        for (i, (b, r)) in list.iter().zip(rects).enumerate() {
            let stagger = if since < 2.0 { ease((since - i as f32 * 0.05) / EASE) } else { 1.0 };
            animating |= stagger < 1.0;
            if stagger <= 0.01 {
                continue;
            }
            let r = r.translate(vec2((1.0 - stagger) * 18.0 * s * if right { 1.0 } else { -1.0 }, 0.0));
            let pt = Painter { look: &col_look, s, g: stagger, pending: Cell::new(false), unlocked: v.unlocked, hint: v.hint };
            let drawn = match b {
                Block::Hint => Some(draw_hint(ui, &pt, r, actions)),
                Block::Game => Some(draw_game(ui, &p, &pt, r, v.game.as_ref(), v.quests)),
                Block::Controls(c) => {
                    draw_controls(ui, &pt, r, c, actions);
                    Some(r.shrink2(vec2(0.0, 2.0)))
                }
                Block::Channel(name) => {
                    let x = if right { r.right() } else { r.left() + 2.0 * s };
                    let anchor = if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER };
                    shadow_text(&p, pos2(x, r.center().y), anchor, &name.to_uppercase(), pt.bold(11.0), pt.fade(TEXT_DIM, 1.0));
                    // (Dragged by, so it counts as drawn.)
                    v.unlocked.then_some(r)
                }
                Block::Row(m, vis) => draw_row(ui, &pt, r, m, *vis, actions),
                Block::Video(vid) => {
                    let tile = draw_video(ui, &pt, r, vid, actions);
                    if let (true, Some(t)) = (v.unlocked, tile) {
                        resize_grip(ui, &pt, t, video_w, actions);
                    }
                    tile
                }
                Block::Popup(t, body, age) => Some(draw_popup(&p, &pt, r, t, body, *age)),
            };
            if let Some(d) = drawn {
                col_hot = col_hot.union(d);
            }
            hot.extend(drawn);
            pending |= pt.pending.get();
        }
        // Unlocked: each piece's outline, around what it shows, to show it can be moved.
        let unlock = ui.ctx().animate_bool_with_time(egui::Id::new(("ov_unlock", col as u8)), v.unlocked, 0.2);
        animating |= unlock > 0.0 && unlock < 1.0;
        if unlock > 0.01 && col_hot.is_positive() {
            let dragging = v.drag.is_some_and(|(d, _)| d == col);
            let outline = col_hot.expand(6.0 * s * unlock);
            let stroke = Stroke::new(1.5 * s.max(1.0), look.accent.gamma_multiply(unlock * v.appear));
            if dragging {
                p.rect_stroke(outline, 10.0 * s, stroke);
            } else {
                dashed_round_rect(&p, outline, 10.0 * s, stroke, 6.0 * s, 4.0 * s);
            }
        }
    }
    Drawn { animating, next, pending, hot, columns }
}

// Discord's overlay colours.
const TEXT: Color32 = Color32::from_rgb(0xf2, 0xf3, 0xf5);
const TEXT_DIM: Color32 = Color32::from_rgb(0xb5, 0xba, 0xc1);
const TEXT_MUTED: Color32 = Color32::from_rgb(0x94, 0x9b, 0xa4);
const RED_ICON: Color32 = Color32::from_rgb(0xf2, 0x3f, 0x43);
const EDGE: Color32 = Color32::from_rgb(0x3f, 0x41, 0x47);

/// A rounded rectangle's outline in dashes (the unlocked overlay's pieces).
fn dashed_round_rect(p: &egui::Painter, r: Rect, round: f32, stroke: Stroke, dash: f32, gap: f32) {
    let mut pts = Vec::new();
    let corner = |c: Pos2, from: f32, pts: &mut Vec<Pos2>| {
        for i in 0..=6 {
            let t = from + i as f32 / 6.0 * std::f32::consts::FRAC_PI_2;
            pts.push(c + vec2(t.cos(), t.sin()) * round);
        }
    };
    use std::f32::consts::PI;
    corner(pos2(r.right() - round, r.top() + round), -PI / 2.0, &mut pts);
    corner(pos2(r.right() - round, r.bottom() - round), 0.0, &mut pts);
    corner(pos2(r.left() + round, r.bottom() - round), PI / 2.0, &mut pts);
    corner(pos2(r.left() + round, r.top() + round), PI, &mut pts);
    pts.push(pts[0]);
    p.extend(egui::Shape::dashed_line(&pts, stroke, dash, gap));
}

fn draw_hint(ui: &mut egui::Ui, pt: &Painter, r: Rect, actions: &mut Vec<Action>) -> Rect {
    let s = pt.s;
    let unlocked = pt.unlocked;
    let a = if unlocked { 1.0 } else { pt.hint };
    let key = &pt.look.lock_name;
    let p = ui.painter().clone();
    let font = pt.font(12.0);
    let (lead, text) = if unlocked {
        (crate::i18n::tr("Overlay unlocked").to_string(), crate::i18n::trf("drag to move · {key} to lock", &[("key", key)]))
    } else {
        (String::new(), crate::i18n::trf("{key} to unlock the overlay", &[("key", key)]))
    };
    let lead_w = if lead.is_empty() { 0.0 } else { p.layout_no_wrap(lead.clone(), pt.bold(12.0), Color32::WHITE).size().x + 8.0 * s };
    let w = lead_w + p.layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE).size().x + 30.0 * s;
    // Grows out from its corner.
    let w = w * (0.85 + 0.15 * a);
    let x = if pt.look.right { r.right() - w } else { r.left() };
    let pill = Rect::from_min_size(pos2(x, r.top()), vec2(w, 24.0 * s));
    let resp = unlocked.then(|| ui.interact(pill, egui::Id::new("ov_lock"), Sense::click()));
    let hover = ui.ctx().animate_bool_with_time(egui::Id::new("ov_lock_h"), resp.as_ref().is_some_and(|r| r.hovered()), 0.12);
    p.rect(pill, 6.0 * s, pt.glass(a * (1.0 + 0.25 * hover)), Stroke::new(1.0_f32, pt.fade(if unlocked { pt.look.accent } else { EDGE }, a)));
    let dot = pos2(pill.left() + 12.0 * s, pill.center().y);
    p.circle_filled(dot, 3.5 * s, pt.fade(if unlocked { pt.look.accent } else { TEXT_MUTED }, a));
    let mut x = pill.left() + 21.0 * s;
    if !lead.is_empty() {
        p.text(pos2(x, pill.center().y), Align2::LEFT_CENTER, &lead, pt.bold(12.0), pt.fade(TEXT, a));
        x += lead_w;
    }
    p.text(pos2(x, pill.center().y), Align2::LEFT_CENTER, text, font, pt.fade(TEXT_DIM, a));
    if resp.is_some_and(|r| r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()) {
        actions.push(Action::Lock);
    }
    pill
}

/// What you're playing (Discord's "Now Playing") and your quests' progress.
fn draw_game(ui: &egui::Ui, p: &egui::Painter, pt: &Painter, r: Rect, game: Option<&(String, i64)>, quests: &[QuestLine]) -> Rect {
    let s = pt.s;
    let mut y = r.top();
    let mut drawn = Rect::NOTHING;
    let w = 236.0 * s;
    let x = if pt.look.right { r.right() - w } else { r.left() };
    if let Some((name, started)) = game {
        let mins = (chrono::Utc::now().timestamp_millis() - started).max(0) / 60_000;
        let elapsed = if mins >= 60 { format!("{}h {}m", mins / 60, mins % 60) } else { format!("{mins}m") };
        let card = Rect::from_min_size(pos2(x, y), vec2(w, 40.0 * s));
        p.rect(card, 8.0 * s, pt.glass(1.0), Stroke::new(1.0_f32, pt.fade(EDGE, 0.7)));
        let icon = Rect::from_min_size(card.min + vec2(6.0 * s, 6.0 * s), vec2(28.0 * s, 28.0 * s));
        p.rect_filled(icon, 6.0 * s, pt.fade(SPEAKING, 1.0));
        p.text(icon.center(), Align2::CENTER_CENTER, crate::style::icon::GAME_CONTROLLER, icon_font(15.0 * s), pt.fade(Color32::WHITE, 1.0));
        let tx = icon.right() + 9.0 * s;
        let room = card.right() - tx - 8.0 * s;
        p.text(pos2(tx, card.top() + 13.0 * s), Align2::LEFT_CENTER, crate::i18n::tr("NOW PLAYING"), pt.bold(9.5), pt.fade(TEXT_MUTED, 1.0));
        let ew = p.layout_no_wrap(elapsed.clone(), pt.font(11.5), Color32::WHITE).size().x;
        let name = fit(p, name, &pt.bold(13.0), room - ew - 8.0 * s);
        p.text(pos2(tx, card.top() + 28.0 * s), Align2::LEFT_CENTER, &name, pt.bold(13.0), pt.fade(TEXT, 1.0));
        p.text(pos2(card.right() - 9.0 * s, card.top() + 28.0 * s), Align2::RIGHT_CENTER, &elapsed, pt.font(11.5), pt.fade(TEXT_MUTED, 1.0));
        drawn = drawn.union(card);
        y += 44.0 * s;
    }
    for q in quests {
        let card = Rect::from_min_size(pos2(x, y), vec2(w, 30.0 * s));
        p.rect(card, 8.0 * s, pt.glass(1.0), Stroke::new(1.0_f32, pt.fade(EDGE, 0.7)));
        let pct = format!("{:.0}%", q.progress * 100.0);
        let pw = p.layout_no_wrap(pct.clone(), pt.bold(11.0), Color32::WHITE).size().x;
        let label = fit(p, &q.name, &pt.font(11.0), w - pw - 30.0 * s);
        p.text(pos2(card.left() + 10.0 * s, card.top() + 11.0 * s), Align2::LEFT_CENTER, label, pt.font(11.0), pt.fade(TEXT_DIM, 1.0));
        p.text(pos2(card.right() - 10.0 * s, card.top() + 11.0 * s), Align2::RIGHT_CENTER, pct, pt.bold(11.0), pt.fade(TEXT, 1.0));
        let track = Rect::from_min_max(pos2(card.left() + 10.0 * s, card.bottom() - 9.0 * s), pos2(card.right() - 10.0 * s, card.bottom() - 5.0 * s));
        p.rect_filled(track, 2.0 * s, pt.fade(Color32::from_rgb(0x2e, 0x30, 0x35), 1.0));
        // The bar fills to its new value rather than jumping.
        let shown = ui.ctx().animate_value_with_time(egui::Id::new(("ov_quest", q.name.as_str())), q.progress.clamp(0.0, 1.0), 0.6);
        if shown > 0.0 {
            p.rect_filled(Rect::from_min_max(track.min, pos2(track.left() + track.width() * shown, track.bottom())), 2.0 * s, pt.fade(pt.look.accent, 1.0));
        }
        drawn = drawn.union(card);
        y += 34.0 * s;
    }
    drawn
}

/// A round overlay button with a hover lift; true when clicked.
fn round_button(ui: &mut egui::Ui, pt: &Painter, center: Pos2, glyph: &str, label: &str, fill: Color32, fg: Color32, id: &str) -> bool {
    let s = pt.s;
    let rect = Rect::from_center_size(center, vec2(40.0 * s, 40.0 * s));
    let resp = ui.interact(rect, egui::Id::new(("ov_btn", id)), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(egui::Id::new(("ov_btn_h", id)), resp.hovered(), 0.12);
    let press = ui.ctx().animate_bool_with_time(egui::Id::new(("ov_btn_p", id)), resp.is_pointer_button_down_on(), 0.06);
    let p = ui.painter();
    let r = 19.0 * s * (1.0 + 0.06 * hover - 0.06 * press);
    p.circle(center, r, fill.lerp_to_gamma(Color32::WHITE, 0.1 * hover), Stroke::new(1.0_f32, EDGE.gamma_multiply(pt.g)));
    p.text(center, Align2::CENTER_CENTER, glyph, icon_font(16.0 * s), fg);
    // Its name, under it, while hovered.
    if hover > 0.01 {
        let font = pt.font(10.5);
        let w = p.layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE).size().x + 12.0 * s;
        let tip = Rect::from_center_size(center + vec2(0.0, (24.0 + 6.0 * hover) * s), vec2(w * (0.8 + 0.2 * hover), 16.0 * s));
        p.rect_filled(tip, 4.0 * s, Color32::from_rgb(0x11, 0x12, 0x14));
        if hover > 0.6 {
            p.text(tip.center(), Align2::CENTER_CENTER, label, font, TEXT);
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn draw_controls(ui: &mut egui::Ui, pt: &Painter, r: Rect, c: &Controls, actions: &mut Vec<Action>) {
    let s = pt.s;
    let dark = pt.glass(1.3);
    let white = Color32::WHITE;
    let step = 48.0 * s;
    let n = 5.0;
    let tray = if pt.look.right {
        Rect::from_min_size(pos2(r.right() - step * n - 8.0 * s, r.top()), vec2(step * n + 8.0 * s, 52.0 * s))
    } else {
        Rect::from_min_size(r.min, vec2(step * n + 8.0 * s, 52.0 * s))
    };
    ui.painter().rect(tray, 12.0 * s, pt.glass(1.0), Stroke::new(1.0_f32, pt.fade(EDGE, 0.8)));
    let x0 = tray.left() + 4.0 * s + step / 2.0;
    let cy = tray.center().y;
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

/// One person in the call, as Discord's voice widget shows them: the avatar
/// (a green ring while they talk) and a label with their name and their
/// mute, deafen and LIVE marks. Where it was drawn.
fn draw_row(ui: &mut egui::Ui, pt: &Painter, r: Rect, m: &Member, vis: f32, actions: &mut Vec<Action>) -> Option<Rect> {
    let s = pt.s;
    if vis <= 0.01 {
        return None;
    }
    let small = pt.look.small;
    let right = pt.look.right;
    let a = vis;
    let ctx = ui.ctx().clone();
    let talk = ctx.animate_bool_with_time(egui::Id::new(("ov_talk", m.id)), m.speaking, 0.12);
    let base = if small { 12.0 } else { 16.0 } * s;
    let rad = base * (1.0 + 0.04 * talk);
    // Slides in from the side it's anchored to.
    let dir = if right { 1.0 } else { -1.0 };
    let slide = (1.0 - vis) * 22.0 * s * dir;
    let cy = r.center().y;
    let cx = if right { r.right() - base - 4.0 * s } else { r.left() + base + 4.0 * s } + slide;
    let c = pos2(cx, cy);
    let p = ui.painter().clone();
    let avatar = Rect::from_center_size(c, vec2(rad * 2.0, rad * 2.0));
    let mut drawn = avatar.expand(4.0 * s);

    // The label: unfolds from the avatar when names show only while talking.
    let name_a = match pt.look.names {
        Names::Always => 1.0,
        Names::Speaking => talk,
        Names::Never => 0.0,
    };
    let font = if small { pt.font(12.0) } else { FontId::new(13.5 * s, egui::FontFamily::Name(crate::style::MEDIUM.into())) };
    let name = if name_a > 0.01 { fit(&p, &m.name, &font, 160.0 * s) } else { String::new() };
    let name_w = if name.is_empty() { 0.0 } else { p.layout_no_wrap(name.clone(), font.clone(), Color32::WHITE).size().x };
    let icons: Vec<&str> = if m.deafened {
        vec![crate::style::icon::DEAFENED]
    } else if m.muted {
        vec![crate::style::icon::MIC_OFF]
    } else {
        Vec::new()
    };
    let icon_w = 16.0 * s;
    let live_w = if m.streaming { 34.0 * s } else { 0.0 };
    let pad = 8.0 * s;
    let inner = name_w * name_a + icons.len() as f32 * icon_w + live_w + if name_w > 0.0 && (live_w > 0.0 || !icons.is_empty()) { 5.0 * s * name_a } else { 0.0 };
    if inner > 0.5 {
        let lw = inner + 2.0 * pad;
        let lh = if small { 20.0 } else { 24.0 } * s;
        let lx = if right { c.x - base - 6.0 * s - lw } else { c.x + base + 6.0 * s };
        let label = Rect::from_min_size(pos2(lx, cy - lh / 2.0), vec2(lw, lh));
        let hovered = pt.unlocked && ui.rect_contains_pointer(label.union(avatar));
        let hover = ctx.animate_bool_with_time(egui::Id::new(("ov_row_h", m.id)), hovered, 0.12);
        p.rect(label, 5.0 * s, pt.glass(a * (1.0 + 0.25 * hover)), Stroke::new(1.0_f32, pt.fade(EDGE.lerp_to_gamma(SPEAKING, talk * 0.6), a)));
        let clip = p.with_clip_rect(label.shrink(1.0));
        let mut x = label.left() + pad;
        if name_w > 0.0 {
            let col = TEXT_DIM.lerp_to_gamma(Color32::WHITE, talk);
            clip.text(pos2(x, cy), Align2::LEFT_CENTER, &name, font, pt.fade(col, a));
            x += name_w * name_a + if live_w > 0.0 || !icons.is_empty() { 5.0 * s * name_a } else { 0.0 };
        }
        for g in &icons {
            clip.text(pos2(x + icon_w / 2.0, cy), Align2::CENTER_CENTER, *g, icon_font(13.0 * s), pt.fade(RED_ICON, a));
            x += icon_w;
        }
        if m.streaming {
            let badge = Rect::from_min_size(pos2(x + 2.0 * s, cy - 8.0 * s), vec2(live_w - 4.0 * s, 16.0 * s));
            let resp = ui.interact(badge.expand(3.0), egui::Id::new(("ov_live", m.id)), Sense::click());
            let fill = if m.watching { pt.look.accent } else { LIVE };
            clip.rect_filled(badge, 4.0 * s, pt.fade(fill, a));
            clip.text(badge.center(), Align2::CENTER_CENTER, "LIVE", pt.bold(9.5), pt.fade(Color32::WHITE, a));
            if pt.unlocked && resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if m.watching { "Stop watching" } else { "Watch stream" }).clicked() {
                actions.push(if m.watching { Action::StopWatch(m.id) } else { Action::Watch(m.id) });
            }
        }
        drawn = drawn.union(label);
    }

    // The avatar: its colour and initial until the picture loads. An
    // animated one moves only while they talk.
    p.circle_filled(c, rad, pt.fade(m.color, a));
    let initial = m.name.chars().next().map(|ch| ch.to_uppercase().to_string()).unwrap_or_default();
    p.text(c, Align2::CENTER_CENTER, initial, pt.bold(if small { 10.0 } else { 13.0 }), pt.fade(Color32::WHITE, a));
    let uri = match (&m.avatar_gif, m.speaking) {
        (Some(gif), true) => crate::ui::anim(gif),
        _ => m.avatar.clone(),
    };
    if !uri.is_empty() {
        pt.image(ui, &uri, avatar, rad, a);
    }
    // Talking: Discord's green ring, a gap away (it grows in rather than
    // fading, which over the see-through colour would show as a dark ring).
    if talk > 0.01 {
        let w = if small { 2.0 } else { 2.5 } * s * talk;
        ui.painter().circle_stroke(c, rad + 2.0 * s + w / 2.0, Stroke::new(w, pt.fade(SPEAKING, a)));
    }
    // Their avatar decoration, around it (moving while they talk).
    if let Some(asset) = &m.deco {
        pt.image(ui, &crate::ui::decoration_asset_uri(asset, m.speaking), avatar.expand(avatar.width() * 0.1), 0.0, a);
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
    // Eases in: grows from a touch smaller.
    let full = Rect::from_min_size(r.min, vec2(r.width(), h));
    let hovered = pt.unlocked && ui.rect_contains_pointer(full);
    let hover = ui.ctx().animate_bool_with_time(egui::Id::new(("ov_vid_h", vid.key.as_str())), hovered, 0.15);
    let tile = Rect::from_center_size(full.center(), full.size() * (0.9 + 0.1 * a));
    let round = 8.0 * s;
    let p = ui.painter().clone();
    p.rect_filled(tile, round, pt.glass(a * 1.3));
    let uv = cover_uv(vid.tex.size_vec2(), tile.size());
    egui::Image::from_texture(egui::load::SizedTexture::new(vid.tex.id(), vid.tex.size_vec2()))
        .uv(uv)
        .rounding(round)
        .tint(Color32::WHITE.gamma_multiply(a * pt.g))
        .paint_at(ui, tile);
    let talk = ui.ctx().animate_bool_with_time(egui::Id::new(("ov_vid_talk", vid.key.as_str())), vid.speaking, 0.12);
    let border = EDGE.lerp_to_gamma(SPEAKING, talk).lerp_to_gamma(pt.look.accent, hover * (1.0 - talk));
    p.rect_stroke(tile, round, Stroke::new((1.0 + 1.5 * talk.max(hover)) * s.max(1.0), pt.fade(border, a)));
    // The name, bottom left; LIVE, top left.
    let font = FontId::new(12.0 * s, egui::FontFamily::Name(crate::style::MEDIUM.into()));
    let label = fit(&p, &vid.label, &font, tile.width() - 40.0 * s);
    let mic = vid.speaking;
    let lw = p.layout_no_wrap(label.clone(), font.clone(), Color32::WHITE).size().x + 16.0 * s;
    let lp = Rect::from_min_size(pos2(tile.left() + 6.0 * s, tile.bottom() - 26.0 * s), vec2(lw, 20.0 * s));
    p.rect_filled(lp, 4.0 * s, pt.fade(Color32::from_rgb(0x11, 0x12, 0x14), a));
    p.text(lp.center(), Align2::CENTER_CENTER, label, font, pt.fade(if mic { Color32::WHITE } else { TEXT }, a));
    if vid.live {
        let b = Rect::from_min_size(tile.left_top() + vec2(6.0 * s, 6.0 * s), vec2(34.0 * s, 16.0 * s));
        p.rect_filled(b, 4.0 * s, pt.fade(LIVE, a));
        p.text(b.center(), Align2::CENTER_CENTER, "LIVE", pt.bold(9.5), pt.fade(Color32::WHITE, a));
        // Unlocked: × closes the stream (shown while the tile is hovered).
        if let (true, Some(streamer)) = (pt.unlocked, vid.streamer) {
            let show = hover.max(0.35);
            let x = Rect::from_center_size(tile.right_top() + vec2(-16.0 * s, 16.0 * s), vec2(24.0 * s, 24.0 * s));
            let resp = ui.interact(x, egui::Id::new(("ov_vid_close", vid.key.as_str())), Sense::click());
            let over = ui.ctx().animate_bool_with_time(egui::Id::new(("ov_vid_close_h", vid.key.as_str())), resp.hovered(), 0.1);
            let p = ui.painter();
            p.circle(x.center(), 11.0 * s * (0.85 + 0.15 * show), Color32::from_rgb(0x11, 0x12, 0x14).lerp_to_gamma(DANGER, over), Stroke::new(1.0_f32, EDGE));
            p.text(x.center(), Align2::CENTER_CENTER, crate::style::icon::CLOSE, icon_font(10.0 * s), Color32::WHITE);
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Stop watching").clicked() {
                actions.push(Action::StopWatch(streamer));
            }
        }
    }
    Some(tile)
}

/// Unlocked: the corner of a stream that drags to resize it (keeping 16:9).
/// It sits on the corner away from where the piece is pinned, so it follows
/// the pointer.
fn resize_grip(ui: &mut egui::Ui, pt: &Painter, tile: Rect, video_w: f32, actions: &mut Vec<Action>) {
    let s = pt.s;
    let (right, bottom) = (pt.look.right, pt.look.bottom);
    // The free corner (the pinned one stays put while it resizes); the
    // bottom one when the top is free too, clear of LIVE and the ×.
    let x = if right { tile.left() } else { tile.right() };
    let y = if bottom { tile.top() } else { tile.bottom() };
    let size = 22.0 * s;
    let inward = vec2(if right { 1.0 } else { -1.0 }, if bottom { 1.0 } else { -1.0 });
    let grip = Rect::from_center_size(pos2(x, y) + inward * (size / 2.0 - 2.0), vec2(size, size));
    let id = egui::Id::new("ov_video_resize");
    let resp = ui.interact(grip, id, Sense::drag());
    let lit = ui.ctx().animate_bool_with_time(id.with("lit"), resp.hovered() || resp.dragged(), 0.12);
    if resp.dragged() {
        let d = resp.drag_delta();
        // Outward is away from the pinned corner; whichever way moved more
        // decides (vertical moves count at 16:9).
        let (dx, dy) = (d.x * -inward.x, d.y * -inward.y * 16.0 / 9.0);
        let grow = if dx.abs() >= dy.abs() { dx } else { dy };
        let w = ((video_w + grow) / s).clamp(*VIDEO_W_RANGE.start(), *VIDEO_W_RANGE.end());
        actions.push(Action::ResizeVideos(w));
    }
    if resp.drag_stopped() {
        actions.push(Action::ResizeEnd);
    }
    if resp.hovered() || resp.dragged() {
        let diagonal = right == bottom;
        ui.ctx().set_cursor_icon(if diagonal { egui::CursorIcon::ResizeNwSe } else { egui::CursorIcon::ResizeNeSw });
    }
    // Three short diagonal lines in the corner, brighter under the pointer.
    let p = ui.painter();
    let c = Color32::WHITE.gamma_multiply(0.55 + 0.45 * lit);
    let corner = pos2(x, y) + inward * 5.0 * s;
    p.circle_filled(corner + inward * 7.0 * s, 11.0 * s, Color32::from_rgb(0x11, 0x12, 0x14).lerp_to_gamma(pt.look.accent, 0.6 * lit).gamma_multiply(0.85));
    for k in 1..=3 {
        let o = k as f32 * 4.0 * s;
        p.line_segment([corner + vec2(o * inward.x, 0.0), corner + vec2(0.0, o * inward.y)], Stroke::new(1.5_f32 * s.max(1.0), c));
    }
}

/// A message, as Discord's overlay shows one: who, where, and what they
/// said, with a bar running down the time it stays.
fn draw_popup(p: &egui::Painter, pt: &Painter, r: Rect, title: &str, body: &str, age: f32) -> Rect {
    let s = pt.s;
    let life = POPUP.as_secs_f32();
    let tin = ease(age / 0.32);
    let tout = ease(((life - age) / 0.4).clamp(0.0, 1.0));
    let dir = if pt.look.right { 1.0 } else { -1.0 };
    // In from the side, and back out the same way.
    let slide = ((1.0 - tin) * 30.0 + (1.0 - tout) * 30.0) * s * dir;
    let card = Rect::from_min_size(pos2(r.left() + slide, r.top()), vec2(r.width(), 58.0 * s));
    let a = tin.min(tout);
    if a <= 0.01 {
        return card;
    }
    p.rect(card, 8.0 * s, pt.glass(a * 1.2), Stroke::new(1.0_f32, pt.fade(EDGE, a)));
    // "Name (#channel, Server)": the name, and where, dimmer.
    let (who, place) = match title.find(" (#") {
        Some(i) if title.ends_with(')') => (&title[..i], Some(&title[i + 2..title.len() - 1])),
        _ => (title, None),
    };
    let av = pos2(card.left() + 24.0 * s, card.top() + 25.0 * s);
    p.circle_filled(av, 15.0 * s, pt.fade(pt.look.accent, a));
    let initial = who.chars().next().map(|ch| ch.to_uppercase().to_string()).unwrap_or_default();
    p.text(av, Align2::CENTER_CENTER, initial, pt.bold(13.0), pt.fade(Color32::WHITE, a));
    let tx = card.left() + 47.0 * s;
    let w = card.right() - tx - 10.0 * s;
    let who = fit(p, who, &pt.bold(13.0), w * 0.6);
    let ww = p.layout_no_wrap(who.clone(), pt.bold(13.0), Color32::WHITE).size().x;
    p.text(pos2(tx, card.top() + 17.0 * s), Align2::LEFT_CENTER, &who, pt.bold(13.0), pt.fade(TEXT, a));
    if let Some(place) = place {
        let place = fit(p, place, &pt.font(11.0), w - ww - 6.0 * s);
        p.text(pos2(tx + ww + 6.0 * s, card.top() + 17.5 * s), Align2::LEFT_CENTER, place, pt.font(11.0), pt.fade(TEXT_MUTED, a));
    }
    p.text(pos2(tx, card.top() + 36.0 * s), Align2::LEFT_CENTER, fit(p, body, &pt.font(12.5), w), pt.font(12.5), pt.fade(TEXT_DIM, a));
    // The time left, as a bar along the bottom.
    let left = (1.0 - age / life).clamp(0.0, 1.0);
    let bar = Rect::from_min_size(pos2(card.left() + 8.0 * s, card.bottom() - 4.0 * s), vec2((card.width() - 16.0 * s) * left, 2.0 * s));
    if bar.width() > 1.0 {
        p.rect_filled(bar, 1.0 * s, pt.fade(pt.look.accent, a));
    }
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

    /// One frame of `draw` over a 1600 x 900 screen with these pointer events.
    fn frame(ctx: &egui::Context, look: &Look, drag: Option<(Piece, egui::Vec2)>, events: Vec<egui::Event>) -> (Drawn, Vec<Action>) {
        frame_with(ctx, look, drag, Vec::new(), events)
    }

    fn frame_with(ctx: &egui::Context, look: &Look, drag: Option<(Piece, egui::Vec2)>, videos: Vec<Video>, events: Vec<egui::Event>) -> (Drawn, Vec<Action>) {
        let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 900.0))), events, ..Default::default() };
        let mut out = Drawn::default();
        let mut actions = Vec::new();
        let quests = vec![QuestLine { name: "Quest".into(), progress: 0.5 }];
        let _ = ctx.run(raw, |ctx| {
            let view = View {
                look,
                appear: 1.0,
                since: 10.0,
                unlocked: true,
                hint: 0.0,
                game: Some(("Test Game".into(), 0)),
                quests: &quests,
                channel: Some("General".into()),
                rows: dev_members().into_iter().map(|m| (m, 1.0)).collect(),
                videos: videos.clone(),
                controls: Some(Controls { muted: false, deafened: false, camera: false, live: false, can_live: false }),
                popups: Vec::new(),
                drag,
            };
            egui::CentralPanel::default().frame(egui::Frame::none()).show(ctx, |ui| out = draw(ui, &view, &mut actions));
        });
        (out, actions)
    }

    /// A stream in the overlay shows every new picture the call has, frame
    /// after frame, without the app's window doing anything.
    #[test]
    fn videos_pull_every_new_frame() {
        let ctx = egui::Context::default();
        crate::style::install_fonts(&ctx);
        let seq = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let pulls = seq.clone();
        let feed: Feed = Arc::new(move || {
            let n = pulls.fetch_add(1, Relaxed);
            Some(voice::VideoFrame { width: 2, height: 2, rgba: Arc::new(vec![n as u8; 16]), seq: n })
        });
        let tex = ctx.load_texture("start", egui::ColorImage::new([2, 2], Color32::BLACK), egui::TextureOptions::LINEAR);
        let video = Video { key: "live-1".into(), tex, feed: Some(feed), label: "Nova".into(), live: true, speaking: false, streamer: Some(1), vis: 1.0 };
        {
            let mut sh = SHARED.lock().unwrap();
            sh.input = Input { look: Look { opacity: 0.85, scale: 1.0, ..Default::default() }, videos: vec![video], ..Default::default() };
        }
        let raw = || egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 900.0))), ..Default::default() };
        let mut shown = Vec::new();
        for i in 0..3 {
            let out = ctx.run(raw(), overlay_ui);
            let sh = SHARED.lock().unwrap();
            shown.push(sh.pulled.get("live-1").map(|(s, t)| (*s, t.is_some())));
            // It doesn't spin: the frame watcher wakes it for the next picture.
            // (egui itself asks for a second pass of a brand-new context.)
            let again = out.viewport_output.get(&ViewportId::ROOT).map(|v| v.repaint_delay);
            assert!(i < 2 || again.is_none_or(|d| d > Duration::from_millis(100)), "{again:?}");
            assert_eq!(FEEDS.lock().unwrap().len(), 1);
        }
        assert_eq!(shown, vec![Some((0, true)), Some((1, true)), Some((2, true))]);
        SHARED.lock().unwrap().input = Input::default();
    }

    #[test]
    fn each_piece_drags_on_its_own() {
        let ctx = egui::Context::default();
        crate::style::install_fonts(&ctx);
        let mut look = Look { opacity: 0.85, scale: 1.0, lock_name: "Shift + `".into(), ..Default::default() };
        // Nothing dragged yet: one column, in the top-left corner.
        let (d, _) = frame(&ctx, &look, None, Vec::new());
        assert_eq!(d.columns.len(), 1);
        let voice = d.columns[0].1;
        assert_eq!(voice.min, pos2(MARGIN, MARGIN));
        // The game card is the second piece in it (under the hint).
        let game_at = voice.min + vec2(20.0, 26.0 + 6.0 + 10.0);
        let press = |p: Pos2, down: bool| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: down, modifiers: Default::default() };
        let _ = frame(&ctx, &look, None, vec![egui::Event::PointerMoved(game_at)]);
        let (_, mut actions) = frame(&ctx, &look, None, vec![press(game_at, true)]);
        let to = game_at + vec2(600.0, 300.0);
        actions.extend(frame(&ctx, &look, None, vec![egui::Event::PointerMoved(game_at + vec2(10.0, 5.0))]).1);
        actions.extend(frame(&ctx, &look, None, vec![egui::Event::PointerMoved(to)]).1);
        let Some(Action::DragStart(piece, at)) = actions.iter().find(|a| matches!(a, Action::DragStart(..))) else { panic!("no drag started") };
        assert_eq!(*piece, Piece::Game);
        // Only the game card leaves the corner.
        assert!(at.height() < voice.height() / 2.0, "{at:?}");
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 900.0));
        look.places[Piece::Game as usize] = Some(place_of(*at, screen));
        let (d, _) = frame(&ctx, &look, Some((Piece::Game, vec2(600.0, 300.0))), vec![egui::Event::PointerMoved(to), press(to, false)]);
        let game = d.columns.iter().find(|(p, _)| *p == Piece::Game).expect("game column").1;
        let voice_now = d.columns.iter().find(|(p, _)| *p == Piece::Voice).expect("voice column").1;
        // The game moved by the drag; the voice widget stayed in its corner.
        assert!((game.left() - (at.left() + 600.0)).abs() < 1.0 && (game.top() - (at.top() + 300.0)).abs() < 1.0, "{game:?} from {at:?}");
        assert_eq!(voice_now.min, pos2(MARGIN, MARGIN));
        // Dropped there, it reads back to the same spot.
        look.places[Piece::Game as usize] = Some(place_of(game, screen));
        let (d, _) = frame(&ctx, &look, None, Vec::new());
        let again = d.columns.iter().find(|(p, _)| *p == Piece::Game).unwrap().1;
        assert!((again.min - game.min).length() < 1.0, "{again:?} vs {game:?}");
    }

    /// Unlocked, a stream's free corner drags to resize it (16:9 kept), and
    /// it then shows at that width, wider than the rest of its column.
    #[test]
    fn a_stream_resizes_from_its_corner() {
        let ctx = egui::Context::default();
        crate::style::install_fonts(&ctx);
        let mut look = Look { opacity: 0.85, scale: 1.0, lock_name: "Shift + `".into(), ..Default::default() };
        let video = || vec![dev_video(&ctx)];
        let _ = frame_with(&ctx, &look, None, video(), Vec::new());
        let (d, _) = frame_with(&ctx, &look, None, video(), Vec::new());
        // The tile: the widest 16:9 thing drawn.
        let tile = d.hot.iter().copied().filter(|r| (r.width() / r.height() - 16.0 / 9.0).abs() < 0.05).max_by(|a, b| a.width().total_cmp(&b.width())).expect("a stream tile");
        assert!((tile.width() - VIDEO_W).abs() < 2.0, "{tile:?}");
        // Pinned top-left, so the grip is its bottom-right corner.
        let grip = tile.right_bottom() - vec2(8.0, 8.0);
        let press = |p: Pos2, down: bool| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: down, modifiers: Default::default() };
        let _ = frame_with(&ctx, &look, None, video(), vec![egui::Event::PointerMoved(grip)]);
        let mut actions = frame_with(&ctx, &look, None, video(), vec![press(grip, true)]).1;
        actions.extend(frame_with(&ctx, &look, None, video(), vec![egui::Event::PointerMoved(grip + vec2(10.0, 0.0))]).1);
        actions.extend(frame_with(&ctx, &look, None, video(), vec![egui::Event::PointerMoved(grip + vec2(200.0, 0.0))]).1);
        actions.extend(frame_with(&ctx, &look, None, video(), vec![press(grip + vec2(200.0, 0.0), false)]).1);
        let widths: Vec<f32> = actions.iter().filter_map(|a| if let Action::ResizeVideos(w) = a { Some(*w) } else { None }).collect();
        let last = *widths.last().expect("the stream resized");
        assert!(last > VIDEO_W + 150.0, "{widths:?}");
        assert!(actions.iter().any(|a| matches!(a, Action::ResizeEnd)), "let go");
        // At that width it draws wider, and its column with it.
        look.video_w = last;
        let (d, _) = frame_with(&ctx, &look, None, video(), Vec::new());
        let tile = d.hot.iter().copied().filter(|r| (r.width() / r.height() - 16.0 / 9.0).abs() < 0.05).max_by(|a, b| a.width().total_cmp(&b.width())).unwrap();
        assert!((tile.width() - last).abs() < 2.0, "{tile:?} at {last}");
        assert!((d.columns[0].1.width() - last).abs() < 2.0);
    }

    #[test]
    fn dragged_positions_read_back() {
        assert_eq!(parse_pos("0.25,0.9"), Some((0.25, 0.9)));
        assert_eq!(parse_pos(" 2 , -1 "), Some((1.0, 0.0)));
        assert_eq!(parse_pos(""), None);
        assert_eq!(parse_pos("NaN,0"), None);
    }
}
