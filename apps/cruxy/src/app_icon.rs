//! A custom app icon: an icon picked from the online search (Iconify,
//! src/ui/icon_picker.rs) or a picture of your own, used in place of
//! Cruxy's logo for the window, the taskbar button, the notification-area
//! icon and (on Windows) the Start menu, desktop and pinned shortcuts.
//!
//! The icon is drawn once at 256 px and kept in the config folder
//! (`app-icon.png`, plus `app-icon.ico` for the shortcuts); the prefs say
//! which icon it is.

use eframe::egui::{self, Color32};
use resvg::tiny_skia::{FillRule, IntSize, Paint, PathBuilder, Pixmap, PixmapPaint, Transform};
use resvg::usvg::{self, TreeParsing};
use std::path::{Path, PathBuf};

/// The size the icon is drawn at (the largest an .ico holds).
pub const SIZE: u32 = 256;
const PNG: &str = "app-icon.png";
const ICO: &str = "app-icon.ico";
/// The picked SVG, kept to draw it again on another background.
const SVG: &str = "app-icon.svg";

/// A one-colour icon (drawn in `currentColor`): it gets a background tile.
pub fn is_mono(svg: &[u8]) -> bool {
    String::from_utf8_lossy(svg).contains("currentColor")
}

/// An SVG drawn into an `n` x `n` pixmap, centred, one-colour parts in white.
fn svg_pixmap(svg: &[u8], n: u32) -> Option<Pixmap> {
    // Iconify's files are 1em x 1em: their viewBox gives the real shape.
    let text = String::from_utf8_lossy(svg).replace("currentColor", "#ffffff").replace(" width=\"1em\"", "").replace(" height=\"1em\"", "");
    let mut tree = usvg::Tree::from_data(text.as_bytes(), &usvg::Options::default()).ok()?;
    let size = tree.size.to_int_size().scale_to(IntSize::from_wh(n, n)?);
    tree.size = size.to_size();
    let mut pm = Pixmap::new(n, n)?;
    let (dx, dy) = ((n - size.width().min(n)) as f32 / 2.0, (n - size.height().min(n)) as f32 / 2.0);
    resvg::Tree::from_usvg(&tree).render(Transform::from_translate(dx, dy), &mut pm.as_mut());
    Some(pm)
}

/// How much of the square an SVG covers (0 to 1), drawn small.
pub fn coverage(svg: &[u8]) -> f32 {
    let Some(pm) = svg_pixmap(svg, 32) else { return 0.0 };
    pm.pixels().iter().map(|p| p.alpha() as f32 / 255.0).sum::<f32>() / (32.0 * 32.0)
}

/// A rounded square over the whole pixmap (the corners 22 % of the side,
/// like a phone's app icons).
fn tile(pm: &mut Pixmap, c: Color32) {
    let n = pm.width() as f32;
    let r = n * 0.22;
    let k = r * 0.4477; // how far a quarter circle's control points sit from its corner
    let mut pb = PathBuilder::new();
    pb.move_to(r, 0.0);
    pb.line_to(n - r, 0.0);
    pb.cubic_to(n - k, 0.0, n, k, n, r);
    pb.line_to(n, n - r);
    pb.cubic_to(n, n - k, n - k, n, n - r, n);
    pb.line_to(r, n);
    pb.cubic_to(k, n, 0.0, n - k, 0.0, n - r);
    pb.line_to(0.0, r);
    pb.cubic_to(0.0, k, k, 0.0, r, 0.0);
    pb.close();
    let Some(path) = pb.finish() else { return };
    let mut paint = Paint::default();
    paint.set_color_rgba8(c.r(), c.g(), c.b(), 255);
    paint.anti_alias = true;
    pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

/// Straight (not premultiplied) RGBA of a pixmap.
fn rgba_of(pm: &Pixmap) -> Vec<u8> {
    pm.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }).collect()
}

/// The icon for an SVG at `n` px: on a rounded tile of `bg` (the glyph at
/// 62 %), or the SVG alone filling the square.
pub fn compose(svg: &[u8], bg: Option<Color32>, n: u32) -> Option<Vec<u8>> {
    let Some(bg) = bg else { return svg_pixmap(svg, n).map(|pm| rgba_of(&pm)) };
    let mut pm = Pixmap::new(n, n)?;
    tile(&mut pm, bg);
    let g = ((n as f32) * 0.62).round() as u32;
    let glyph = svg_pixmap(svg, g)?;
    let at = ((n - g) / 2) as i32;
    pm.draw_pixmap(at, at, glyph.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    Some(rgba_of(&pm))
}

/// A picture of your own as an icon: the middle square of it at [`SIZE`].
pub fn from_picture(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?.into_rgba8();
    let (w, h) = img.dimensions();
    let s = w.min(h);
    if s == 0 {
        return Err("The picture is empty".into());
    }
    let square = image::imageops::crop_imm(&img, (w - s) / 2, (h - s) / 2, s, s).to_image();
    Ok(scaled(square.as_raw(), s, SIZE))
}

/// RGBA at `from` px resized to `to` px, done on premultiplied colours so
/// see-through edges don't get dark fringes.
pub fn scaled(rgba: &[u8], from: u32, to: u32) -> Vec<u8> {
    if from == to {
        return rgba.to_vec();
    }
    let pre: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| {
        let a = p[3] as u32;
        [(p[0] as u32 * a / 255) as u8, (p[1] as u32 * a / 255) as u8, (p[2] as u32 * a / 255) as u8, p[3]]
    }).collect();
    let Some(img) = image::RgbaImage::from_raw(from, from, pre) else { return vec![0; (to * to * 4) as usize] };
    let out = image::imageops::resize(&img, to, to, image::imageops::FilterType::Lanczos3);
    out.into_raw().chunks_exact(4).flat_map(|p| {
        let a = p[3] as u32;
        if a == 0 {
            return [0, 0, 0, 0];
        }
        let un = |c: u8| ((c as u32 * 255 + a / 2) / a).min(255) as u8;
        [un(p[0]), un(p[1]), un(p[2]), p[3]]
    }).collect()
}

fn png(rgba: &[u8], n: u32) -> Option<Vec<u8>> {
    let img = image::RgbaImage::from_raw(n, n, rgba.to_vec())?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// An .ico of PNG images (Windows Vista and later read those) at the sizes
/// Explorer and the taskbar use.
pub fn ico(rgba: &[u8]) -> Option<Vec<u8>> {
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 128, 256];
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| png(&scaled(rgba, SIZE, s), s)).collect::<Option<_>>()?;
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, data) in sizes.iter().zip(&images) {
        let side = if *s >= 256 { 0 } else { *s as u8 };
        out.extend_from_slice(&[side, side, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for data in images {
        out.extend_from_slice(&data);
    }
    Some(out)
}

/// Keep the icon (and the SVG it came from, if any) in the config folder.
pub fn save(dir: &Path, rgba: &[u8], svg: Option<&[u8]>) -> Result<PathBuf, String> {
    let png = png(rgba, SIZE).ok_or("Couldn't encode the icon")?;
    let ico = ico(rgba).ok_or("Couldn't encode the icon")?;
    std::fs::write(dir.join(PNG), png).map_err(|e| e.to_string())?;
    let ico_path = dir.join(ICO);
    std::fs::write(&ico_path, ico).map_err(|e| e.to_string())?;
    match svg {
        Some(svg) => std::fs::write(dir.join(SVG), svg).map_err(|e| e.to_string())?,
        None => {
            let _ = std::fs::remove_file(dir.join(SVG));
        }
    }
    Ok(ico_path)
}

/// The kept SVG, to draw it again on another background.
pub fn saved_svg(dir: &Path) -> Option<Vec<u8>> {
    std::fs::read(dir.join(SVG)).ok()
}

/// The kept icon, RGBA at [`SIZE`].
pub fn load(dir: &Path) -> Option<Vec<u8>> {
    let img = image::load_from_memory(&std::fs::read(dir.join(PNG)).ok()?).ok()?.into_rgba8();
    (img.width() == SIZE && img.height() == SIZE).then(|| img.into_raw())
}

/// At start: the kept icon again, if one was picked (`shortcuts`: put it
/// back on shortcuts an update of Cruxy pointed at the exe again).
pub fn restore(ctx: &egui::Context, dir: &Path, shortcuts: bool) {
    match load(dir) {
        Some(rgba) => apply(ctx, 0, Some(&rgba), Some(dir.join(ICO)), shortcuts),
        None => log::warn!("app icon: the picked icon is missing; using Cruxy's"),
    }
}

/// Use the icon (`None`: Cruxy's own logo again) for the window, its
/// taskbar button and the notification-area icon; with `shortcuts`, for
/// the Start menu, desktop and pinned taskbar shortcuts too.
pub fn apply(ctx: &egui::Context, hwnd: isize, icon: Option<&[u8]>, ico: Option<PathBuf>, shortcuts: bool) {
    #[cfg(windows)]
    {
        let _ = ctx;
        crate::tray::set_custom_icon(hwnd, icon);
        if shortcuts {
            win::set_shortcut_icons(ico);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, ico, shortcuts);
        let data = match icon {
            Some(rgba) => egui::IconData { rgba: rgba.to_vec(), width: SIZE, height: SIZE },
            None => match image::load_from_memory(include_bytes!("../assets/cruxy-256.png")) {
                Ok(img) => {
                    let img = img.into_rgba8();
                    egui::IconData { width: img.width(), height: img.height(), rgba: img.into_raw() }
                }
                Err(_) => return,
            },
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(std::sync::Arc::new(data))));
    }
}

#[cfg(windows)]
mod win {
    use std::path::PathBuf;
    use windows::core::{Interface, GUID, HSTRING};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READWRITE};
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_RoamingAppData, IShellLinkW, SHChangeNotify, SHGetKnownFolderPath, ShellLink, KNOWN_FOLDER_FLAG, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

    fn known_folder(id: &GUID) -> Option<PathBuf> {
        // SAFETY: the returned string is copied, then freed as the API requires.
        unsafe {
            let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            s.map(PathBuf::from)
        }
    }

    /// The shortcuts the setup makes (and the taskbar pin made from one).
    fn links() -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(p) = known_folder(&FOLDERID_Programs) {
            out.push(p.join("Cruxy.lnk"));
        }
        if let Some(p) = known_folder(&FOLDERID_Desktop) {
            out.push(p.join("Cruxy.lnk"));
        }
        if let Some(p) = known_folder(&FOLDERID_RoamingAppData) {
            out.push(p.join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar\Cruxy.lnk"));
        }
        out.into_iter().filter(|p| p.exists()).collect()
    }

    /// Point Cruxy's shortcuts at the icon file (`None`: the exe's own icon
    /// again), on a thread of its own (COM, and Explorer can be slow).
    pub fn set_shortcut_icons(ico: Option<PathBuf>) {
        let _ = std::thread::Builder::new().name("cruxy-shortcut-icons".into()).spawn(move || {
            let Ok(exe) = std::env::current_exe() else { return };
            let changed = point_links(&links(), &ico.unwrap_or(exe));
            if changed > 0 {
                // SAFETY: a notification with no item lists.
                unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
                log::info!("app icon: {changed} shortcut(s) updated");
            }
        });
    }

    /// Set each shortcut's icon to `icon` (left alone where it already is).
    /// How many changed.
    pub(super) fn point_links(links: &[PathBuf], icon: &std::path::Path) -> usize {
        let wide = HSTRING::from(icon.as_os_str());
        let mut changed = 0;
        // SAFETY: plain COM calls on this thread, with valid strings.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            for link in links {
                let done = (|| -> windows::core::Result<bool> {
                    let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                    let file: IPersistFile = sl.cast()?;
                    let path = HSTRING::from(link.as_os_str());
                    file.Load(&path, STGM_READWRITE)?;
                    if icon_of(&sl).is_some_and(|(now, index)| index == 0 && now.eq_ignore_ascii_case(&icon.to_string_lossy())) {
                        return Ok(false);
                    }
                    sl.SetIconLocation(&wide, 0)?;
                    file.Save(&path, true)?;
                    Ok(true)
                })();
                match done {
                    Ok(true) => changed += 1,
                    Ok(false) => {}
                    Err(e) => log::warn!("app icon: couldn't update a shortcut ({e})"),
                }
            }
        }
        changed
    }

    /// A shortcut's icon: (file, index).
    unsafe fn icon_of(sl: &IShellLinkW) -> Option<(String, i32)> {
        let mut now = [0u16; 1024];
        let mut index = 0;
        sl.GetIconLocation(&mut now, &mut index).ok()?;
        let len = now.iter().position(|&c| c == 0).unwrap_or(now.len());
        Some((String::from_utf16_lossy(&now[..len]), index))
    }

    /// A shortcut's icon as read back from its file (for tests).
    #[cfg(test)]
    pub(super) fn read_icon(link: &std::path::Path) -> Option<(String, i32)> {
        // SAFETY: as above.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            let file: IPersistFile = sl.cast().ok()?;
            file.Load(&HSTRING::from(link.as_os_str()), STGM_READWRITE).ok()?;
            icon_of(&sl)
        }
    }

    /// A shortcut to `target` (for tests).
    #[cfg(test)]
    pub(super) fn make_link(link: &std::path::Path, target: &std::path::Path) -> windows::core::Result<()> {
        // SAFETY: as above.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            sl.SetPath(&HSTRING::from(target.as_os_str()))?;
            sl.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)?;
            let file: IPersistFile = sl.cast()?;
            file.Save(&HSTRING::from(link.as_os_str()), true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONO: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24"><path fill="currentColor" d="M2 2h20v20H2z"/></svg>"#;
    const COLOUR: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 32 32"><circle cx="16" cy="16" r="16" fill="#ffb02e"/></svg>"##;

    fn px(rgba: &[u8], n: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * n + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    #[test]
    fn a_one_colour_icon_is_white_on_its_tile() {
        assert!(is_mono(MONO.as_bytes()) && !is_mono(COLOUR.as_bytes()));
        assert!(coverage(MONO.as_bytes()) > 0.5);
        assert_eq!(coverage(b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"></svg>"), 0.0);
        let n = 64;
        let rgba = compose(MONO.as_bytes(), Some(Color32::from_rgb(120, 40, 200)), n).unwrap();
        assert_eq!(px(&rgba, n, 32, 32), [255, 255, 255, 255], "the glyph in the middle");
        assert_eq!(px(&rgba, n, 4, 32), [120, 40, 200, 255], "the tile around it");
        assert_eq!(px(&rgba, n, 0, 0)[3], 0, "rounded corners");
    }

    #[test]
    fn a_colourful_icon_fills_the_square_without_a_tile() {
        let n = 64;
        let rgba = compose(COLOUR.as_bytes(), None, n).unwrap();
        assert_eq!(px(&rgba, n, 32, 32), [0xff, 0xb0, 0x2e, 255]);
        assert_eq!(px(&rgba, n, 1, 1)[3], 0);
    }

    #[test]
    fn a_picture_is_cropped_to_its_middle_square() {
        let mut img = image::RgbaImage::new(300, 100);
        for (x, _, p) in img.enumerate_pixels_mut() {
            *p = if (100..200).contains(&x) { image::Rgba([0, 200, 0, 255]) } else { image::Rgba([200, 0, 0, 255]) };
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let rgba = from_picture(&bytes.into_inner()).unwrap();
        assert_eq!(rgba.len(), (SIZE * SIZE * 4) as usize);
        assert_eq!(px(&rgba, SIZE, 5, 128), [0, 200, 0, 255]);
        assert_eq!(px(&rgba, SIZE, 250, 128), [0, 200, 0, 255]);
    }

    #[test]
    fn the_ico_holds_every_size_and_reads_back() {
        let rgba = compose(MONO.as_bytes(), Some(Color32::from_rgb(10, 120, 250)), SIZE).unwrap();
        let ico = ico(&rgba).unwrap();
        assert_eq!(&ico[..4], &[0, 0, 1, 0]);
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]), 9);
        // The last entry is the 256 px one (written as 0) and points at a PNG.
        let e = 6 + 16 * 8;
        assert_eq!(ico[e], 0);
        let off = u32::from_le_bytes(ico[e + 12..e + 16].try_into().unwrap()) as usize;
        assert_eq!(&ico[off..off + 4], b"\x89PNG");
        let dir = std::env::temp_dir().join(format!("cruxy-icon-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        save(&dir, &rgba, Some(MONO.as_bytes())).unwrap();
        assert_eq!(load(&dir).unwrap(), rgba);
        assert_eq!(saved_svg(&dir).unwrap(), MONO.as_bytes());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn shortcuts_point_at_the_icon_and_back() {
        let dir = std::env::temp_dir().join(format!("cruxy-link-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = std::env::current_exe().unwrap();
        let link = dir.join("Cruxy.lnk");
        win::make_link(&link, &exe).unwrap();
        let ico = dir.join("app-icon.ico");
        let links = vec![link.clone()];
        assert_eq!(win::point_links(&links, &ico), 1);
        assert_eq!(win::read_icon(&link).unwrap(), (ico.to_string_lossy().into_owned(), 0));
        // Already pointing there: left alone.
        assert_eq!(win::point_links(&links, &ico), 0);
        assert_eq!(win::point_links(&links, &exe), 1);
        assert_eq!(win::read_icon(&link).unwrap().0.to_lowercase(), exe.to_string_lossy().to_lowercase());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
