//! Voice messages: record one from the microphone as Discord's mobile apps do
//! (Ogg Opus, mono, 48 kHz, with a duration and a 256-point waveform), and
//! play received ones back a packet at a time instead of decoding the whole
//! file up front.
//!
//! The microphone runs on its own small thread (the stream lives and dies
//! there); 20 ms frames are encoded as they arrive, so a long note costs a
//! few KB a second of memory, not its raw PCM.

use crate::Frame;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use opus2::{Application, Bitrate, Channels, Decoder, Encoder};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Longest note Cruxy records (Discord's own apps stop well before this).
pub const MAX_NOTE: Duration = Duration::from_secs(20 * 60);
const MAX_FRAMES: usize = (MAX_NOTE.as_secs() as usize) * 50;
const BITRATE: i32 = 48_000;
/// Points in a voice message's waveform (Discord's maximum).
const WAVEFORM_POINTS: usize = 256;

/// A finished recording, ready to upload as `voice-message.ogg`.
pub struct VoiceNote {
    pub ogg: Vec<u8>,
    pub duration_secs: f32,
    /// Discord's waveform: one loudness byte (0-255) per point.
    pub waveform: Vec<u8>,
}

#[derive(Default)]
struct Shared {
    packets: Vec<Vec<u8>>,
    /// Loudness (RMS) of each 20 ms frame.
    levels: Vec<f32>,
    error: Option<&'static str>,
}

/// The microphone, recording. Dropping it throws the recording away.
pub struct NoteRecorder {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
    lookahead: u16,
}

impl NoteRecorder {
    /// Open the microphone chosen in Voice settings (or the system default)
    /// and start recording.
    pub fn start() -> Result<Self, &'static str> {
        let settings = crate::settings::audio_settings();
        Self::spawn(Some(settings.input_device.clone()), settings.input_volume)
    }

    /// A stand-in microphone playing a warbling tone in real time, for
    /// testing the whole recording path without a real one.
    pub fn start_synthetic() -> Result<Self, &'static str> {
        Self::spawn(None, 1.0)
    }

    /// `wanted`: the microphone chosen in settings (`Some(None)`: the
    /// default), or None for the synthetic one.
    fn spawn(wanted: Option<Option<String>>, volume: f32) -> Result<Self, &'static str> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (s, st) = (shared.clone(), stop.clone());
        let worker = std::thread::Builder::new()
            .name("voice-note".into())
            .spawn(move || record(wanted, volume, s, st, ready_tx))
            .map_err(|_| "Couldn't start recording")?;
        let lookahead = match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(lookahead)) => lookahead,
            Ok(Err(e)) => {
                let _ = worker.join();
                return Err(e);
            }
            Err(_) => {
                stop.store(true, Ordering::Release);
                return Err("The microphone didn't respond");
            }
        };
        Ok(Self { shared, stop, worker: Some(worker), lookahead })
    }

    /// How much has been recorded.
    pub fn elapsed(&self) -> Duration {
        let n = self.shared.lock().map(|s| s.packets.len()).unwrap_or(0);
        Duration::from_millis(n as u64 * 20)
    }

    /// The last `n` frames' loudness (0-1, oldest first), for the live meter.
    pub fn recent_levels(&self, n: usize) -> Vec<f32> {
        let Ok(s) = self.shared.lock() else { return Vec::new() };
        s.levels[s.levels.len().saturating_sub(n)..].to_vec()
    }

    /// The microphone failed, or the note reached [`MAX_NOTE`].
    pub fn stopped(&self) -> Option<&'static str> {
        let s = self.shared.lock().ok()?;
        s.error.or_else(|| (s.packets.len() >= MAX_FRAMES).then_some("full"))
    }

    /// Stop the microphone and package what was recorded (None if it's
    /// shorter than half a second).
    pub fn finish(mut self) -> Option<VoiceNote> {
        self.stop.store(true, Ordering::Release);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
        let s = std::mem::take(&mut *self.shared.lock().ok()?);
        if s.packets.len() < 25 {
            return None;
        }
        let ogg = write_ogg(&s.packets, self.lookahead);
        Some(VoiceNote { ogg, duration_secs: s.packets.len() as f32 * 0.02, waveform: waveform(&s.levels) })
    }
}

impl Drop for NoteRecorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// The recording thread: owns the stream, encodes frames as they arrive.
fn record(
    wanted: Option<Option<String>>,
    volume: f32,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    ready: std::sync::mpsc::Sender<Result<u16, &'static str>>,
) {
    let mut encoder = match Encoder::new(48_000, Channels::Mono, Application::Voip) {
        Ok(e) => e,
        Err(_) => {
            let _ = ready.send(Err("Couldn't start the voice encoder"));
            return;
        }
    };
    let _ = encoder.set_bitrate(Bitrate::Bits(BITRATE));
    let _ = encoder.set_signal(opus2::Signal::Voice);
    let lookahead = encoder.get_lookahead().ok().and_then(|l| u16::try_from(l).ok()).unwrap_or(312);
    let failed = Arc::new(AtomicBool::new(false));
    let mut frames = match wanted {
        Some(wanted) => match open_mic(wanted.as_deref(), failed.clone()) {
            Ok((stream, rx)) => Feed::Mic { _stream: stream, rx },
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        },
        None => Feed::Synthetic(std::time::Instant::now(), 0),
    };
    let _ = ready.send(Ok(lookahead));
    let gain = volume.clamp(0.0, 2.0);
    let mut packet = vec![0u8; 1500];
    let mut frame = [0f32; 960];
    loop {
        let stopping = stop.load(Ordering::Acquire);
        while let Ok(f) = frames.pop() {
            frame.iter_mut().zip(f.iter()).for_each(|(o, i)| *o = (i * gain).clamp(-1.0, 1.0));
            let rms = (frame.iter().map(|s| s * s).sum::<f32>() / 960.0).sqrt();
            let Ok(n) = encoder.encode_float(&frame, &mut packet) else { continue };
            let Ok(mut s) = shared.lock() else { return };
            if s.packets.len() >= MAX_FRAMES {
                break;
            }
            s.packets.push(packet[..n].to_vec());
            s.levels.push(rms);
        }
        if failed.load(Ordering::Acquire) {
            if let Ok(mut s) = shared.lock() {
                s.error = Some("The microphone stopped working");
            }
            break;
        }
        if stopping || shared.lock().map_or(true, |s| s.packets.len() >= MAX_FRAMES) {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    drop(frames);
}

/// Where recorded frames come from.
enum Feed {
    /// The microphone (its stream lives as long as this).
    Mic { _stream: cpal::Stream, rx: rtrb::Consumer<Frame> },
    /// The test tone: when it started, frames made so far.
    Synthetic(std::time::Instant, usize),
}

impl Feed {
    fn pop(&mut self) -> Result<Frame, ()> {
        match self {
            Feed::Mic { rx, .. } => rx.pop().map_err(|_| ()),
            Feed::Synthetic(start, made) => {
                if *made as u128 >= start.elapsed().as_millis() / 20 {
                    return Err(());
                }
                let mut f = [0f32; 960];
                for (i, s) in f.iter_mut().enumerate() {
                    let t = (*made * 960 + i) as f32 / 48_000.0;
                    let swell = (t * 1.3 * std::f32::consts::TAU).sin().abs();
                    *s = (t * 330.0 * std::f32::consts::TAU).sin() * 0.35 * swell;
                }
                *made += 1;
                Ok(f)
            }
        }
    }
}

/// The chosen microphone (or the default) as 20 ms, 48 kHz mono frames.
fn open_mic(wanted: Option<&str>, failed: Arc<AtomicBool>) -> Result<(cpal::Stream, rtrb::Consumer<Frame>), &'static str> {
    let host = cpal::default_host();
    let device = wanted
        .and_then(|id| crate::audio::chosen_device(&host, id, true))
        .or_else(|| host.default_input_device())
        .ok_or("No microphone is available")?;
    let config = crate::audio::input_config(&device)?;
    let channels = usize::from(config.channels());
    let rate = config.sample_rate();
    let (tx, rx) = rtrb::RingBuffer::new(128);
    let mut cap = MicFrames {
        downmix: crate::mic::Downmix::new(channels, rate),
        resampler: crate::mic::Resampler::new(rate),
        frame: [0.0; 960],
        index: 0,
        out: tx,
    };
    let stream_config = config.config();
    let err = move |e: cpal::Error| {
        if crate::audio::is_fatal_error(&e) {
            log::warn!("voice note: microphone error: {e}");
            failed.store(true, Ordering::Release);
        }
    };
    macro_rules! build {
        ($t:ty) => {
            device.build_input_stream(
                stream_config,
                move |data: &[$t], _| {
                    let mut values = [0.0f32; 8];
                    for f in data.chunks_exact(channels) {
                        for (v, s) in values.iter_mut().zip(f) {
                            *v = crate::audio::sanitize(cpal::Sample::to_sample::<f32>(*s));
                        }
                        let mono = cap.downmix.mix(&values[..channels.min(8)]);
                        cap.push(mono);
                    }
                },
                err,
                None,
            )
        };
    }
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => build!(f32),
        cpal::SampleFormat::I16 => build!(i16),
        cpal::SampleFormat::I32 => build!(i32),
        cpal::SampleFormat::U16 => build!(u16),
        _ => return Err("Microphone sample format is not supported"),
    }
    .map_err(|_| "Could not open the microphone; check it's plugged in and allowed")?;
    stream.play().map_err(|_| "Could not start the microphone; check microphone permission")?;
    Ok((stream, rx))
}

struct MicFrames {
    downmix: crate::mic::Downmix,
    resampler: Option<crate::mic::Resampler>,
    frame: Frame,
    index: usize,
    out: rtrb::Producer<Frame>,
}

impl MicFrames {
    fn push(&mut self, sample: f32) {
        let (frame, index, out) = (&mut self.frame, &mut self.index, &mut self.out);
        let mut put = |s: f32| {
            frame[*index] = s;
            *index += 1;
            if *index == 960 {
                *index = 0;
                // A full ring means the encoder thread stalled: drop the frame.
                let _ = out.push(*frame);
            }
        };
        match &mut self.resampler {
            Some(r) => r.process(sample, put),
            None => put(sample),
        }
    }
}

/// Encode 48 kHz mono PCM as a voice message (the demo's sample, tests).
pub fn encode_note(pcm: &[f32]) -> Option<VoiceNote> {
    let mut encoder = Encoder::new(48_000, Channels::Mono, Application::Voip).ok()?;
    let _ = encoder.set_bitrate(Bitrate::Bits(BITRATE));
    let lookahead = encoder.get_lookahead().ok().and_then(|l| u16::try_from(l).ok()).unwrap_or(312);
    let mut packet = vec![0u8; 1500];
    let (mut packets, mut levels) = (Vec::new(), Vec::new());
    for chunk in pcm.chunks(960) {
        let mut frame = [0f32; 960];
        frame[..chunk.len()].copy_from_slice(chunk);
        levels.push((frame.iter().map(|s| s * s).sum::<f32>() / 960.0).sqrt());
        let n = encoder.encode_float(&frame, &mut packet).ok()?;
        packets.push(packet[..n].to_vec());
    }
    if packets.is_empty() {
        return None;
    }
    Some(VoiceNote { ogg: write_ogg(&packets, lookahead), duration_secs: packets.len() as f32 * 0.02, waveform: waveform(&levels) })
}

/// Discord's waveform: up to 256 loudness points spread over the note,
/// scaled so the loudest is 255.
pub fn waveform(levels: &[f32]) -> Vec<u8> {
    if levels.is_empty() {
        return vec![0];
    }
    let points = levels.len().div_ceil(5).clamp(1, WAVEFORM_POINTS);
    let per = levels.len() as f32 / points as f32;
    let bins: Vec<f32> = (0..points)
        .map(|i| {
            let (a, b) = ((i as f32 * per) as usize, (((i + 1) as f32 * per) as usize).max((i as f32 * per) as usize + 1));
            let slice = &levels[a.min(levels.len() - 1)..b.min(levels.len())];
            (slice.iter().map(|l| l * l).sum::<f32>() / slice.len().max(1) as f32).sqrt()
        })
        .collect();
    let peak = bins.iter().copied().fold(0.0f32, f32::max);
    if peak <= 1e-4 {
        return vec![0; points];
    }
    bins.iter().map(|b| ((b / peak) * 255.0).round().clamp(0.0, 255.0) as u8).collect()
}

// ---- Ogg Opus writing -------------------------------------------------------

/// Ogg's CRC-32 (polynomial 0x04C11DB7, not reflected).
fn ogg_crc(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut r = (i as u32) << 24;
            for _ in 0..8 {
                r = if r & 0x8000_0000 != 0 { (r << 1) ^ 0x04C1_1DB7 } else { r << 1 };
            }
            *e = r;
        }
        t
    });
    data.iter().fold(0u32, |crc, b| (crc << 8) ^ table[((crc >> 24) as u8 ^ b) as usize])
}

fn ogg_page(out: &mut Vec<u8>, flags: u8, granule: u64, serial: u32, seq: u32, packets: &[&[u8]]) {
    let start = out.len();
    out.extend_from_slice(b"OggS");
    out.push(0);
    out.push(flags);
    out.extend_from_slice(&granule.to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    let mut lacing = Vec::new();
    for p in packets {
        lacing.extend(std::iter::repeat_n(255u8, p.len() / 255));
        lacing.push((p.len() % 255) as u8);
    }
    out.push(lacing.len() as u8);
    out.extend_from_slice(&lacing);
    for p in packets {
        out.extend_from_slice(p);
    }
    let crc = ogg_crc(&out[start..]);
    out[start + 22..start + 26].copy_from_slice(&crc.to_le_bytes());
}

/// 20 ms mono Opus packets as an Ogg Opus file.
pub fn write_ogg(packets: &[Vec<u8>], pre_skip: u16) -> Vec<u8> {
    let serial = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0x6372_7879, |d| d.subsec_nanos() ^ d.as_secs() as u32);
    let mut out = Vec::with_capacity(packets.iter().map(Vec::len).sum::<usize>() + packets.len() / 40 * 80 + 256);
    let mut head = b"OpusHead".to_vec();
    head.push(1);
    head.push(1);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&48_000u32.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes());
    head.push(0);
    ogg_page(&mut out, 2, 0, serial, 0, &[&head]);
    let vendor = b"Cruxy";
    let mut tags = b"OpusTags".to_vec();
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor);
    tags.extend_from_slice(&0u32.to_le_bytes());
    ogg_page(&mut out, 0, 0, serial, 1, &[&tags]);
    let mut seq = 2;
    let mut granule = 0u64;
    let mut page: Vec<&[u8]> = Vec::new();
    let mut segments = 0;
    for (i, p) in packets.iter().enumerate() {
        let need = p.len() / 255 + 1;
        if !page.is_empty() && (segments + need > 255 || page.len() >= 50) {
            ogg_page(&mut out, 0, granule, serial, seq, &page);
            seq += 1;
            page.clear();
            segments = 0;
        }
        page.push(p);
        segments += need;
        granule += 960;
        if i + 1 == packets.len() {
            ogg_page(&mut out, 4, granule, serial, seq, &page);
        }
    }
    out
}

// ---- playback -----------------------------------------------------------------

/// An Ogg Opus file, decoded a packet at a time as it plays.
pub struct OpusReader {
    packets: Vec<Vec<u8>>,
    /// Where each packet starts, in samples per channel (pre-skip included).
    starts: Vec<u64>,
    total: u64,
    channels: u16,
    pre_skip: u64,
    gain: f32,
    decoder: Decoder,
    next: usize,
    /// Decoded samples still to discard (pre-skip, or the part of a packet
    /// before a seek target), per channel.
    discard: u64,
    buf: Vec<f32>,
}

impl OpusReader {
    pub fn open(bytes: &[u8]) -> Option<Self> {
        let mut packets = crate::ogg_opus::ogg_packets(bytes)?.into_iter();
        let head = packets.next()?;
        if head.len() < 19 || &head[..8] != b"OpusHead" {
            return None;
        }
        let channels = head[9];
        let layout = match channels {
            1 => Channels::Mono,
            2 => Channels::Stereo,
            _ => return None,
        };
        let pre_skip = u16::from_le_bytes([head[10], head[11]]) as u64;
        let gain_db = i16::from_le_bytes([head[16], head[17]]) as f32 / 256.0;
        if !packets.next()?.starts_with(b"OpusTags") {
            return None;
        }
        let packets: Vec<Vec<u8>> = packets.filter(|p| !p.is_empty()).collect();
        let mut starts = Vec::with_capacity(packets.len());
        let mut total = 0u64;
        for p in &packets {
            starts.push(total);
            total += opus2::packet::get_nb_samples(p, 48_000).unwrap_or(960) as u64;
        }
        Some(Self {
            packets,
            starts,
            total,
            channels: channels as u16,
            pre_skip,
            gain: if gain_db == 0.0 { 1.0 } else { 10f32.powf(gain_db / 20.0) },
            decoder: Decoder::new(48_000, layout).ok()?,
            next: 0,
            discard: pre_skip,
            buf: vec![0.0; 5760 * channels as usize],
        })
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn duration(&self) -> Duration {
        Duration::from_secs_f64(self.total.saturating_sub(self.pre_skip) as f64 / 48_000.0)
    }

    /// Decode the next packet into `out` (interleaved). False at the end.
    pub fn next_chunk(&mut self, out: &mut Vec<f32>) -> bool {
        out.clear();
        while out.is_empty() {
            let Some(p) = self.packets.get(self.next) else { return false };
            self.next += 1;
            let n = self.channels as usize;
            let frames = self.decoder.decode_float(p, &mut self.buf, false).unwrap_or(0);
            let skip = (self.discard as usize).min(frames);
            self.discard -= skip as u64;
            out.extend(self.buf[skip * n..frames * n].iter().map(|s| s * self.gain));
        }
        true
    }

    /// Continue from `pos` (decoding a little before it, so it starts clean).
    pub fn seek(&mut self, pos: Duration) {
        let target = (pos.as_secs_f64() * 48_000.0) as u64 + self.pre_skip;
        let target = target.min(self.total);
        let at = self.starts.partition_point(|&s| s <= target).saturating_sub(1);
        // Opus needs ~80 ms of pre-roll after a jump to settle.
        let from = at.saturating_sub(4);
        let _ = self.decoder.reset_state();
        self.next = from;
        self.discard = target - self.starts.get(from).copied().unwrap_or(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize) -> Vec<Vec<u8>> {
        let mut enc = Encoder::new(48_000, Channels::Mono, Application::Voip).unwrap();
        (0..frames)
            .map(|f| {
                let pcm: Vec<f32> = (0..960).map(|i| ((f * 960 + i) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5).collect();
                let mut packet = vec![0u8; 1500];
                let n = enc.encode_float(&pcm, &mut packet).unwrap();
                packet.truncate(n);
                packet
            })
            .collect()
    }

    #[test]
    fn crc_matches_ogg() {
        // CRC-32/POSIX's check value without its final XOR (Ogg skips it).
        assert_eq!(ogg_crc(b"123456789"), 0x765E_7680 ^ 0xFFFF_FFFF);
    }

    #[test]
    fn written_file_decodes_and_seeks() {
        let packets = tone(150);
        let ogg = write_ogg(&packets, 312);
        // Pages carry valid checksums.
        let mut pos = 0;
        let mut pages = 0;
        while pos + 27 <= ogg.len() {
            assert_eq!(&ogg[pos..pos + 4], b"OggS");
            let segs = ogg[pos + 26] as usize;
            let body: usize = ogg[pos + 27..pos + 27 + segs].iter().map(|&b| b as usize).sum();
            let len = 27 + segs + body;
            let mut copy = ogg[pos..pos + len].to_vec();
            let crc = u32::from_le_bytes(copy[22..26].try_into().unwrap());
            copy[22..26].fill(0);
            assert_eq!(ogg_crc(&copy), crc);
            pos += len;
            pages += 1;
        }
        assert_eq!(pos, ogg.len());
        assert!(pages >= 5);
        let (ch, pcm) = crate::decode_ogg_opus(&ogg).expect("the call decoder reads it");
        assert_eq!(ch, 1);
        assert!(pcm.len() >= 150 * 960 - 312 - 960);

        let mut r = OpusReader::open(&ogg).expect("opens");
        assert_eq!(r.duration(), Duration::from_secs_f64((150 * 960 - 312) as f64 / 48_000.0));
        let mut out = Vec::new();
        let mut n = 0;
        while r.next_chunk(&mut out) {
            n += out.len();
        }
        assert_eq!(n, 150 * 960 - 312);
        r.seek(Duration::from_secs(2));
        let mut rest = 0;
        while r.next_chunk(&mut out) {
            rest += out.len();
        }
        assert_eq!(rest as u64, (150 * 960 - 312) - 2 * 48_000);
    }

    /// With CRUXY_VOICE_NOTE_SAMPLE set, writes a 2 s note there for checking
    /// with other players (ffprobe, a browser).
    #[test]
    fn write_sample_for_external_check() {
        if let Ok(path) = std::env::var("CRUXY_VOICE_NOTE_SAMPLE") {
            std::fs::write(path, write_ogg(&tone(100), 312)).unwrap();
        }
    }

    #[test]
    fn recorder_thread_records_and_packages() {
        let rec = NoteRecorder::start_synthetic().expect("starts");
        std::thread::sleep(Duration::from_millis(1300));
        assert!(rec.elapsed() >= Duration::from_millis(1000), "{:?}", rec.elapsed());
        assert!(rec.stopped().is_none());
        assert!(rec.recent_levels(10).iter().any(|&l| l > 0.01));
        let note = rec.finish().expect("long enough");
        assert!(note.duration_secs > 1.0 && note.duration_secs < 2.0, "{}", note.duration_secs);
        assert!(!note.waveform.is_empty() && note.waveform.len() <= 256);
        let (ch, pcm) = crate::decode_ogg_opus(&note.ogg).expect("valid Ogg Opus");
        assert_eq!(ch, 1);
        assert!(pcm.len() > 48_000);
        // Too short to send: nothing.
        let quick = NoteRecorder::start_synthetic().unwrap();
        assert!(quick.finish().is_none());
    }

    #[test]
    fn waveform_is_discords_shape() {
        assert_eq!(waveform(&[]), vec![0]);
        let w = waveform(&vec![0.1; 50]);
        assert_eq!(w.len(), 10);
        assert!(w.iter().all(|&b| b == 255));
        let long: Vec<f32> = (0..10_000).map(|i| (i % 100) as f32 / 100.0).collect();
        let w = waveform(&long);
        assert_eq!(w.len(), 256);
        assert_eq!(*w.iter().max().unwrap(), 255);
        assert_eq!(waveform(&[0.0; 40]), vec![0; 8]);
    }
}
