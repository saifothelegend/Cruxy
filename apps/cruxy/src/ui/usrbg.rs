//! The USRBG plugin (Vencord's): custom profile banners from the USRBG
//! database. Its list of who has a banner (`/users`: the storage address
//! plus a version tag per user ID) is downloaded once a run, in the
//! background, when the plugin is on; a banner itself is a plain picture at
//! `{endpoint}/{bucket}/{prefix}{user id}?{tag}`, loaded like any other.

use eframe::egui;
use plugins::plugins::fx_plugins::USRBG_ID;
use plugins::PluginHost;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LIST_URL: &str = "https://usrbg.is-hardly.online/users";
/// The list is about 6 MB; anything far bigger isn't it.
const MAX_LIST: usize = 64 * 1024 * 1024;
/// After a failed download, wait this long before trying again.
const RETRY: Duration = Duration::from_secs(600);

struct List {
    /// `{endpoint}/{bucket}/{prefix}`
    base: String,
    users: HashMap<u64, String>,
}

enum State {
    Idle,
    Loading,
    Ready(Arc<List>),
    Failed(Instant),
}

static STATE: Mutex<State> = Mutex::new(State::Idle);

/// Reads the list's JSON: `{"endpoint", "bucket", "prefix", "users": {id: tag}}`.
fn parse(bytes: &[u8]) -> Result<List, String> {
    let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let (endpoint, bucket, prefix) = (s("endpoint"), s("bucket"), s("prefix"));
    if !endpoint.starts_with("https://") || bucket.is_empty() {
        return Err("not a USRBG list".into());
    }
    let users = v["users"]
        .as_object()
        .map(|o| {
            o.iter()
                .filter_map(|(id, tag)| Some((id.parse::<u64>().ok()?, tag.as_str()?.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>())))
                .collect()
        })
        .unwrap_or_default();
    Ok(List { base: format!("{}/{bucket}/{prefix}", endpoint.trim_end_matches('/')), users })
}

fn download() -> Result<List, String> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(60)).user_agent("Cruxy").build().map_err(|e| e.to_string())?;
        let mut resp = client.get(LIST_URL).send().await.and_then(|r| r.error_for_status()).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > MAX_LIST {
                return Err("the USRBG list is too big".into());
            }
        }
        parse(&bytes)
    })
}

/// The list, once it's here.
fn list() -> Option<Arc<List>> {
    match &*STATE.lock().ok()? {
        State::Ready(l) => Some(l.clone()),
        _ => None,
    }
}

/// Once a frame: while the plugin is on, gets the list (once a run, or
/// again a while after a failed try).
pub fn warm(ctx: &egui::Context, plugins: &PluginHost) {
    if plugins.enabled(USRBG_ID).is_none() {
        return;
    }
    let Ok(mut st) = STATE.lock() else { return };
    match &*st {
        State::Ready(_) | State::Loading => return,
        State::Failed(at) if at.elapsed() < RETRY => return,
        _ => {}
    }
    *st = State::Loading;
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new().name("cruxy-usrbg".into()).spawn(move || {
        let result = download();
        if let Err(e) = &result {
            log::warn!("USRBG: couldn't load the banner list: {e}");
        }
        if let Ok(mut st) = STATE.lock() {
            *st = match result {
                Ok(l) => State::Ready(Arc::new(l)),
                Err(_) => State::Failed(Instant::now()),
            };
        }
        ctx.request_repaint();
    });
}

/// The banner to show for `user`: their USRBG one when the plugin is on and
/// they have one (unless their own Discord banner comes first, as set), else
/// `discord`. `voice`: for a call's tile (the plugin's "Voice backgrounds").
pub fn banner(plugins: &PluginHost, user: u64, discord: Option<String>, voice: bool) -> Option<String> {
    let Some(entry) = plugins.enabled(USRBG_ID) else { return discord };
    let s = &entry.settings;
    if voice && !s.bool("voiceBackground") {
        return discord;
    }
    if discord.is_some() && s.text("nitroFirst") != "usrbg" {
        return discord;
    }
    let Some(l) = list() else { return discord };
    match l.users.get(&user) {
        Some(tag) => Some(format!("{}{user}?{tag}", l.base)),
        None => discord,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_reads_into_banner_addresses() {
        let l = parse(br#"{"endpoint":"https://usrbg.is-hardly.online","bucket":"usrbg","prefix":"v2/","users":{"1424253741661552733":"15a4","x":"1","5":"a/b"}}"#).unwrap();
        assert_eq!(l.base, "https://usrbg.is-hardly.online/usrbg/v2/");
        assert_eq!(l.users.get(&1424253741661552733).map(String::as_str), Some("15a4"));
        // (Tags keep only letters and digits.)
        assert_eq!(l.users.get(&5).map(String::as_str), Some("ab"));
        assert_eq!(l.users.len(), 2);
        assert!(parse(br#"{"endpoint":"http://x","bucket":"b","users":{}}"#).is_err());
    }
}
