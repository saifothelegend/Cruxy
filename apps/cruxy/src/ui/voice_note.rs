//! Voice messages: the composer's recording bar, and the player for voice
//! messages in chat (a round play button, the waveform, the time and the
//! playback speed, like Discord's).

use super::chat::UiAction;
use crate::app::Cruxy;
use crate::style::{icon, icon_font};
use discord::model::{Attachment, Id};
use eframe::egui::{self, pos2, vec2, Align2, Color32, CursorIcon, FontId, Key, Modifiers, Rect, Rounding, Sense, Stroke, Ui};
use std::time::Duration;

/// Discord's red for "recording".
const RED: Color32 = Color32::from_rgb(0xf2, 0x3f, 0x43);

impl Cruxy {
    /// The composer's mic button: may voice messages be sent here?
    pub(super) fn voice_notes_allowed(&self, ch: Id) -> bool {
        let perms = self.store.channels.get(&ch).and_then(|c| self.store.channel_perms(c));
        perms.map_or(true, |p| p & discord::model::permissions::SEND_VOICE_MESSAGES != 0)
    }

    /// Start recording a voice message for `ch` (stopping any other).
    pub(super) fn start_voice_note(&mut self, ch: Id) {
        self.compose.voice_note = None;
        // (Dev aid CRUXY_DEV_FAKE_MIC: a test tone instead of the microphone.)
        let started = if crate::diagnostics::dev_var_os("CRUXY_DEV_FAKE_MIC").is_some() { voice::NoteRecorder::start_synthetic() } else { voice::NoteRecorder::start() };
        match started {
            Ok(r) => self.compose.voice_note = Some((ch, r)),
            Err(e) => self.toast(crate::i18n::tr(e), true),
        }
    }

    /// Stop recording: send it, or throw it away.
    fn finish_voice_note(&mut self, send: bool) {
        let Some((ch, rec)) = self.compose.voice_note.take() else { return };
        if !send {
            return;
        }
        match rec.finish() {
            Some(note) => self.send_voice_note(ch, note),
            None => self.toast(crate::i18n::tr("That voice message was too short to send."), false),
        }
    }

    /// While a voice message is being recorded for `ch`: the bar that stands
    /// in for the message box (✕ to discard, the time, the live meter, send).
    /// False when nothing is recording here.
    pub(super) fn voice_note_bar(&mut self, ui: &mut Ui, ch: Id) -> bool {
        let Some((rec_ch, rec)) = self.compose.voice_note.as_ref() else { return false };
        if *rec_ch != ch {
            return false;
        }
        match rec.stopped() {
            Some("full") => {
                self.finish_voice_note(true);
                return false;
            }
            Some(e) => {
                self.compose.voice_note = None;
                self.toast(crate::i18n::tr(e), true);
                return false;
            }
            None => {}
        }
        let t = self.theme.clone();
        let elapsed = rec.elapsed();
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 58.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 8.0, t.input_bg);
        p.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, t.border_subtle));
        let mid = rect.center().y;

        // ✕: discard.
        let cancel = Rect::from_center_size(pos2(rect.left() + 28.0, mid), vec2(32.0, 32.0));
        let cr = ui.interact(cancel, egui::Id::new(("vn_cancel", ch.0)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let cc = if cr.hovered() { RED } else { t.interactive_normal };
        p.text(cancel.center(), Align2::CENTER_CENTER, icon::DELETE, icon_font(18.0), cc);
        let discard = cr.on_hover_text(crate::i18n::tr("Discard")).clicked();

        // The pulsing red dot and the time.
        let now = ui.input(|i| i.time);
        let pulse = 0.55 + 0.45 * ((now * 3.0).sin() as f32 * 0.5 + 0.5);
        let dot = pos2(cancel.right() + 16.0, mid);
        p.circle_filled(dot, 5.0, RED.gamma_multiply(pulse));
        let time = crate::audio::fmt_time(elapsed);
        let g = p.layout_no_wrap(time, FontId::monospace(14.0), t.header_primary);
        let tw = g.size().x;
        p.galley(pos2(dot.x + 12.0, mid - g.size().y / 2.0), g, t.header_primary);

        // Send.
        let send_r = Rect::from_center_size(pos2(rect.right() - 30.0, mid), vec2(36.0, 36.0));
        let sr = ui.interact(send_r, egui::Id::new(("vn_send", ch.0)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let fill = if sr.hovered() { t.accent.gamma_multiply(0.85) } else { t.accent };
        p.circle_filled(send_r.center(), 18.0, fill);
        let c = send_r.center() + vec2(1.0, 0.0);
        let plane = [c + vec2(-6.0, -6.0), c + vec2(7.0, 0.0), c + vec2(-6.0, 6.0), c + vec2(-3.5, 0.0)];
        p.add(egui::Shape::convex_polygon(vec![plane[0], plane[1], plane[3]], Color32::WHITE, Stroke::NONE));
        p.add(egui::Shape::convex_polygon(vec![plane[3], plane[1], plane[2]], Color32::WHITE, Stroke::NONE));
        let send = sr.on_hover_text(crate::i18n::tr("Send voice message")).clicked();

        // The live meter: the latest loudness, newest on the right.
        let meter = Rect::from_min_max(pos2(dot.x + 24.0 + tw, rect.top() + 12.0), pos2(send_r.left() - 14.0, rect.bottom() - 12.0));
        if meter.width() > 20.0 {
            let bars = (meter.width() / 5.0) as usize;
            let levels = rec.recent_levels(bars * 2);
            // Two 20 ms frames per bar; louder speech fills more of the height.
            let col: Vec<f32> = levels.chunks(2).map(|c| c.iter().copied().fold(0.0f32, f32::max)).collect();
            for (i, l) in col.iter().rev().enumerate() {
                let x = meter.right() - i as f32 * 5.0 - 1.5;
                let h = (l.sqrt() * 1.6).clamp(0.0, 1.0) * meter.height();
                let h = h.max(3.0);
                p.rect_filled(Rect::from_center_size(pos2(x, mid), vec2(3.0, h)), 1.5, t.header_secondary);
            }
            for i in col.len()..bars {
                let x = meter.right() - i as f32 * 5.0 - 1.5;
                p.rect_filled(Rect::from_center_size(pos2(x, mid), vec2(3.0, 3.0)), 1.5, t.text_muted.gamma_multiply(0.5));
            }
        }

        let (enter, esc) = ui.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::Enter), i.consume_key(Modifiers::NONE, Key::Escape)));
        ui.ctx().request_repaint_after(Duration::from_millis(50));
        if discard || esc {
            self.finish_voice_note(false);
        } else if send || enter {
            self.finish_voice_note(true);
        }
        true
    }

    /// A voice message in chat: Discord's player (play, waveform, time, speed).
    pub(super) fn voice_message_card(&self, ui: &mut Ui, a: &Attachment, actions: &mut Vec<UiAction>) {
        let t = &self.theme;
        let st = self.audio.state(&a.url);
        let width = ui.available_width().min(400.0);
        let (rect, _) = ui.allocate_exact_size(vec2(width, 56.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, Rounding::same(28.0), if t.gradient.is_some() { t.bg_hover } else { t.bg_secondary });
        p.rect_stroke(rect, Rounding::same(28.0), Stroke::new(1.0_f32, t.border_subtle));
        let mid = rect.center().y;

        // Play / pause: a round accent button.
        let play = Rect::from_center_size(pos2(rect.left() + 30.0, mid), vec2(36.0, 36.0));
        let pr = ui.interact(play, egui::Id::new(("vm_play", &a.url)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        p.circle_filled(play.center(), 18.0, if pr.hovered() { t.accent.gamma_multiply(0.85) } else { t.accent });
        if st.loading {
            egui::Spinner::new().size(16.0).color(Color32::WHITE).paint_at(ui, Rect::from_center_size(play.center(), vec2(16.0, 16.0)));
        } else {
            let (g, nudge) = if st.playing { (icon::PAUSE, 0.0) } else { (icon::PLAY, 1.5) };
            p.text(play.center() + vec2(nudge, 0.0), Align2::CENTER_CENTER, g, icon_font(15.0), Color32::WHITE);
        }
        if pr.on_hover_text(if st.playing { crate::i18n::tr("Pause") } else { crate::i18n::tr("Play") }).clicked() {
            actions.push(UiAction::AudioToggle(a.url.clone()));
        }

        // Speed (1×, 1.5×, 2×).
        let speed = self.audio.voice_speed();
        let sp = Rect::from_center_size(pos2(rect.right() - 30.0, mid), vec2(36.0, 24.0));
        let sr = ui.interact(sp, egui::Id::new(("vm_speed", &a.url)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        p.rect_filled(sp, 12.0, if sr.hovered() { t.bg_selected } else { crate::style::rgba(255, 255, 255, 18) });
        let label = if speed > 1.75 { "2×" } else if speed > 1.25 { "1.5×" } else { "1×" };
        p.text(sp.center(), Align2::CENTER_CENTER, label, FontId::new(12.0, egui::FontFamily::Name(crate::style::BOLD.into())), t.header_primary);
        if sr.on_hover_text(crate::i18n::tr("Playback speed")).clicked() {
            actions.push(UiAction::AudioSpeed);
        }

        // Time: what's left while playing, else the whole length.
        let total = st.duration.or_else(|| a.duration_secs.map(|s| Duration::from_secs_f64(s.max(0.0))));
        let shown = match (st.playing || st.position > Duration::ZERO, total) {
            (true, Some(d)) => d.saturating_sub(st.position),
            (_, Some(d)) => d,
            _ => Duration::ZERO,
        };
        let g = p.layout_no_wrap(crate::audio::fmt_time(shown), FontId::monospace(12.0), t.header_secondary);
        let time_x = sp.left() - 10.0 - g.size().x;
        p.galley(pos2(time_x, mid - g.size().y / 2.0), g, t.header_secondary);

        // The waveform: Discord's loudness points, resampled to the bars that
        // fit; played bars in white, the rest dimmed. Click or drag seeks.
        let wave = Rect::from_min_max(pos2(play.right() + 12.0, rect.top() + 12.0), pos2(time_x - 12.0, rect.bottom() - 12.0));
        if wave.width() < 24.0 {
            return;
        }
        let points = decode_waveform(a.waveform.as_deref());
        let bars = ((wave.width() + 2.0) / 5.0) as usize;
        let frac = match total {
            Some(d) if d.as_secs_f32() > 0.0 => (st.position.as_secs_f32() / d.as_secs_f32()).clamp(0.0, 1.0),
            _ => 0.0,
        };
        let seek = ui.interact(wave, egui::Id::new(("vm_seek", &a.url)), Sense::click_and_drag());
        let at = |x: f32| ((x - wave.left()) / wave.width()).clamp(0.0, 1.0);
        let shown_frac = match seek.interact_pointer_pos().filter(|_| seek.dragged()) {
            Some(p) => at(p.x),
            None => frac,
        };
        for i in 0..bars {
            let v = bar_value(&points, i, bars);
            let h = (v * wave.height()).max(3.0);
            let x = wave.left() + i as f32 * 5.0 + 1.5;
            let played = (i as f32 + 0.5) / bars as f32 <= shown_frac && (st.playing || st.position > Duration::ZERO || seek.dragged());
            let c = if played { Color32::WHITE } else { t.header_secondary.gamma_multiply(0.55) };
            p.rect_filled(Rect::from_center_size(pos2(x, mid), vec2(3.0, h)), 1.5, c);
        }
        if seek.clicked() || seek.drag_stopped() {
            if let Some(pt) = seek.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos())) {
                // (Not started yet: start it, then jump.)
                if !st.playing && st.position == Duration::ZERO && st.duration.is_none() {
                    actions.push(UiAction::AudioToggle(a.url.clone()));
                }
                actions.push(UiAction::AudioSeek(a.url.clone(), at(pt.x)));
            }
        }
        seek.on_hover_cursor(CursorIcon::PointingHand);
        if st.playing {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
    }
}

/// A voice message's waveform as 0-1 loudness points.
fn decode_waveform(b64: Option<&str>) -> Vec<f32> {
    use base64::Engine as _;
    let bytes = b64.and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok()).unwrap_or_default();
    bytes.iter().map(|&b| b as f32 / 255.0).collect()
}

/// Bar `i` of `bars`: the loudest point it covers (flat when there's no waveform).
fn bar_value(points: &[f32], i: usize, bars: usize) -> f32 {
    if points.is_empty() || bars == 0 {
        return 0.15;
    }
    let a = i * points.len() / bars;
    let b = ((i + 1) * points.len() / bars).max(a + 1).min(points.len());
    points[a.min(points.len() - 1)..b].iter().copied().fold(0.0f32, f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_follow_the_waveform() {
        let pts = decode_waveform(Some("AP8A/w==")); // 0, 255, 0, 255
        assert_eq!(pts, vec![0.0, 1.0, 0.0, 1.0]);
        assert_eq!(bar_value(&pts, 0, 2), 1.0);
        assert_eq!(bar_value(&pts, 0, 8), 0.0);
        assert_eq!(bar_value(&pts, 3, 8), 1.0);
        assert_eq!(bar_value(&[], 0, 8), 0.15);
        assert!(decode_waveform(Some("not base64!")).is_empty());
    }
}
