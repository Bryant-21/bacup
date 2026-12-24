//! One worker thread per session decodes each track and writes volume-scaled blocks to an [`Output`] (cpal, or a null one in tests).

use std::collections::VecDeque;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as DecodeError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::formats::TrackType;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

pub const DEFAULT_VOLUME: f32 = 0.12;
const FRAMES_PER_BLOCK: usize = 4096;
const PAUSED_POLL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputFormat {
    pub rate: u32,
    pub channels: u16,
}

/// Where decoded samples go. Created on the worker thread (cpal streams are not `Send` everywhere).
pub trait Output {
    /// Blocks while the device is saturated.
    fn write(&mut self, samples: &[f32]);
    fn set_paused(&mut self, paused: bool);
    /// Drops audio that was queued but not yet heard (seek, track change).
    fn flush(&mut self);
}

pub type OpenOutput = Arc<dyn Fn() -> Result<(Box<dyn Output>, OutputFormat), String> + Send + Sync>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerState {
    pub active: bool,
    pub paused: bool,
    pub current_track: Option<PathBuf>,
    pub track_index: usize,
    pub track_count: usize,
    pub position_seconds: f64,
    pub duration_seconds: f64,
}

impl PlayerState {
    pub fn progress(&self) -> f32 {
        if self.duration_seconds <= 0.0 { 0.0 } else { (self.position_seconds / self.duration_seconds).clamp(0.0, 1.0) as f32 }
    }
}

/// `(index + delta) mod len`, a zero delta meaning "next" (a track that simply ended).
pub fn advance(index: usize, len: usize, delta: i32) -> usize {
    if len == 0 {
        return 0;
    }
    let step = if delta < 0 { len - 1 } else { 1 };
    (index + step) % len
}

pub fn seek_frame(progress: f32, total_frames: usize) -> usize {
    ((progress.clamp(0.0, 1.0) as f64 * total_frames as f64) as usize).min(total_frames)
}

#[derive(Default)]
struct Session {
    playlist: Vec<PathBuf>,
    index: usize,
    current: Option<PathBuf>,
    position: f64,
    duration: f64,
    paused: bool,
    alive: bool,
    stop: bool,
    track_change: Option<i32>,
    seek: Option<f32>,
}

struct Shared {
    session: Mutex<Session>,
    wake: Condvar,
    volume: Arc<Mutex<f32>>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Session> {
        self.session.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn volume(&self) -> f32 {
        *self.volume.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub struct MusicPlayer {
    shared: Arc<Shared>,
    volume: Arc<Mutex<f32>>,
    open: OpenOutput,
}

impl MusicPlayer {
    pub fn new(volume: f32, open: OpenOutput) -> Self {
        let volume = Arc::new(Mutex::new(volume.clamp(0.0, 1.0)));
        Self { shared: Self::fresh_shared(&volume), volume, open }
    }

    pub fn with_cpal(volume: f32) -> Self {
        Self::new(volume, Arc::new(open_cpal))
    }

    fn fresh_shared(volume: &Arc<Mutex<f32>>) -> Arc<Shared> {
        Arc::new(Shared { session: Mutex::default(), wake: Condvar::new(), volume: volume.clone() })
    }

    pub fn volume(&self) -> f32 {
        self.shared.volume()
    }

    pub fn set_volume(&self, volume: f32) {
        *self.volume.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = volume.clamp(0.0, 1.0);
    }

    pub fn snapshot(&self) -> PlayerState {
        let session = self.shared.lock();
        PlayerState {
            active: session.alive,
            paused: session.paused,
            current_track: session.current.clone(),
            track_index: session.index,
            track_count: session.playlist.len(),
            position_seconds: session.position,
            duration_seconds: session.duration,
        }
    }

    /// Ignored while a session is running or when `tracks` is empty.
    pub fn start(&mut self, tracks: Vec<PathBuf>) {
        if tracks.is_empty() || self.shared.lock().alive {
            return;
        }
        let shared = Self::fresh_shared(&self.volume);
        *shared.lock() = Session { playlist: tracks, alive: true, ..Session::default() };
        self.shared = shared.clone();
        let open = self.open.clone();
        std::thread::Builder::new()
            .name("bacup-conversion-music".into())
            .spawn(move || run(&shared, &open))
            .expect("spawn music thread");
    }

    /// Returns at once; the worker notices on its next block and exits, and the player already reads as idle.
    pub fn stop(&mut self) {
        {
            let mut session = self.shared.lock();
            session.stop = true;
            session.alive = false;
        }
        self.shared.wake.notify_all();
        self.shared = Self::fresh_shared(&self.volume);
    }

    fn with_live(&self, change: impl FnOnce(&mut Session)) {
        let mut session = self.shared.lock();
        if session.alive {
            change(&mut session);
        }
        drop(session);
        self.shared.wake.notify_all();
    }

    pub fn pause(&self) {
        self.with_live(|session| session.paused = true);
    }

    pub fn resume(&self) {
        self.with_live(|session| session.paused = false);
    }

    pub fn previous(&self) {
        self.with_live(|session| {
            session.track_change = Some(-1);
            session.seek = None;
        });
    }

    pub fn next(&self) {
        self.with_live(|session| {
            session.track_change = Some(1);
            session.seek = None;
        });
    }

    pub fn seek(&self, progress: f32) {
        self.with_live(|session| session.seek = Some(progress.clamp(0.0, 1.0)));
    }
}

impl Drop for MusicPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

enum Outcome {
    Finished,
    Stopped,
}

fn run(shared: &Shared, open: &OpenOutput) {
    run_tracks(shared, open);
    let mut session = shared.lock();
    if !session.stop {
        *session = Session::default();
    }
}

fn run_tracks(shared: &Shared, open: &OpenOutput) {
    let (mut output, format) = match open() {
        Ok(opened) => opened,
        Err(error) => {
            eprintln!("Unable to open the music output: {error}");
            return;
        }
    };
    let mut consecutive_failures = 0;
    loop {
        let (track, count) = {
            let mut session = shared.lock();
            if session.stop {
                return;
            }
            let track = session.playlist[session.index].clone();
            session.current = Some(track.clone());
            session.position = 0.0;
            session.duration = 0.0;
            session.seek = None;
            (track, session.playlist.len())
        };
        match play_track(shared, &track, format, output.as_mut()) {
            Ok(Outcome::Stopped) => return,
            Ok(Outcome::Finished) => consecutive_failures = 0,
            Err(error) => {
                consecutive_failures += 1;
                eprintln!("Unable to play conversion music {}: {error}", track.display());
            }
        }
        let mut session = shared.lock();
        if session.stop {
            return;
        }
        let delta = session.track_change.take().unwrap_or(0);
        session.index = advance(session.index, count, delta);
        if consecutive_failures >= count {
            return;
        }
    }
}

fn play_track(shared: &Shared, path: &Path, format: OutputFormat, output: &mut dyn Output) -> Result<Outcome, String> {
    let decoded = decode_file(path)?;
    let samples = convert(&decoded.samples, decoded.rate, decoded.channels, format);
    let channels = usize::from(format.channels);
    let total_frames = samples.len() / channels;
    let seconds = |frame: usize| frame as f64 / f64::from(format.rate);
    {
        let mut session = shared.lock();
        session.duration = seconds(total_frames);
        session.position = 0.0;
    }
    let mut frame = 0;
    let mut paused = false;
    loop {
        let mut session = shared.lock();
        if session.stop {
            return Ok(Outcome::Stopped);
        }
        if session.track_change.is_some() {
            output.flush();
            return Ok(Outcome::Finished);
        }
        if let Some(progress) = session.seek.take() {
            frame = seek_frame(progress, total_frames);
            session.position = seconds(frame);
            output.flush();
        }
        if session.paused != paused {
            paused = session.paused;
            output.set_paused(paused);
        }
        if paused {
            let _ = shared.wake.wait_timeout(session, PAUSED_POLL);
            continue;
        }
        if frame >= total_frames {
            return Ok(Outcome::Finished);
        }
        drop(session);
        let end = (frame + FRAMES_PER_BLOCK).min(total_frames);
        let volume = shared.volume();
        let block: Vec<f32> = samples[frame * channels..end * channels].iter().map(|sample| sample * volume).collect();
        output.write(&block);
        frame = end;
        shared.lock().position = seconds(frame);
    }
}

struct Decoded {
    samples: Vec<f32>,
    rate: u32,
    channels: usize,
}

fn decode_file(path: &Path) -> Result<Decoded, String> {
    let file = File::open(path).map_err(|error| error.to_string())?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, stream, FormatOptions::default(), MetadataOptions::default())
        .map_err(|error| error.to_string())?;
    let track = format.default_track(TrackType::Audio).ok_or("no audio track")?;
    let track_id = track.id;
    let parameters = track.codec_params.as_ref().and_then(|parameters| parameters.audio()).ok_or("missing codec parameters")?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(parameters, &AudioDecoderOptions::default())
        .map_err(|error| error.to_string())?;
    let mut decoded = Decoded { samples: Vec::new(), rate: 0, channels: 0 };
    let mut chunk = Vec::new();
    while let Some(packet) = format.next_packet().map_err(|error| error.to_string())? {
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buffer) => {
                decoded.rate = buffer.spec().rate();
                decoded.channels = buffer.spec().channels().count();
                chunk.clear();
                buffer.copy_to_vec_interleaved::<f32>(&mut chunk);
                decoded.samples.extend_from_slice(&chunk);
            }
            Err(DecodeError::IoError(_) | DecodeError::DecodeError(_)) => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    if decoded.samples.is_empty() || decoded.rate == 0 || decoded.channels == 0 {
        return Err("no audio samples".into());
    }
    Ok(decoded)
}

pub fn convert(samples: &[f32], rate: u32, channels: usize, target: OutputFormat) -> Vec<f32> {
    let out_channels = usize::from(target.channels);
    let in_frames = samples.len() / channels;
    let out_frames = (in_frames as u64 * u64::from(target.rate) / u64::from(rate)) as usize;
    let mut converted = Vec::with_capacity(out_frames * out_channels);
    for out_frame in 0..out_frames {
        let position = out_frame as f64 * f64::from(rate) / f64::from(target.rate);
        let low = (position as usize).min(in_frames - 1);
        let high = (low + 1).min(in_frames - 1);
        let fraction = (position - low as f64) as f32;
        for channel in 0..out_channels {
            let source = channel % channels;
            let (a, b) = (samples[low * channels + source], samples[high * channels + source]);
            converted.push(a + (b - a) * fraction);
        }
    }
    converted
}

struct CpalQueue {
    samples: Mutex<VecDeque<f32>>,
    paused: AtomicBool,
}

struct CpalOutput {
    queue: Arc<CpalQueue>,
    capacity: usize,
    _stream: cpal::Stream,
}

impl CpalQueue {
    fn samples(&self) -> MutexGuard<'_, VecDeque<f32>> {
        self.samples.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Output for CpalOutput {
    fn write(&mut self, samples: &[f32]) {
        loop {
            let mut queued = self.queue.samples();
            if queued.len() < self.capacity {
                queued.extend(samples);
                return;
            }
            drop(queued);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn set_paused(&mut self, paused: bool) {
        self.queue.paused.store(paused, Ordering::Relaxed);
    }

    fn flush(&mut self) {
        self.queue.samples().clear();
    }
}

fn open_cpal() -> Result<(Box<dyn Output>, OutputFormat), String> {
    let device = cpal::default_host().default_output_device().ok_or("no audio output device")?;
    let supported = device.default_output_config().map_err(|error| error.to_string())?;
    if supported.sample_format() != cpal::SampleFormat::F32 {
        return Err(format!("unsupported output sample format {}", supported.sample_format()));
    }
    let config: cpal::StreamConfig = supported.into();
    let format = OutputFormat { rate: config.sample_rate, channels: config.channels };
    let queue = Arc::new(CpalQueue { samples: Mutex::default(), paused: AtomicBool::new(false) });
    let callback_queue = queue.clone();
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [f32], _| {
                if callback_queue.paused.load(Ordering::Relaxed) {
                    data.fill(0.0);
                    return;
                }
                let mut queued = callback_queue.samples();
                for slot in data.iter_mut() {
                    *slot = queued.pop_front().unwrap_or(0.0);
                }
            },
            |error| eprintln!("Music output error: {error}"),
            None,
        )
        .map_err(|error| error.to_string())?;
    stream.play().map_err(|error| error.to_string())?;
    let capacity = format.rate as usize * usize::from(format.channels) / 5;
    Ok((Box::new(CpalOutput { queue, capacity, _stream: stream }), format))
}

#[cfg(test)]
pub mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    use super::*;

    pub const NULL_FORMAT: OutputFormat = OutputFormat { rate: 8000, channels: 2 };

    #[derive(Default)]
    pub struct Heard {
        pub samples: Mutex<Vec<f32>>,
        pub opens: AtomicUsize,
    }

    struct NullOutput(Arc<Heard>);

    impl Output for NullOutput {
        fn write(&mut self, samples: &[f32]) {
            self.0.samples.lock().unwrap().extend_from_slice(samples);
            std::thread::sleep(Duration::from_millis(20));
        }
        fn set_paused(&mut self, _: bool) {}
        fn flush(&mut self) {}
    }

    pub fn null_output() -> (OpenOutput, Arc<Heard>) {
        let heard = Arc::new(Heard::default());
        let sink = heard.clone();
        let open: OpenOutput = Arc::new(move || {
            sink.opens.fetch_add(1, Ordering::SeqCst);
            Ok((Box::new(NullOutput(sink.clone())) as Box<dyn Output>, NULL_FORMAT))
        });
        (open, heard)
    }

    pub fn write_wav(path: &Path, rate: u32, frames: u32, value: i16) {
        let data_len = frames * 4;
        let mut bytes = Vec::new();
        bytes.extend(b"RIFF");
        bytes.extend((36 + data_len).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(rate.to_le_bytes());
        bytes.extend((rate * 4).to_le_bytes());
        bytes.extend(4u16.to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(data_len.to_le_bytes());
        for _ in 0..frames * 2 {
            bytes.extend(value.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn wait_for(what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn advance_wraps_and_steps_back() {
        assert_eq!(advance(0, 3, 0), 1);
        assert_eq!(advance(2, 3, 0), 0);
        assert_eq!(advance(2, 3, 1), 0);
        assert_eq!(advance(0, 3, -1), 2);
        assert_eq!(advance(1, 3, -1), 0);
        assert_eq!(advance(0, 1, -1), 0);
    }

    #[test]
    fn seek_maps_progress_to_a_frame() {
        assert_eq!(seek_frame(0.5, 1000), 500);
        assert_eq!(seek_frame(2.0, 1000), 1000);
        assert_eq!(seek_frame(-1.0, 1000), 0);
        assert_eq!(seek_frame(0.5, 0), 0);
    }

    #[test]
    fn convert_resamples_and_maps_channels() {
        let stereo = [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0];
        let to_mono = convert(&stereo, 8000, 2, OutputFormat { rate: 8000, channels: 1 });
        assert_eq!(to_mono, [1.0; 4]);
        let doubled = convert(&stereo, 4000, 2, OutputFormat { rate: 8000, channels: 2 });
        assert_eq!(doubled.len(), 16);
        let to_surround = convert(&stereo, 8000, 2, OutputFormat { rate: 8000, channels: 4 });
        assert_eq!(&to_surround[..4], [1.0, -1.0, 1.0, -1.0]);
    }

    #[test]
    fn plays_a_wav_scaled_by_volume() {
        let dir = tempfile::tempdir().unwrap();
        let track = dir.path().join("a.wav");
        write_wav(&track, 8000, 8000, 16384);
        let (open, heard) = null_output();
        let mut player = MusicPlayer::new(0.5, open);
        player.start(vec![track]);
        wait_for("audio", || heard.samples.lock().unwrap().len() >= 8192);
        let state = player.snapshot();
        assert!(state.active && state.track_count == 1);
        assert_eq!(state.current_track.as_deref().and_then(Path::file_name).unwrap(), "a.wav");
        assert!((state.duration_seconds - 1.0).abs() < 1e-6);
        assert!((heard.samples.lock().unwrap()[0] - 0.25).abs() < 1e-3);
        player.stop();
        assert!(!player.snapshot().active);
    }

    #[test]
    fn track_end_advances_wraps_and_previous_next_move_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let tracks: Vec<PathBuf> = (0..3)
            .map(|index| {
                let path = dir.path().join(format!("{index}.wav"));
                write_wav(&path, 8000, 480_000, 1000);
                path
            })
            .collect();
        let (open, _heard) = null_output();
        let mut player = MusicPlayer::new(0.12, open);
        player.start(tracks);
        wait_for("first track", || player.snapshot().duration_seconds > 0.0);
        assert_eq!(player.snapshot().track_index, 0);
        player.next();
        wait_for("track 2", || player.snapshot().track_index == 1);
        player.previous();
        wait_for("track 1 again", || player.snapshot().track_index == 0);
        player.previous();
        wait_for("wrap to last", || player.snapshot().track_index == 2);
        wait_for("last track loaded", || player.snapshot().duration_seconds > 0.0);
        player.pause();
        wait_for("pause", || player.snapshot().paused);
        player.seek(0.5);
        wait_for("seek", || player.snapshot().position_seconds >= 29.9);
        assert!(player.snapshot().paused);
        player.resume();
        wait_for("resume", || !player.snapshot().paused);
        player.stop();
    }

    #[test]
    fn a_short_track_ends_and_the_next_one_starts() {
        let dir = tempfile::tempdir().unwrap();
        let tracks: Vec<PathBuf> = ["a.wav", "b.wav"]
            .iter()
            .map(|name| {
                let path = dir.path().join(name);
                write_wav(&path, 8000, 800, 1000);
                path
            })
            .collect();
        let (open, _heard) = null_output();
        let mut player = MusicPlayer::new(0.12, open);
        player.start(tracks);
        wait_for("second track", || player.snapshot().track_index == 1);
        wait_for("wrapped", || player.snapshot().track_index == 0 && player.snapshot().active);
        player.stop();
    }

    #[test]
    fn playback_stops_after_every_track_fails_in_a_row_but_a_good_one_resets_the_count() {
        let dir = tempfile::tempdir().unwrap();
        let bad = |name: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, b"not audio").unwrap();
            path
        };
        let (open, heard) = null_output();
        let mut player = MusicPlayer::new(0.12, open);
        player.start(vec![bad("a.wav"), bad("b.wav"), dir.path().join("missing.wav")]);
        wait_for("idle", || heard.opens.load(Ordering::SeqCst) == 1 && !player.snapshot().active);
        assert!(heard.samples.lock().unwrap().is_empty());

        let good = dir.path().join("good.wav");
        write_wav(&good, 8000, 800, 1000);
        player.start(vec![bad("c.wav"), good]);
        wait_for("good track played", || heard.samples.lock().unwrap().len() >= 1600);
        assert!(player.snapshot().active);
        player.stop();
    }

    #[test]
    fn a_failed_output_open_ends_the_session() {
        let open: OpenOutput = Arc::new(|| Err("no device".into()));
        let mut player = MusicPlayer::new(0.12, open);
        player.start(vec![PathBuf::from("x.wav")]);
        wait_for("idle", || !player.snapshot().active);
    }
}
