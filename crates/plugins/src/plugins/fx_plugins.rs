//! Look-and-feel plugins. Like the ones in `ui_plugins`, the client does the
//! drawing (it looks each up by its `*_ID`); the plugin carries the switch and
//! the settings.

use crate::{Plugin, PluginMeta, SettingDef};

pub const ANIMATIONS_ID: &str = "Animations";
pub const TRANSPARENCY_ID: &str = "Transparency";
pub const GAME_OVERLAY_ID: &str = "GameOverlay";
pub const NOTIFY_ALLOW_ID: &str = "NotificationAllowList";
pub const USRBG_ID: &str = "USRBG";

/// More motion: page switches, popups / menus / dialogs opening and closing
/// (style and speed), and a glow when you join or leave a call.
pub struct Animations;

impl Plugin for Animations {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: ANIMATIONS_ID,
            name: ANIMATIONS_ID,
            description: "Animations for every small movement: hovers and selections fade, clicks ripple, pages slide in when you switch, popups, menus and dialogs open and close with the style you pick, toggles and sections ease, and the window glows when you join or leave a call. Reduced Motion turns it all off.",
            authors: &["Cruxy", "Claude"],
            vencord_equivalent: None,
            default_enabled: false,
        }
    }

    fn settings(&self) -> Vec<SettingDef> {
        vec![
            SettingDef::select(
                "page",
                "Page switching",
                "How a channel, DM or server page comes in when you switch to it.",
                "slide-up",
                &[("off", "Off"), ("fade", "Fade"), ("slide-up", "Slide up"), ("slide-side", "Slide from the side"), ("zoom", "Zoom")],
            ),
            SettingDef::select(
                "popups",
                "Opening & closing",
                "How popups, menus, profiles and dialogs open and close.",
                "bouncy",
                &[("discord", "Discord's own"), ("zoom", "Zoom"), ("bouncy", "Bouncy"), ("drop", "Drop in")],
            ),
            SettingDef::select("speed", "Speed", "How fast every animation plays.", "normal", &[("slow", "Slow"), ("normal", "Normal"), ("fast", "Fast")]),
            SettingDef::bool("calls", "Call join / leave glow", "The window's edge glows in your accent colour when you join a call, and red when you leave.", true),
            SettingDef::bool("hovers", "Hover & selection fades", "Every highlight in the app (hovering, selecting, pressing) fades in and out instead of snapping.", true),
            SettingDef::bool("ripple", "Click ripple", "A soft ring in your accent colour spreads from every click.", true),
            SettingDef::bool("smooth", "Smoother motion", "Toggles, opening sections and jumps in a list (like Jump to Present) move slower and eased.", true),
        ]
    }
}

/// See-through window backgrounds (your desktop, or a wallpaper picture
/// found with the wallpaper search), with Windows' Acrylic or Mica blur.
pub struct Transparency;

impl Plugin for Transparency {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: TRANSPARENCY_ID,
            name: TRANSPARENCY_ID,
            description: "See-through backgrounds: show your desktop behind Cruxy, or a wallpaper picture you pick with the wallpaper search below, while text stays solid. Switch between see-through, wallpaper and solid any time. Turning the plugin itself on or off needs a restart.",
            authors: &["Cruxy", "Claude"],
            vencord_equivalent: None,
            default_enabled: false,
        }
    }

    fn settings(&self) -> Vec<SettingDef> {
        vec![
            SettingDef::select(
                "mode",
                "Background",
                "What's behind the chat.",
                "see-through",
                &[("see-through", "See-through (your desktop)"), ("wallpaper", "Wallpaper picture"), ("solid", "Solid (not see-through)")],
            ),
            SettingDef::number("opacity", "Panel opacity", "How solid the panels over the background are: 0.1 is almost invisible, 1 is solid.", 0.55, 0.1, 1.0),
            SettingDef::select(
                "backdrop",
                "Blur (see-through only)",
                "No blur shows the windows behind as they are. Acrylic blurs them. Mica only tints with your wallpaper, it doesn't show windows behind.",
                "none",
                &[("none", "No blur"), ("acrylic", "Acrylic (blurred)"), ("mica", "Mica (wallpaper tint only)")],
            ),
            SettingDef::bool("solidPopups", "Solid popups", "Keep menus, popups and dialogs solid so they're easy to read.", true),
            SettingDef::text("wallpaper", "Wallpaper picture link", "Set by the wallpaper search, or paste any https:// picture link.", "https://...", false),
        ]
    }
}

/// A click-through overlay over your game: who's in your call and who's
/// talking, message pop-ups, what you're playing and your quest progress.
/// It's a window of its own on top (nothing is injected into the game, so
/// anti-cheat has nothing to object to); it shows over windowed and
/// borderless games, not exclusive fullscreen.
pub struct GameOverlay;

impl Plugin for GameOverlay {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: GAME_OVERLAY_ID,
            name: "Game Overlay",
            description: "Discord-style overlay on top of your game: voice bubbles with avatar decorations (animated avatars move while that person talks), a green ring on whoever's talking, mute and deafen badges, the call's cameras and screen shares, message pop-ups, the game you're playing and quest progress, all animated. Press your lock key (Shift + ` until you set another) to unlock it: mute, deafen, camera, Go Live with the game, leave, watch streams, and drag each piece (voice, game & quests, videos) anywhere on its own. It's pure Rust and redraws only when something changes. Nothing is injected into the game, so it's safe with anti-cheat; it shows over windowed and borderless (windowed fullscreen) games, not exclusive fullscreen.",
            authors: &["Cruxy", "Claude"],
            vencord_equivalent: None,
            default_enabled: false,
        }
    }

    fn settings(&self) -> Vec<SettingDef> {
        const CORNERS: [(&str, &str); 4] = [("top-left", "Top left"), ("top-right", "Top right"), ("bottom-left", "Bottom left"), ("bottom-right", "Bottom right")];
        vec![
            SettingDef::select(
                "when",
                "Show the overlay",
                "When the overlay is on screen.",
                "game",
                &[("game", "While a detected game is in front"), ("call", "While a game is in front or you're in a call"), ("always", "Always (for testing)")],
            ),
            SettingDef::select("position", "Voice widget position", "Which corner it sits in. Unlock the overlay to drag each piece anywhere instead.", "top-left", &CORNERS),
            SettingDef::select("avatarSize", "Avatar size", "How big the voice bubbles are.", "large", &[("large", "Large"), ("small", "Small")]),
            SettingDef::select(
                "names",
                "Display names",
                "When the names beside the avatars show.",
                "always",
                &[("always", "Always"), ("speaking", "Only while speaking"), ("never", "Never")],
            ),
            SettingDef::select("users", "Display users", "Who's shown in the voice widget (you always are).", "always", &[("always", "Always"), ("speaking", "Only while speaking")]),
            SettingDef::bool("voice", "Voice widget", "Who's in your call, with a ring around whoever is talking.", true),
            SettingDef::bool("videos", "Cameras & screen shares", "The call's cameras (yours too) and the streams you watch, as video tiles.", true),
            SettingDef::bool("notifications", "Show text chat notifications", "New messages that would notify you pop up in the overlay for a few seconds.", true),
            SettingDef::select(
                "notifyPosition",
                "Notification position",
                "Where message pop-ups show.",
                "bottom-right",
                &[
                    ("top-left", "Top left"),
                    ("top-right", "Top right"),
                    ("bottom-left", "Bottom left"),
                    ("bottom-right", "Bottom right"),
                    ("with", "Under the voice widget"),
                    ("off", "Disabled"),
                ],
            ),
            SettingDef::bool("game", "Game & quests", "What you're playing, and the progress of quests counting right now.", true),
            SettingDef::number("opacity", "Opacity", "How solid the overlay's cards are.", 0.85, 0.3, 1.0),
            SettingDef::number("scale", "Size", "How big the overlay is.", 1.0, 0.7, 1.6),
            SettingDef::number("videoWidth", "Stream size", "How wide streams and cameras are in the overlay. You can also drag a stream's corner while the overlay is unlocked.", 300.0, 200.0, 1280.0),
        ]
    }
}

/// Pick the servers that may notify you; every other server is muted (a
/// real Discord mute, so it applies on your phone too), including servers
/// you join later. Your picks are kept in the plugin's "allowed" value.
pub struct NotificationAllowList;

impl Plugin for NotificationAllowList {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: NOTIFY_ALLOW_ID,
            name: "Server Notifications",
            description: "Choose which servers are allowed to notify you. Every server you don't tick is muted (a real Discord mute, so it applies on your phone too), and so is any server you join later until you tick it. DMs aren't affected. Turning the plugin off leaves the mutes as they are.",
            authors: &["Cruxy", "Claude"],
            vencord_equivalent: None,
            default_enabled: false,
        }
    }

    fn settings(&self) -> Vec<SettingDef> {
        Vec::new()
    }
}

/// Whether the plugin `id` is switched on in the saved `plugins.json`
/// (read before the window exists, which has to be made see-through).
pub fn enabled_in_file(path: &std::path::Path, id: &str) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("plugins")?.get(id)?.get("enabled")?.as_bool())
        .unwrap_or(false)
}

/// Vencord's USRBG: custom profile banners from the USRBG database
/// (usrbg.is-hardly.online), for everyone who set one there.
pub struct Usrbg;

impl Plugin for Usrbg {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: USRBG_ID,
            name: "USRBG",
            description: "Shows the custom profile banners people set in the USRBG database (usrbg.is-hardly.online), Nitro or not. Cruxy downloads the list of who has one when it starts (about 6 MB), then each banner when a profile with one is opened.",
            authors: &["Cruxy", "Claude"],
            vencord_equivalent: Some("USRBG"),
            default_enabled: false,
        }
    }

    fn settings(&self) -> Vec<SettingDef> {
        vec![
            SettingDef::select(
                "nitroFirst",
                "Banner to use",
                "Which banner shows when someone has both a Nitro banner and a USRBG one.",
                "nitro",
                &[("nitro", "Their Nitro banner"), ("usrbg", "Their USRBG banner")],
            ),
            SettingDef::bool("voiceBackground", "Voice backgrounds", "Use USRBG banners as the backgrounds of people's tiles in voice calls too.", true),
        ]
    }
}
