// Adapted from Serein (https://github.com/ViceVerse-cz/Serein) at commit a0e72cc,
// file `crates/discord-voice/src/video_encode_windows.rs`.
// Copyright (c) 2026 Serein contributors. Licensed under MIT OR Apache-2.0; Cruxy's
// modifications are under the same terms. See crates/voice/NOTICE.md.
//
// Cruxy changes: screen sharing only (the camera's Baseline profile and I420 entry
// point removed); `Config` moved here from `video_encode.rs`; the keyframe interval comes
// from the caller; a half-second rate-control buffer bounds keyframe size; a picture over
// the transport limit is reported as `OVERSIZED` (dropped) instead of a failed encoder.
// A dropped encoder is flushed, then parked on a thread of its own for a few seconds
// before it is shut down and released, so no callback the GPU's encoder still has
// queued runs against a released object. A picture the encoder is slow with (a busy
// GPU, while gaming) is `BUSY`, dropped, not a failed encoder.
//! Bounded Media Foundation hardware H.264 encoder for Windows screen sharing.
// Media Foundation is a COM API: every call below goes through the `windows` crate's
// unsafe bindings. Each block states the invariant it relies on.
#![allow(unsafe_code)]

use std::{
    marker::PhantomData,
    rc::Rc,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Media::MediaFoundation::*,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        System::Variant::VARIANT,
    },
    core::Interface,
};

const UNAVAILABLE: &str = "Windows hardware video encoding is unavailable";
const FAILED: &str = "Windows hardware video encoding failed";
/// One encoded picture exceeded `Config::max_bytes`; the encoder itself is fine.
pub(crate) const OVERSIZED: &str = "Encoded screen frame exceeds the sharing limit";
/// The encoder didn't answer in time (a busy GPU): this picture is skipped, the encoder
/// kept. Only a run of these (see `screen.rs`) counts as a broken encoder.
pub(crate) const BUSY: &str = "The hardware video encoder is busy";

struct Runtime(PhantomData<Rc<()>>);

impl Runtime {
    fn open() -> Result<Self, &'static str> {
        // SAFETY: The screen encoder owns this worker thread and balances both calls in Drop.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(|_| UNAVAILABLE)?;
            if MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).is_err() {
                CoUninitialize();
                return Err(UNAVAILABLE);
            }
            // Media Foundation stays started for the rest of the process once an
            // encoder has run: GPU encoders (NVIDIA's) leave callbacks on its work queues
            // that can still run after the encoder is gone, and they crashed the process
            // when the last MFShutdown had already taken the queues down.
            static KEEP_STARTED: std::sync::Once = std::sync::Once::new();
            KEEP_STARTED.call_once(|| {
                let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
            });
        }
        Ok(Self(PhantomData))
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: Balanced with Runtime::open on the same worker thread.
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

/// One hardware encoder's output format.
#[derive(Clone, Copy)]
pub(crate) struct Config {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bit_rate: u32,
    /// Largest encoded access unit the transport accepts.
    pub max_bytes: usize,
    /// Pictures between periodic keyframes (GOP length).
    pub keyframe_interval: u32,
}

pub(crate) struct Encoder {
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    codec: ICodecAPI,
    _activate: Activated,
    _runtime: Runtime,
    frame: i64,
    duration: i64,
    need_input: usize,
    have_output: usize,
    provides_samples: bool,
    max_bytes: usize,
    max_buffer_bytes: usize,
}

/// The activation the transform came from (shut down by the parking thread, not on drop).
struct Activated(IMFActivate);

/// A dropped encoder's COM objects, waiting out the callbacks it may still have queued.
struct Parked {
    at: Instant,
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    codec: ICodecAPI,
    activate: IMFActivate,
}

// SAFETY: Every object was created in the multithreaded apartment (COINIT_MULTITHREADED)
// and Media Foundation's transforms are free-threaded there; the parking thread is in the
// same apartment and is the only one that touches them from now on.
unsafe impl Send for Parked {}

/// How long a dropped (and flushed) encoder is kept before it is shut down and released.
const PARK_FOR: Duration = Duration::from_secs(2);

/// Encoders parked and not yet released (each holds one of the GPU's few encoder sessions).
static PARKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn park(encoder: Parked) {
    use std::sync::{mpsc, Mutex, OnceLock};
    static TX: OnceLock<Mutex<mpsc::Sender<Parked>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Parked>();
        let _ = std::thread::Builder::new()
            .name("cruxy-encoder-park".into())
            .spawn(move || parking(rx));
        Mutex::new(tx)
    });
    PARKED.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    if let Ok(tx) = tx.lock() {
        // (Should the thread be gone, the encoder is leaked: never released early.)
        if let Err(mpsc::SendError(encoder)) = tx.send(encoder) {
            std::mem::forget(encoder);
        }
    }
}

fn parking(rx: std::sync::mpsc::Receiver<Parked>) {
    // SAFETY: This thread joins the multithreaded apartment and keeps Media Foundation
    // started for as long as it runs (the process's life).
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
    }
    let mut waiting: Vec<Parked> = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(p) => waiting.push(p),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) if waiting.is_empty() => return,
            Err(_) => {}
        }
        let (due, keep): (Vec<Parked>, Vec<Parked>) = waiting.drain(..).partition(|p| p.at.elapsed() >= PARK_FOR);
        waiting = keep;
        for p in due {
            // SAFETY: The parked objects are released here, on this MTA thread, only.
            unsafe { release(p) };
            PARKED.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        }
    }
}

/// Shut a parked encoder down and release it: by now nothing of it is queued.
unsafe fn release(p: Parked) {
    unsafe {
        // Whatever it announced while parked is answered by nobody.
        for _ in 0..256 {
            if p.events.GetEvent(MF_EVENT_FLAG_NO_WAIT).is_err() {
                break;
            }
        }
        if let Ok(shutdown) = p.transform.cast::<IMFShutdown>() {
            let _ = shutdown.Shutdown();
            let deadline = Instant::now() + Duration::from_secs(2);
            while shutdown.GetShutdownStatus() != Ok(MFSHUTDOWN_COMPLETED) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        // Its own shutdown may post a last work item: give it time before letting go.
        std::thread::sleep(Duration::from_millis(500));
        let _ = p.activate.ShutdownObject();
        drop(p.codec);
        drop(p.events);
        drop(p.transform);
        drop(p.activate);
    }
}

impl Encoder {
    pub(crate) fn new(config: Config) -> Result<Self, &'static str> {
        match Self::open(config) {
            // The GPU's encoder sessions may all be held by parked encoders: once
            // they're released, try again (rather than fall back to software).
            Err(e) if PARKED.load(std::sync::atomic::Ordering::Acquire) > 0 => {
                let deadline = Instant::now() + PARK_FOR + Duration::from_secs(3);
                while PARKED.load(std::sync::atomic::Ordering::Acquire) > 0 && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Self::open(config).map_err(|_| e)
            }
            other => other,
        }
    }

    fn open(config: Config) -> Result<Self, &'static str> {
        let runtime = Runtime::open()?;
        // SAFETY: Media Foundation owns returned COM objects; the activation array is cleared
        // before its CoTaskMem allocation is released.
        unsafe {
            let activate = Activated(hardware_encoder()?);
            let transform: IMFTransform = activate.0.ActivateObject().map_err(|_| UNAVAILABLE)?;
            let attributes = transform.GetAttributes().map_err(|_| UNAVAILABLE)?;
            if attributes.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 0 {
                return Err(UNAVAILABLE);
            }
            attributes
                .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                .map_err(|_| UNAVAILABLE)?;
            let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
            let codec: ICodecAPI = transform.cast().map_err(|_| UNAVAILABLE)?;
            let _ = codec.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true));
            let _ = codec.SetValue(
                &CODECAPI_AVEncCommonRateControlMode,
                &VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32),
            );
            let _ = codec.SetValue(
                &CODECAPI_AVEncCommonMeanBitRate,
                &VARIANT::from(config.bit_rate),
            );
            // Half a second of rate-control buffer (in bits): low latency, and a keyframe
            // stays well under the transport's frame limit even at 20 Mbit/s.
            let _ = codec.SetValue(
                &CODECAPI_AVEncCommonBufferSize,
                &VARIANT::from(config.bit_rate / 2),
            );
            let _ = codec.SetValue(
                &CODECAPI_AVEncMPVDefaultBPictureCount,
                &VARIANT::from(0_u32),
            );
            let _ = codec.SetValue(
                &CODECAPI_AVEncMPVGOPSize,
                &VARIANT::from(config.keyframe_interval.max(1)),
            );

            let output = video_type(config, MFVideoFormat_H264)?;
            output
                .SetUINT32(&MF_MT_AVG_BITRATE, config.bit_rate)
                .map_err(|_| UNAVAILABLE)?;
            // Advisory: an encoder that rejects the attribute keeps its own default profile.
            let _ = output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32);
            transform
                .SetOutputType(0, &output, 0)
                .map_err(|_| UNAVAILABLE)?;

            let input = video_type(config, MFVideoFormat_NV12)?;
            input
                .SetUINT32(&MF_MT_DEFAULT_STRIDE, config.width)
                .map_err(|_| UNAVAILABLE)?;
            transform
                .SetInputType(0, &input, 0)
                .map_err(|_| UNAVAILABLE)?;

            let info = transform.GetOutputStreamInfo(0).map_err(|_| UNAVAILABLE)?;
            // cbSize is minimum output-buffer capacity, not the encoded sample length.
            // Permit a bounded raw-picture-sized allocation while keeping the transport's
            // compressed frame cap enforced by sample_bytes after ProcessOutput.
            let max_buffer_bytes = (config.width as usize)
                .checked_mul(config.height as usize)
                .and_then(|pixels| pixels.checked_mul(4))
                .filter(|bytes| *bytes <= crate::screen::MAX_RAW_BYTES)
                .ok_or(UNAVAILABLE)?
                .max(config.max_bytes);
            let provides_samples = info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
                != 0;
            if !provides_samples {
                output_buffer_size(&info, max_buffer_bytes)?;
            }
            let events = transform.cast().map_err(|_| UNAVAILABLE)?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|_| UNAVAILABLE)?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|_| UNAVAILABLE)?;
            Ok(Self {
                transform,
                events,
                codec,
                _activate: activate,
                _runtime: runtime,
                frame: 0,
                duration: 10_000_000 / i64::from(config.fps),
                max_bytes: config.max_bytes,
                max_buffer_bytes,
                need_input: 0,
                have_output: 0,
                provides_samples,
            })
        }
    }

    pub(crate) fn set_bitrate(&mut self, bitrate: u32) -> Result<(), &'static str> {
        // SAFETY: Dynamic codec control stays on the encoder's owning worker.
        unsafe {
            self.codec
                .SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(bitrate))
                .map_err(|_| FAILED)
        }
    }

    /// Encode one `length`-byte NV12 picture that `fill` writes into the native buffer.
    pub(crate) fn encode_with(
        &mut self,
        length: usize,
        force_keyframe: bool,
        fill: impl FnOnce(&mut [u8]) -> Result<(), &'static str>,
    ) -> Result<(Vec<u8>, bool), &'static str> {
        // A picture that was late last time is ready now: hand that over first.
        if self.owes_output() {
            self.have_output -= 1;
            return self.take_output();
        }
        self.wait_for_input()?;
        if force_keyframe {
            // SAFETY: Codec control is called on the owning worker before this input sample.
            unsafe {
                self.codec
                    // Microsoft specifies ULONG (VT_UI4), not VARIANT_BOOL. A rejected
                    // command otherwise silently sends camera and screen share to software.
                    .SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &force_keyframe_value())
                    .map_err(|_| FAILED)?;
            }
        }
        // SAFETY: The allocation is exactly the validated NV12 size; Lock is balanced by Unlock.
        unsafe {
            let native_length = u32::try_from(length).map_err(|_| FAILED)?;
            let buffer = MFCreateMemoryBuffer(native_length).map_err(|_| FAILED)?;
            let mut data = std::ptr::null_mut();
            let mut capacity = 0;
            buffer
                .Lock(&mut data, Some(&mut capacity), None)
                .map_err(|_| FAILED)?;
            if data.is_null() || capacity < native_length {
                let _ = buffer.Unlock();
                return Err(FAILED);
            }
            let destination = std::slice::from_raw_parts_mut(data, length);
            if fill(destination).is_err() {
                let _ = buffer.Unlock();
                return Err(FAILED);
            }
            buffer.Unlock().map_err(|_| FAILED)?;
            buffer.SetCurrentLength(native_length).map_err(|_| FAILED)?;
            let sample = MFCreateSample().map_err(|_| FAILED)?;
            sample.AddBuffer(&buffer).map_err(|_| FAILED)?;
            sample
                .SetSampleTime(self.frame * self.duration)
                .map_err(|_| FAILED)?;
            sample
                .SetSampleDuration(self.duration)
                .map_err(|_| FAILED)?;
            self.frame += 1;
            self.transform
                .ProcessInput(0, &sample, 0)
                .map_err(|_| FAILED)?;
        }
        self.wait_for_output()?;
        self.take_output()
    }

    fn wait_for_input(&mut self) -> Result<(), &'static str> {
        self.wait_until(|encoder| encoder.need_input != 0)?;
        self.need_input -= 1;
        Ok(())
    }

    fn wait_for_output(&mut self) -> Result<(), &'static str> {
        self.wait_until(|encoder| encoder.have_output != 0)?;
        self.have_output -= 1;
        Ok(())
    }

    /// Whether the encoder still owes a picture (a slow one, now late).
    fn owes_output(&self) -> bool {
        self.have_output != 0
    }

    fn wait_until(&mut self, ready: impl Fn(&Self) -> bool) -> Result<(), &'static str> {
        let deadline = Instant::now() + Duration::from_millis(250);
        while !ready(self) {
            // SAFETY: Event polling stays on the worker that owns this MFT.
            let event = unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) };
            match event {
                Ok(event) => unsafe {
                    if event.GetStatus().map_err(|_| FAILED)?.is_err() {
                        return Err(FAILED);
                    }
                    match event.GetType().map_err(|_| FAILED)? as i32 {
                        kind if kind == METransformNeedInput.0 => self.need_input += 1,
                        kind if kind == METransformHaveOutput.0 => self.have_output += 1,
                        kind if kind == MEError.0 => return Err(FAILED),
                        _ => {}
                    }
                },
                Err(error) if error.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if Instant::now() >= deadline {
                        return Err(BUSY);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(_) => return Err(FAILED),
            }
        }
        Ok(())
    }

    fn take_output(&self) -> Result<(Vec<u8>, bool), &'static str> {
        // SAFETY: The output struct is fully initialized. Cruxy takes ownership of either the
        // transform-provided sample or Cruxy's cloned sample before releasing its native fields.
        unsafe {
            let own = if self.provides_samples {
                None
            } else {
                let info = self.transform.GetOutputStreamInfo(0).map_err(|_| FAILED)?;
                let size = output_buffer_size(&info, self.max_buffer_bytes)?;
                let buffer = MFCreateMemoryBuffer(size).map_err(|_| FAILED)?;
                let sample = MFCreateSample().map_err(|_| FAILED)?;
                sample.AddBuffer(&buffer).map_err(|_| FAILED)?;
                Some(sample)
            };
            let mut output = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(own.clone()),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            };
            let mut status = 0;
            let result =
                self.transform
                    .ProcessOutput(0, std::slice::from_mut(&mut output), &mut status);
            let sample = std::mem::ManuallyDrop::into_inner(output.pSample).or(own);
            drop(std::mem::ManuallyDrop::into_inner(output.pEvents));
            result.map_err(|_| FAILED)?;
            let sample = sample.ok_or(FAILED)?;
            let data = sample_bytes(&sample, self.max_bytes)?;
            crate::video::validate_source(&data).map_err(|_| FAILED)?;
            let keyframe = crate::video_codec::is_keyframe(&data);
            Ok((data, keyframe))
        }
    }
}

fn force_keyframe_value() -> VARIANT {
    VARIANT::from(1_u32)
}

fn output_buffer_size(info: &MFT_OUTPUT_STREAM_INFO, limit: usize) -> Result<u32, &'static str> {
    if info.cbSize == 0 || info.cbSize as usize > limit {
        return Err(FAILED);
    }
    Ok(info.cbSize)
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: Stop immediately; unsent video is disposable and flushing avoids blocking teardown.
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
        // An asynchronous MFT keeps work items on Media Foundation's work queues
        // (NVIDIA's posts its encode callbacks there), and one could still run after the
        // encoder was shut down and released: Cruxy crashed in ntdll on an RTWorkQ thread
        // inside nvEncMFTH264x.dll, mid-stream, when a slow picture (a busy GPU) made the
        // encoder look broken and it was dropped with that picture in flight. Shut down
        // and released only once whatever it had queued has long run.
        park(Parked {
            at: Instant::now(),
            transform: self.transform.clone(),
            events: self.events.clone(),
            codec: self.codec.clone(),
            activate: self._activate.0.clone(),
        });
    }
}

unsafe fn hardware_encoder() -> Result<IMFActivate, &'static str> {
    unsafe {
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mut entries = std::ptr::null_mut();
        let mut count = 0;
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &mut entries,
            &mut count,
        )
        .map_err(|_| UNAVAILABLE)?;
        if entries.is_null() {
            return Err(UNAVAILABLE);
        }
        if count == 0 {
            CoTaskMemFree(Some(entries.cast()));
            return Err(UNAVAILABLE);
        }
        let entries_slice = std::slice::from_raw_parts_mut(entries, count as usize);
        let selected = entries_slice.first_mut().and_then(Option::take);
        for entry in entries_slice {
            *entry = None;
        }
        CoTaskMemFree(Some(entries.cast()));
        selected.ok_or(UNAVAILABLE)
    }
}

unsafe fn video_type(
    config: Config,
    subtype: windows::core::GUID,
) -> Result<IMFMediaType, &'static str> {
    unsafe {
        let media_type = MFCreateMediaType().map_err(|_| UNAVAILABLE)?;
        media_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|_| UNAVAILABLE)?;
        media_type
            .SetGUID(&MF_MT_SUBTYPE, &subtype)
            .map_err(|_| UNAVAILABLE)?;
        media_type
            .SetUINT64(
                &MF_MT_FRAME_SIZE,
                (u64::from(config.width) << 32) | u64::from(config.height),
            )
            .map_err(|_| UNAVAILABLE)?;
        media_type
            .SetUINT64(&MF_MT_FRAME_RATE, u64::from(config.fps) << 32 | 1)
            .map_err(|_| UNAVAILABLE)?;
        media_type
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1_u64 << 32 | 1)
            .map_err(|_| UNAVAILABLE)?;
        media_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|_| UNAVAILABLE)?;
        Ok(media_type)
    }
}

fn sample_bytes(sample: &IMFSample, max_bytes: usize) -> Result<Vec<u8>, &'static str> {
    // SAFETY: Length is bounded before allocation; Lock's pointer is borrowed until Unlock.
    unsafe {
        if sample.GetTotalLength().map_err(|_| FAILED)? as usize > max_bytes {
            return Err(OVERSIZED);
        }
        let buffer = sample.ConvertToContiguousBuffer().map_err(|_| FAILED)?;
        let mut data = std::ptr::null_mut();
        let mut capacity = 0;
        let mut length = 0;
        buffer
            .Lock(&mut data, Some(&mut capacity), Some(&mut length))
            .map_err(|_| FAILED)?;
        let result = if data.is_null() || length > capacity || length as usize > max_bytes {
            Err(FAILED)
        } else {
            Ok(std::slice::from_raw_parts(data, length as usize).to_vec())
        };
        buffer.Unlock().map_err(|_| FAILED)?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hardware encoder replaced again and again mid-stream, as a Go Live
    /// does when viewers come and go or the connection's speed changes. Before
    /// the encoder was shut down properly this crashed the process inside the
    /// GPU's encoder (needs a hardware H.264 encoder: `cargo test -- --ignored`).
    #[test]
    #[ignore]
    fn replacing_the_hardware_encoder_mid_stream_is_safe() {
        let config = Config { width: 1280, height: 720, fps: 30, bit_rate: 4_000_000, max_bytes: 1 << 20, keyframe_interval: 60 };
        let Ok(first) = Encoder::new(config) else {
            eprintln!("no hardware encoder here");
            return;
        };
        drop(first);
        let len = 1280 * 720 * 3 / 2;
        for round in 0..60u32 {
            let mut encoder = Encoder::new(config).expect("hardware encoder");
            for frame in 0..(3 + round % 7) {
                let _ = encoder.encode_with(len, frame == 0, |out| {
                    for (i, b) in out.iter_mut().enumerate() {
                        *b = (i as u32).wrapping_mul(31).wrapping_add(round * 7 + frame) as u8;
                    }
                    Ok(())
                });
            }
            // Dropped with work in flight, straight away.
        }
    }
    #[test]
    fn larger_native_buffer_does_not_relax_encoded_sample_limit() {
        let _runtime = Runtime::open().unwrap();
        let limit = 64 * 1024;
        // Synthetic memory only: no transform, GPU, capture device or transport.
        unsafe {
            let capacity = 640 * 480 * 3 / 2;
            assert!(capacity > limit);
            let buffer = MFCreateMemoryBuffer(capacity as u32).unwrap();
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None).unwrap();
            std::ptr::write_bytes(data, 0x2a, capacity);
            buffer.Unlock().unwrap();
            buffer.SetCurrentLength(limit as u32).unwrap();
            let sample = MFCreateSample().unwrap();
            sample.AddBuffer(&buffer).unwrap();
            let encoded = sample_bytes(&sample, limit).unwrap();
            assert_eq!(encoded.len(), limit);
            assert!(encoded.iter().all(|&byte| byte == 0x2a));
            buffer.SetCurrentLength(limit as u32 + 1).unwrap();
            assert!(sample_bytes(&sample, limit).is_err());
        }

        {
            let mut info = MFT_OUTPUT_STREAM_INFO {
                dwFlags: 0,
                cbSize: 1280 * 720 * 3 / 2,
                cbAlignment: 0,
            };
            assert!(info.cbSize as usize > 64 * 1024);
            assert_eq!(
                output_buffer_size(&info, 1280 * 720 * 4).unwrap(),
                info.cbSize
            );
            assert!(output_buffer_size(&info, 1024).is_err());
            info.cbSize = 0;
            assert!(output_buffer_size(&info, 1280 * 720 * 4).is_err());
            info.cbSize = u32::MAX;
            assert!(output_buffer_size(&info, 1280 * 720 * 4).is_err());
        }

        {
            let value = force_keyframe_value();
            assert_eq!(value.vt(), windows::Win32::System::Variant::VT_UI4);
            assert_eq!(u32::try_from(&value).unwrap(), 1);
        }
    }
}
