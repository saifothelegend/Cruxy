#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accounts;
mod app;
mod app_icon;
mod cache;
mod clipboard;
mod i18n;
mod quest_video;
mod rpc;
mod games;
mod quest_play;
mod tray;
mod voice_call;
mod camera;
mod golive;
mod audio;
mod backend;
mod browser_locale;
mod demo;
mod diagnostics;
mod emoji;
mod emoji_data;
mod features;
mod login_view;
mod captcha_view;
#[cfg(feature = "memprof")]
mod memprof;
mod embed_view;
mod video_player;
mod net_images;
mod lottie;
mod palette;
mod paths;
mod presence;
mod shortcodes;
mod spellcheck;
mod highlight;
mod hotkey;
#[cfg(target_os = "linux")]
mod linux;
mod markdown;
mod media_copy;
mod store;
mod style;
mod system_fonts;
mod ui;
mod video;
mod window_frame;
mod window_place;

use eframe::egui;

/// mimalloc hands freed memory back to Windows (the default heap mostly
/// keeps it), so the big burst while loading 100+ servers doesn't stay
/// resident for the rest of the session.
#[cfg(not(feature = "memprof"))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
#[cfg(feature = "memprof")]
#[global_allocator]
static GLOBAL: memprof::Prof = memprof::Prof;

/// Window / taskbar icon: the custom app icon if one is picked
/// (src/app_icon.rs), else the Cruxy logo (the .exe gets it from cruxy.rc).
/// eframe sets this one again once the window is up, so it has to be the
/// picked icon from the start.
fn window_icon() -> egui::IconData {
    let dir = paths::config_dir();
    if features::has_app_icon(dir.as_deref()) {
        if let Some(rgba) = dir.as_deref().and_then(app_icon::load) {
            return egui::IconData { rgba, width: app_icon::SIZE, height: app_icon::SIZE };
        }
    }
    match image::load_from_memory(include_bytes!("../assets/cruxy-256.png")) {
        Ok(img) => {
            let rgba = img.to_rgba8();
            egui::IconData { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() }
        }
        Err(_) => egui::IconData::default(),
    }
}

fn main() -> eframe::Result<()> {
    // Before anything (the log, the saved accounts) is written there.
    cache::make_folders_private();
    #[cfg(target_os = "linux")]
    linux::prefer_x11();
    // The uninstaller's "delete my saved login": end every saved session at
    // Discord and forget it, with no window.
    if std::env::args().any(|a| a == "--logout-all") {
        accounts::log_out_all();
        return Ok(());
    }
    diagnostics::tune_allocator();
    diagnostics::init();
    #[cfg(target_os = "linux")]
    linux::init();
    diagnostics::close_other_instances();
    diagnostics::idle::start();
    i18n::init();
    let demo = std::env::args().any(|a| a == "--demo");
    // The network thread and the saved login's session start now, while the
    // window, its GPU context and the fonts are being set up.
    let backend = backend::Backend::spawn(demo);
    let launch = app::Launch::begin(&backend, demo);

    let viewport = egui::ViewportBuilder::default()
        .with_title(if demo { "Cruxy (demo)" } else { "Cruxy" })
        // Linux: matches cruxy.desktop, so the dock shows Cruxy's icon.
        .with_app_id("cruxy")
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([940.0, 560.0])
        .with_icon(window_icon());
    // Discord's desktop app draws its own title bar. On macOS it keeps the
    // window's traffic lights, over the left end of that bar. On Windows it
    // can be Windows' own instead (see window_frame.rs).
    #[cfg(not(target_os = "macos"))]
    let viewport = viewport.with_decorations(cfg!(windows) && features::windows_title_bar(paths::config_dir().as_deref()));
    #[cfg(target_os = "macos")]
    let viewport = viewport.with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false);
    // The Transparency plugin: a see-through window has to be made so.
    let see_through = paths::config_dir().is_some_and(|d| plugins::plugins::fx_plugins::enabled_in_file(&d.join("plugins.json"), plugins::plugins::fx_plugins::TRANSPARENCY_ID));
    // Cruxy: the window can always be see-through (its background stays
    // solid unless the Transparency plugin says otherwise), so the GL surface
    // has an alpha channel, which the game overlay's window needs too, and
    // the Transparency plugin works without a restart.
    let _ = see_through;
    ui::fx::TRANSPARENT_WINDOW.store(cfg!(windows), std::sync::atomic::Ordering::Relaxed);
    let viewport = viewport.with_transparent(cfg!(windows));
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    // Dev aid: CRUXY_DEV_DISPLAY_HZ=200 paces frames that weren't drawn as
    // on a 200 Hz screen, whatever screen the (test) window is on.
    if let Some(hz) = diagnostics::dev_var("CRUXY_DEV_DISPLAY_HZ").ok().and_then(|v| v.parse().ok()) {
        eframe::DISPLAY_HZ.store(hz, std::sync::atomic::Ordering::Relaxed);
    }

    let result = eframe::run_native(
        "Cruxy",
        options,
        Box::new(move |cc| {
            #[cfg(target_os = "linux")]
            {
                linux::keep_x_errors_apart(cc);
                linux::wake_on_quit_request(&cc.egui_ctx);
            }
            #[cfg(target_os = "macos")]
            tray::add_edit_menu();
            Ok(Box::new(app::Cruxy::new(cc, demo, backend, launch)))
        }),
    );
    // No icon left behind in the notification area.
    tray::remove();
    match &result {
        Ok(()) => log::info!("Cruxy exited normally (window closed)"),
        Err(e) => log::error!("Cruxy exited with an error: {e}"),
    }
    result
}
