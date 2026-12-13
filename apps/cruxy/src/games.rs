//! Cruxy: running-game detection, as Discord's desktop app does it.
//!
//! Discord publishes the games it recognises (`GET /applications/detectable`:
//! each game's application ID, name and executables). That list is fetched
//! without your login (cached for a day), and every few seconds the running
//! processes are matched against it by the end of their path, so
//! `C:\Games\Riot Games\VALORANT\live\VALORANT.exe` matches `valorant.exe`
//! and `…\steamapps\common\Terraria\Terraria.exe` matches `terraria/terraria.exe`.
//! A matched game goes into your presence as "Playing …" (like a game that
//! reports itself over Rich Presence) and lets quests count its play time.

use serde::Deserialize;
use std::collections::HashMap;
use std::time::Duration;

/// How often the running processes are looked at.
const SCAN: Duration = Duration::from_secs(10);
/// The game list is fetched again after this long.
const LIST_MAX_AGE: Duration = Duration::from_secs(24 * 3600);
const LIST_URL: &str = "https://discord.com/api/v9/applications/detectable";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub app_id: String,
    pub name: String,
    pub pid: u32,
    /// When the process started (Unix ms).
    pub started_ms: i64,
    /// Every process of the game (a game's window may belong to a child).
    pub pids: Vec<u32>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct Executable {
    os: String,
    name: String,
    is_launcher: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
struct App {
    id: String,
    name: String,
    executables: Vec<Executable>,
}

/// The detectable games, by an executable's file name (lowercase).
#[derive(Default)]
pub struct Index {
    /// file name → (path tail that must match, app id, app name)
    by_file: HashMap<String, Vec<(String, String, String)>>,
}

impl Index {
    fn build(apps: Vec<App>) -> Self {
        let mut by_file: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
        for app in apps {
            for exe in app.executables.into_iter().filter(|e| e.os == "win32" && !e.is_launcher) {
                // ">name" in Discord's list means "exactly this file", which the
                // tail match already does.
                let tail = exe.name.trim_start_matches('>').replace('\\', "/").to_lowercase();
                let Some(file) = tail.rsplit('/').next().filter(|f| !f.is_empty()).map(String::from) else { continue };
                by_file.entry(file).or_default().push((tail, app.id.clone(), app.name.clone()));
            }
        }
        Index { by_file }
    }

    pub fn len(&self) -> usize {
        self.by_file.len()
    }

    /// The game a process with this full path is, if any.
    pub fn find(&self, path: &str) -> Option<(&str, &str)> {
        let path = path.replace('\\', "/").to_lowercase();
        let file = path.rsplit('/').next()?;
        let candidates = self.by_file.get(file)?;
        // The most specific pattern that matches wins (a folder + file over a bare file).
        candidates
            .iter()
            .filter(|(tail, _, _)| path == *tail || path.ends_with(&format!("/{tail}")))
            .max_by_key(|(tail, _, _)| tail.len())
            .map(|(_, id, name)| (id.as_str(), name.as_str()))
    }
}

fn list_cache() -> Option<std::path::PathBuf> {
    crate::paths::cache_dir().map(|d| d.join("cruxy-detectable.json"))
}

/// Discord's game list: the cached copy when it's fresh, else downloaded (no
/// login is sent), else the stale copy.
async fn load_index() -> Option<Index> {
    let cache = list_cache();
    let fresh = cache.as_ref().and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|age| age < LIST_MAX_AGE);
    let parse = |bytes: &[u8]| serde_json::from_slice::<Vec<App>>(bytes).ok().map(Index::build);
    if fresh {
        if let Some(idx) = cache.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| parse(&b)) {
            return Some(idx);
        }
    }
    let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().ok()?;
    match client.get(LIST_URL).send().await.and_then(|r| r.error_for_status()) {
        Ok(r) => match r.bytes().await {
            Ok(bytes) => {
                if let Some(idx) = parse(&bytes) {
                    if let Some(p) = &cache {
                        let _ = std::fs::write(p, &bytes);
                    }
                    return Some(idx);
                }
                log::warn!("games: Discord's game list didn't parse");
            }
            Err(e) => log::warn!("games: couldn't download Discord's game list: {e}"),
        },
        Err(e) => log::warn!("games: couldn't download Discord's game list: {e}"),
    }
    cache.and_then(|p| std::fs::read(p).ok()).and_then(|b| parse(&b))
}

/// Watch for games starting and stopping; `on_change` gets the full list
/// each time it changes (and once at the start).
pub async fn watch<F>(on_change: F)
where
    F: Fn(Vec<Detected>) + Send + 'static,
{
    let mut idx = None;
    let mut last: Option<Vec<Detected>> = None;
    loop {
        if idx.is_none() {
            idx = load_index().await.map(std::sync::Arc::new);
            match &idx {
                Some(i) => log::info!("games: watching for {} known game executables", i.len()),
                None => {
                    tokio::time::sleep(Duration::from_secs(120)).await;
                    continue;
                }
            }
        }
        let Some(i) = idx.clone() else { continue };
        let found = tokio::task::spawn_blocking(move || scan(&i)).await.unwrap_or_default();
        if last.as_ref() != Some(&found) {
            let names: Vec<&str> = found.iter().map(|d| d.name.as_str()).collect();
            log::info!("games: running {:?}", names);
            on_change(found.clone());
            last = Some(found);
        }
        tokio::time::sleep(SCAN).await;
    }
}

/// The detected games among the running processes, one per game (its
/// earliest process), in a stable order.
pub fn scan(idx: &Index) -> Vec<Detected> {
    let mut best: HashMap<String, Detected> = HashMap::new();
    for (pid, path, started_ms) in processes() {
        let Some((id, name)) = idx.find(&path) else { continue };
        match best.get_mut(id) {
            Some(old) => {
                old.pids.push(pid);
                if started_ms < old.started_ms {
                    (old.pid, old.started_ms) = (pid, started_ms);
                }
            }
            None => drop(best.insert(id.to_string(), Detected { app_id: id.to_string(), name: name.to_string(), pid, started_ms, pids: vec![pid] })),
        }
    }
    let mut out: Vec<Detected> = best.into_values().map(|mut d| { d.pids.sort_unstable(); d }).collect();
    out.sort_by(|a, b| a.started_ms.cmp(&b.started_ms).then(a.app_id.cmp(&b.app_id)));
    out
}

/// The process ID that owns the foreground window (0 when unknown).
#[cfg(windows)]
pub fn foreground_pid() -> u32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    // SAFETY: plain queries; a null window gives pid 0.
    unsafe {
        let w = GetForegroundWindow();
        if w.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        pid
    }
}

#[cfg(not(windows))]
pub fn foreground_pid() -> u32 {
    0
}

/// Every process: (pid, full path or file name, start time in Unix ms).
#[cfg(windows)]
fn processes() -> Vec<(u32, String, i64)> {
    #[repr(C)]
    struct Entry {
        size: u32,
        usage: u32,
        pid: u32,
        default_heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        exe: [u16; 260],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
        fn Process32FirstW(snapshot: isize, entry: *mut Entry) -> i32;
        fn Process32NextW(snapshot: isize, entry: *mut Entry) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn CloseHandle(handle: isize) -> i32;
        fn GetProcessTimes(process: isize, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn QueryFullProcessImageNameW(process: isize, flags: u32, name: *mut u16, size: *mut u32) -> i32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    let me = std::process::id();
    let mut out = Vec::new();
    // SAFETY: a process snapshot walked with a correctly sized entry and
    // closed; each process handle is checked, only queried, and closed.
    unsafe {
        let snap = CreateToolhelp32Snapshot(2, 0);
        if snap == -1 {
            return out;
        }
        let mut e: Entry = std::mem::zeroed();
        e.size = std::mem::size_of::<Entry>() as u32;
        let mut more = Process32FirstW(snap, &mut e);
        while more != 0 {
            if e.pid != 0 && e.pid != 4 && e.pid != me {
                let len = e.exe.iter().position(|c| *c == 0).unwrap_or(e.exe.len());
                let mut path = String::from_utf16_lossy(&e.exe[..len]);
                let mut started = 0i64;
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.pid);
                if h != 0 {
                    let mut buf = [0u16; 1024];
                    let mut n = buf.len() as u32;
                    if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0 {
                        path = String::from_utf16_lossy(&buf[..n as usize]);
                    }
                    let (mut c, mut x, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
                    if GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u) != 0 && c > 0 {
                        // FILETIME (100 ns since 1601) → Unix ms.
                        started = (c / 10_000) as i64 - 11_644_473_600_000;
                    }
                    CloseHandle(h);
                }
                if started <= 0 {
                    started = chrono::Utc::now().timestamp_millis();
                }
                out.push((e.pid, path, started));
            }
            more = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    out
}

#[cfg(not(windows))]
fn processes() -> Vec<(u32, String, i64)> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idx() -> Index {
        let apps: Vec<App> = serde_json::from_value(serde_json::json!([
            { "id": "1", "name": "VALORANT", "executables": [{ "os": "win32", "name": "valorant.exe", "is_launcher": false }, { "os": "win32", "name": "riotclientservices.exe", "is_launcher": true }] },
            { "id": "2", "name": "Terraria", "executables": [{ "os": "win32", "name": "terraria/terraria.exe", "is_launcher": false }] },
            { "id": "3", "name": "Other Terraria", "executables": [{ "os": "win32", "name": "terraria.exe", "is_launcher": false }] },
            { "id": "4", "name": "Mac only", "executables": [{ "os": "darwin", "name": "mac.app", "is_launcher": false }] }
        ]))
        .unwrap();
        Index::build(apps)
    }

    #[test]
    fn matches_by_path_tail_case_insensitively() {
        let i = idx();
        assert_eq!(i.find(r"C:\Riot Games\VALORANT\live\VALORANT.exe").map(|x| x.1), Some("VALORANT"));
        // A folder + file pattern beats a bare file name.
        assert_eq!(i.find(r"D:\steamapps\common\Terraria\Terraria.exe").map(|x| x.0), Some("2"));
        assert_eq!(i.find(r"D:\elsewhere\Terraria.exe").map(|x| x.0), Some("3"));
        // Launchers and other platforms don't count, nor do partial names.
        assert_eq!(i.find(r"C:\Riot Games\Riot Client\RiotClientServices.exe"), None);
        assert_eq!(i.find(r"C:\x\mac.app"), None);
        assert_eq!(i.find(r"C:\x\notvalorant.exe"), None);
    }
}
