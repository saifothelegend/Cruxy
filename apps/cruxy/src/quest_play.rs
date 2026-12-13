//! Cruxy: detected games in your presence, and play / stream quests counted
//! while the quest's game really runs (as Discord's desktop app counts them:
//! a heartbeat to `/quests/{id}/heartbeat` every half minute while you play,
//! and a last one when you stop).

use crate::app::Cruxy;
use crate::backend::Command;
use discord::model::Id;
use serde_json::json;
use std::time::{Duration, Instant};

/// `rpc_activities` keys for detected games (Rich Presence sockets are small numbers).
const GAME_KEY: u64 = 1 << 62;
/// How often play time is reported.
const BEAT: Duration = Duration::from_secs(30);

impl Cruxy {
    /// Detected games go into the activities beside the Rich Presence ones;
    /// a game that reports itself over Rich Presence keeps its richer activity.
    pub fn merge_detected_games(&mut self) {
        self.rpc_activities.retain(|k, _| *k < GAME_KEY);
        let reported: Vec<String> = self.rpc_activities.values().map(|(id, _)| id.clone()).collect();
        for g in &self.running_games {
            if reported.contains(&g.app_id) {
                continue;
            }
            self.rpc_activities.insert(GAME_KEY | g.pid as u64, (g.app_id.clone(), json!({ "timestamps": { "start": g.started_ms } })));
        }
    }

    /// Every frame: report play / stream time on the accepted quests whose game is running.
    pub fn quest_tick(&mut self) {
        if self.quest_beat.is_some_and(|t| t.elapsed() < BEAT) {
            return;
        }
        self.quest_beat = Some(Instant::now());
        let Some(Ok(list)) = &self.quests else {
            if !self.running_games.is_empty() && self.quests.is_none() {
                self.backend.send(Command::FetchQuests);
            }
            return;
        };
        let running: Vec<u64> = self.running_games.iter().filter_map(|g| g.app_id.parse().ok()).collect();
        let stream_key = self.go_live.as_ref().map(|g| g.key.clone());
        let mut now: Vec<(Id, serde_json::Value)> = Vec::new();
        for q in &list.quests {
            let expired = chrono::DateTime::parse_from_rfc3339(&q.config.expires_at).is_ok_and(|e| e < chrono::Utc::now());
            if !q.enrolled() || q.completed() || expired {
                continue;
            }
            let Some(task) = q.task() else { continue };
            let Some(app) = q.task_apps().into_iter().find(|a| running.contains(&a.0)) else { continue };
            match task.kind.as_str() {
                "PLAY_ON_DESKTOP" => now.push((q.id, json!({ "application_id": app.0.to_string(), "terminal": false }))),
                "STREAM_ON_DESKTOP" => {
                    if let Some(key) = &stream_key {
                        now.push((q.id, json!({ "stream_key": key, "terminal": false })));
                    }
                }
                _ => {}
            }
        }
        // Quests that were counting and stopped (the game closed, the stream
        // ended): a last, terminal heartbeat.
        for (quest, mut body) in std::mem::take(&mut self.quests_counting) {
            if !now.iter().any(|(q, _)| *q == quest) {
                body["terminal"] = json!(true);
                log::info!("quests: {quest} stopped counting");
                self.backend.send(Command::QuestHeartbeat { quest, body });
            }
        }
        for (quest, body) in &now {
            self.backend.send(Command::QuestHeartbeat { quest: *quest, body: body.clone() });
        }
        self.quests_counting = now;
    }

    /// Discord's answer to a heartbeat: the quest's new progress.
    pub fn on_quest_progress(&mut self, quest: Id, status: Option<discord::commerce::QuestUserStatus>, error: Option<String>) {
        if let Some(e) = error {
            log::warn!("quests: heartbeat for {quest} refused: {e}");
            return;
        }
        let Some(Ok(list)) = &mut self.quests else { return };
        let Some(q) = list.quests.iter_mut().find(|q| q.id == quest) else { return };
        if let Some(s) = status.filter(|s| s.enrolled_at.is_some() || !s.progress.is_empty()) {
            q.user_status = Some(s);
        }
        let name = q.config.messages.quest_name.clone();
        log::info!("quests: {name} at {:.0}%", q.progress() * 100.0);
        if q.completed() && self.quests_done_seen.insert(quest.0) {
            let text = crate::i18n::trf("Quest complete: {name}! Claim your reward under Quests.", &[("name", &name)]).to_string();
            crate::tray::notify("Cruxy", &text);
            self.toast(text, false);
            self.quests_counting.retain(|(q, _)| *q != quest);
        }
    }
}
