//! Read aloud: speaks the highlighted text with Phonon 31M, a small English
//! voice model. It runs on the CPU, so the graphics card stays free for the
//! model that explains and rewrites. The voice downloads once, the first time
//! it's asked for, and nothing it reads leaves the PC.
//!
//! One thread owns the voice and reads one text at a time, playing the start
//! while the rest is still being made.

#[cfg(windows)]
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ptts::checkpoint::{Checkpoint, ResolveOptions};
use ptts::preprocess::Lang;
use ptts::synth::{DeviceKind, Quant, Synth};
#[cfg(windows)]
use windows::Win32::Media::Audio::{
    CALLBACK_NULL, HWAVEOUT, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR, WHDR_DONE, waveOutClose, waveOutOpen, waveOutPause,
    waveOutPrepareHeader, waveOutReset, waveOutRestart, waveOutUnprepareHeader, waveOutWrite,
};
#[cfg(windows)]
use windows::core::PSTR;

use crate::local::{self, ModelFile};

const VOICE: &str = "Maeve";
const WEIGHTS: &str = "model.q8.gguf";

/// Phonon 31M (Gradium, October 2026), picked in a December 2026 bake-off: it
/// starts speaking sooner than the others tried, has a Rust runtime, and reads
/// numbers and links by itself. The model and the voice are Apache 2.0. Pinned
/// to revisions so the checksums stay valid.
const FILES: [ModelFile; 4] = [
    ModelFile {
        name: "Phonon settings",
        file: "config.json",
        url: "https://huggingface.co/gradium/phonon-31m-en/resolve/92741c5b07d085ff840e26fea8ce43110b87852f/config.json",
        size: 4_634,
        sha256: "b5d0f88353638370d94035b7d73d7d6577c0554d78f8d7ecfd40490aae39ae85",
    },
    ModelFile {
        name: "Phonon tokenizer",
        file: "tokenizer.json",
        url: "https://huggingface.co/gradium/phonon-31m-en/resolve/92741c5b07d085ff840e26fea8ce43110b87852f/tokenizer.json",
        size: 277_967,
        sha256: "691a00068fa7b989f2f3e5ae5daa2d1a5bb319f2d5360deafcfb19a8bb6e7936",
    },
    ModelFile {
        name: "Maeve, a British voice",
        file: "maeve.safetensors",
        url: "https://huggingface.co/gradium/phonon-voices/resolve/a0637bef1714e5a42545a52932fedd71ed9ed522/voices/6PWnV0Nq4wu7RVBT.safetensors",
        size: 256_136,
        sha256: "56494ee67d533ad227ff0dfd0b1c13ff5aa91f1ad6e596e66c2986ba3005e844",
    },
    ModelFile {
        name: "Phonon 31M",
        file: WEIGHTS,
        url: "https://huggingface.co/gradium/phonon-31m-en/resolve/92741c5b07d085ff840e26fea8ce43110b87852f/model.q8.gguf",
        size: 64_512_352,
        sha256: "a7d9aad2cd6dc66473f24a08bc6d2939030ef4d751ef82349361fbef3272dbae",
    },
];

/// The loaded voice takes about 250 MB, and loads again in well under a second.
const FREE_AFTER: Duration = Duration::from_secs(5 * 60);
/// Audio ready before playback starts, so a slow moment can't cause a gap.
const HEAD_START: Duration = Duration::from_millis(240);
/// How far ahead of the listener to work; a stopped reading wastes no more.
const AHEAD: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(15);

#[derive(Debug, Clone, PartialEq)]
pub enum Speech {
    Off,
    Downloading { percent: u64 },
    /// Asked for, with no sound yet.
    Starting,
    Speaking,
    Failed(String),
}

impl Speech {
    pub fn is_on(&self) -> bool {
        matches!(self, Self::Downloading { .. } | Self::Starting | Self::Speaking)
    }
}

/// The latest request's number and how it's going. A reading whose number is
/// no longer the latest stops, and can't change what shows.
static LATEST: Mutex<(u64, Speech)> = Mutex::new((0, Speech::Off));
static WORKER: OnceLock<Sender<Message>> = OnceLock::new();
static NOTIFY: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

enum Message {
    /// Load the voice, if it's downloaded.
    Prepare,
    Speak { id: u64, text: String },
}

fn latest() -> std::sync::MutexGuard<'static, (u64, Speech)> {
    LATEST.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn state() -> Speech {
    latest().1.clone()
}

/// Called whenever the state changes, so the bubble can redraw.
pub fn on_change(notify: impl Fn() + Send + Sync + 'static) {
    let _ = NOTIFY.set(Box::new(notify));
}

fn notify() {
    if let Some(notify) = NOTIFY.get() {
        notify();
    }
}

/// Replaces the latest request, which stops the one before it.
fn replace(state: Speech) -> u64 {
    let (id, changed) = {
        let mut latest = latest();
        latest.0 += 1;
        let changed = latest.1 != state;
        latest.1 = state;
        (latest.0, changed)
    };
    if changed {
        notify();
    }
    id
}

/// How request `id` is going; ignored once a newer one replaced it.
fn report(id: u64, state: Speech) {
    {
        let mut latest = latest();
        if latest.0 != id || latest.1 == state {
            return;
        }
        latest.1 = state;
    }
    notify();
}

/// A download carries on when its bubble closes, so its progress goes to
/// whichever request is waiting for the voice now.
fn report_download(percent: u64) {
    let id = {
        let latest = latest();
        if !matches!(latest.1, Speech::Starting | Speech::Downloading { .. }) {
            return;
        }
        latest.0
    };
    report(id, Speech::Downloading { percent });
}

fn is_latest(id: u64) -> bool {
    latest().0 == id
}

/// Reads `text` aloud, in place of anything being read.
pub fn speak(text: String) {
    let id = replace(Speech::Starting);
    send(Message::Speak { id, text });
}

pub fn stop() {
    replace(Speech::Off);
}

/// Loads a downloaded voice ahead of the button, so it answers at once.
pub fn prepare() {
    if is_downloaded() {
        send(Message::Prepare);
    }
}

/// Shows a state without a voice, for the preview scenes.
pub fn preview(state: Speech) {
    replace(state);
}

fn send(message: Message) {
    let worker = WORKER.get_or_init(|| {
        let (messages, queue) = mpsc::channel();
        std::thread::Builder::new().name("read-aloud".into()).spawn(move || work(queue)).expect("spawn the speech thread");
        messages
    });
    let _ = worker.send(message);
}

fn work(queue: mpsc::Receiver<Message>) {
    // Past about six threads it gets slower, and half are left for everything else.
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    xn::set_num_threads((cores / 2).clamp(1, 6));
    let mut voice: Option<Synth> = None;
    loop {
        let message = if voice.is_some() {
            match queue.recv_timeout(FREE_AFTER) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) => {
                    voice = None;
                    eprintln!("speech: freed the voice");
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match queue.recv() {
                Ok(message) => message,
                Err(_) => return,
            }
        };
        match message {
            Message::Prepare => {
                if let Err(error) = ready(&mut voice) {
                    eprintln!("speech: {error}");
                }
            }
            Message::Speak { id, .. } if !is_latest(id) => {}
            Message::Speak { id, text } => {
                let result = ready(&mut voice).and_then(|voice| read(voice, id, &text));
                if let Err(error) = &result {
                    eprintln!("speech: {error}");
                }
                report(id, result.err().map_or(Speech::Off, Speech::Failed));
            }
        }
    }
}

/// The voice, downloaded and loaded first if it has to be.
fn ready(voice: &mut Option<Synth>) -> Result<&Synth, String> {
    if voice.is_none() {
        let dir = dir().ok_or("LOCALAPPDATA isn't set, so there's nowhere to keep the voice.")?;
        fetch(&dir)?;
        let started = Instant::now();
        let loaded = load(&dir).map_err(|error| format!("Couldn't load the voice: {error}"))?;
        // The first words take about half a second longer than later ones.
        if let Ok(stream) = loaded.stream("Ready.") {
            stream.for_each(drop);
        }
        eprintln!("speech: loaded and warmed in {} ms", started.elapsed().as_millis());
        *voice = Some(loaded);
    }
    Ok(voice.as_ref().expect("loaded above"))
}

fn load(dir: &Path) -> ptts::Result<Synth> {
    let checkpoint = Checkpoint::resolve(dir, ResolveOptions { quant: Quant::Q80, weights: Some(WEIGHTS) })?;
    checkpoint.builder(Lang::En).device(DeviceKind::Cpu).add_voice(VOICE, dir.join("maeve.safetensors")).voice(VOICE).build()
}

fn dir() -> Option<PathBuf> {
    local::models_dir().map(|dir| dir.join("phonon-31m-en"))
}

fn has(dir: &Path, file: &ModelFile) -> bool {
    std::fs::metadata(dir.join(file.file)).is_ok_and(|meta| meta.len() == file.size)
}

pub fn is_downloaded() -> bool {
    dir().is_some_and(|dir| FILES.iter().all(|file| has(&dir, file)))
}

fn fetch(dir: &Path) -> Result<(), String> {
    let total: u64 = FILES.iter().map(|file| file.size).sum();
    let mut before = 0;
    for file in &FILES {
        if !has(dir, file) {
            eprintln!("speech: downloading {}", file.name);
            local::fetch(file, &dir.join(file.file), &|status| {
                if let local::Status::Downloading { done, .. } = status {
                    report_download(local::percent(before + done, total));
                }
            })
            .map_err(|error| format!("Couldn't get the voice. {error}"))?;
        }
        before += file.size;
    }
    Ok(())
}

/// Makes and plays `text` until it ends or a newer request replaces it.
fn read(voice: &Synth, id: u64, text: &str) -> Result<(), String> {
    if !text.chars().any(char::is_alphanumeric) {
        return Err("There are no words to read in that.".into());
    }
    let asked = Instant::now();
    let failed = |error: ptts::Error| format!("Couldn't read that aloud: {error}");
    let stream = voice.stream(text).map_err(failed)?;
    let mut player = Player::open(stream.sample_rate())?;
    let mut playing = false;
    for chunk in stream {
        let chunk = chunk.map_err(failed)?;
        if !is_latest(id) {
            return Ok(());
        }
        player.queue(&chunk)?;
        if !playing && player.waiting() >= HEAD_START {
            playing = true;
            player.start();
            report(id, Speech::Speaking);
            eprintln!("speech: reading {} chars, first sound after {} ms", text.chars().count(), asked.elapsed().as_millis());
        }
        while player.waiting() > AHEAD && is_latest(id) {
            std::thread::sleep(POLL);
        }
    }
    if !playing {
        player.start();
        report(id, Speech::Speaking);
    }
    while !player.waiting().is_zero() && is_latest(id) {
        std::thread::sleep(POLL);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Playback

/// Plays mono audio on the default output through Windows' own mixer, which
/// also converts the sample rate. It opens paused; dropping it goes silent.
#[cfg(windows)]
struct Player {
    out: HWAVEOUT,
    rate: u32,
    /// Windows reads both until it marks the header done, so neither may move.
    blocks: VecDeque<(Box<WAVEHDR>, Box<[i16]>)>,
}

#[cfg(windows)]
const HEADER: u32 = size_of::<WAVEHDR>() as u32;

#[cfg(windows)]
impl Player {
    fn open(rate: u32) -> Result<Self, String> {
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut out = HWAVEOUT::default();
        // SAFETY: both pointers outlive the call.
        check(unsafe { waveOutOpen(Some(&mut out), WAVE_MAPPER, &format, None, None, CALLBACK_NULL) })?;
        let player = Self { out, rate, blocks: VecDeque::new() };
        // SAFETY: `out` was just opened.
        check(unsafe { waveOutPause(out) })?;
        Ok(player)
    }

    fn queue(&mut self, samples: &[f32]) -> Result<(), String> {
        if samples.is_empty() {
            return Ok(());
        }
        let mut pcm: Box<[i16]> = samples.iter().map(|s| (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).collect();
        let mut header =
            Box::new(WAVEHDR { lpData: PSTR(pcm.as_mut_ptr().cast()), dwBufferLength: (pcm.len() * 2) as u32, ..Default::default() });
        // SAFETY: the header and its samples are boxed, and kept in `blocks`
        // until Windows is done with them.
        unsafe {
            check(waveOutPrepareHeader(self.out, &mut *header, HEADER))?;
            if let Err(error) = check(waveOutWrite(self.out, &mut *header, HEADER)) {
                waveOutUnprepareHeader(self.out, &mut *header, HEADER);
                return Err(error);
            }
        }
        self.blocks.push_back((header, pcm));
        Ok(())
    }

    fn start(&self) {
        // SAFETY: `out` is open until drop.
        unsafe { waveOutRestart(self.out) };
    }

    /// Roughly how much is queued and not played yet. Lets go of finished blocks.
    fn waiting(&mut self) -> Duration {
        while let Some((header, _)) = self.blocks.front_mut() {
            // SAFETY: Windows sets the flag from another thread, hence volatile.
            if unsafe { std::ptr::read_volatile(&raw const header.dwFlags) } & WHDR_DONE == 0 {
                break;
            }
            // SAFETY: a done header may be unprepared and freed.
            unsafe { waveOutUnprepareHeader(self.out, &mut **header, HEADER) };
            self.blocks.pop_front();
        }
        let samples: usize = self.blocks.iter().map(|(_, pcm)| pcm.len()).sum();
        Duration::from_secs_f64(samples as f64 / f64::from(self.rate))
    }
}

#[cfg(windows)]
impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: the reset marks every block done, so they can be unprepared
        // here and freed once this returns.
        unsafe {
            waveOutReset(self.out);
            for (header, _) in &mut self.blocks {
                waveOutUnprepareHeader(self.out, &mut **header, HEADER);
            }
            waveOutClose(self.out);
        }
    }
}

#[cfg(windows)]
fn check(code: u32) -> Result<(), String> {
    if code == 0 { Ok(()) } else { Err(format!("Couldn't play sound. Check that Windows has a speaker or headphones to play it on (error {code}).")) }
}

#[cfg(target_os = "macos")]
struct Player {
    queue: *mut std::ffi::c_void,
    queued_samples: Box<std::sync::atomic::AtomicUsize>,
    rate: u32,
    started: bool,
}

#[cfg(target_os = "macos")]
mod audio_queue {
    use std::ffi::c_void;

    pub const K_AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
    pub const K_AUDIO_FORMAT_FLAG_IS_SIGNED_INTEGER: u32 = 1 << 2;
    pub const K_AUDIO_FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;

    #[repr(C)]
    pub struct AudioStreamBasicDescription {
        pub m_sample_rate: f64,
        pub m_format_id: u32,
        pub m_format_flags: u32,
        pub m_bytes_per_packet: u32,
        pub m_frames_per_packet: u32,
        pub m_bytes_per_frame: u32,
        pub m_channels_per_frame: u32,
        pub m_bits_per_channel: u32,
        pub m_reserved: u32,
    }

    #[repr(C)]
    pub struct AudioQueueBuffer {
        pub m_audio_data_bytes_capacity: u32,
        pub m_audio_data: *mut c_void,
        pub m_audio_data_byte_size: u32,
        pub m_user_data: *mut c_void,
        pub m_packet_description_capacity: u32,
        pub m_packet_descriptions: *mut c_void,
        pub m_packet_description_count: u32,
    }

    pub type AudioQueueOutputCallback =
        unsafe extern "C" fn(user_data: *mut c_void, queue: *mut c_void, buffer: *mut AudioQueueBuffer);

    #[link(name = "AudioToolbox", kind = "framework")]
    unsafe extern "C" {
        pub fn AudioQueueNewOutput(
            format: *const AudioStreamBasicDescription,
            callback: AudioQueueOutputCallback,
            user_data: *mut c_void,
            callback_run_loop: *mut c_void,
            callback_run_loop_mode: *const c_void,
            flags: u32,
            out_queue: *mut *mut c_void,
        ) -> i32;
        pub fn AudioQueueAllocateBuffer(
            queue: *mut c_void,
            buffer_byte_size: u32,
            out_buffer: *mut *mut AudioQueueBuffer,
        ) -> i32;
        pub fn AudioQueueEnqueueBuffer(
            queue: *mut c_void,
            buffer: *mut AudioQueueBuffer,
            num_packet_descs: u32,
            packet_descs: *const c_void,
        ) -> i32;
        pub fn AudioQueueFreeBuffer(queue: *mut c_void, buffer: *mut AudioQueueBuffer) -> i32;
        pub fn AudioQueueStart(queue: *mut c_void, start_time: *const c_void) -> i32;
        pub fn AudioQueueStop(queue: *mut c_void, immediate: u8) -> i32;
        pub fn AudioQueueDispose(queue: *mut c_void, immediate: u8) -> i32;
    }
}

#[cfg(target_os = "macos")]
fn sub_saturating(counter: &std::sync::atomic::AtomicUsize, amount: usize) {
    use std::sync::atomic::Ordering;
    let mut current = counter.load(Ordering::Acquire);
    while let Err(actual) = counter.compare_exchange_weak(
        current,
        current.saturating_sub(amount),
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        current = actual;
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn on_buffer_done(
    user_data: *mut std::ffi::c_void,
    queue: *mut std::ffi::c_void,
    buffer: *mut audio_queue::AudioQueueBuffer,
) {
    use std::sync::atomic::AtomicUsize;
    if !user_data.is_null() && !buffer.is_null() {
        let samples = unsafe { (*buffer).m_audio_data_byte_size as usize / 2 };
        let pending = unsafe { &*(user_data as *const AtomicUsize) };
        sub_saturating(pending, samples);
    }
    if !queue.is_null() && !buffer.is_null() {
        unsafe { audio_queue::AudioQueueFreeBuffer(queue, buffer) };
    }
}

#[cfg(target_os = "macos")]
impl Player {
    fn open(rate: u32) -> Result<Self, String> {
        use std::ptr;
        use std::sync::atomic::AtomicUsize;
        let format = audio_queue::AudioStreamBasicDescription {
            m_sample_rate: f64::from(rate),
            m_format_id: audio_queue::K_AUDIO_FORMAT_LINEAR_PCM,
            m_format_flags: audio_queue::K_AUDIO_FORMAT_FLAG_IS_SIGNED_INTEGER
                | audio_queue::K_AUDIO_FORMAT_FLAG_IS_PACKED,
            m_bytes_per_packet: 2,
            m_frames_per_packet: 1,
            m_bytes_per_frame: 2,
            m_channels_per_frame: 1,
            m_bits_per_channel: 16,
            m_reserved: 0,
        };
        let mut queued_samples = Box::new(AtomicUsize::new(0));
        let user_data = (&mut *queued_samples as *mut AtomicUsize).cast();
        let mut queue: *mut std::ffi::c_void = ptr::null_mut();
        let status = unsafe {
            audio_queue::AudioQueueNewOutput(&format, on_buffer_done, user_data, ptr::null_mut(), ptr::null(), 0, &mut queue)
        };
        if status != 0 || queue.is_null() {
            return Err(format!("Couldn't play sound. Check that your Mac has an audio output device (error {status})."));
        }
        Ok(Self { queue, queued_samples, rate, started: false })
    }

    fn queue(&mut self, samples: &[f32]) -> Result<(), String> {
        use std::ptr;
        use std::sync::atomic::Ordering;
        if samples.is_empty() {
            return Ok(());
        }
        let pcm: Vec<i16> = samples.iter().map(|s| (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).collect();
        let byte_len = (pcm.len() * 2) as u32;
        let mut buffer: *mut audio_queue::AudioQueueBuffer = ptr::null_mut();
        let status = unsafe { audio_queue::AudioQueueAllocateBuffer(self.queue, byte_len, &mut buffer) };
        if status != 0 || buffer.is_null() {
            return Err(format!("Couldn't buffer sound for playback (error {status})."));
        }
        unsafe {
            ptr::copy_nonoverlapping(pcm.as_ptr().cast::<u8>(), (*buffer).m_audio_data.cast::<u8>(), byte_len as usize);
            (*buffer).m_audio_data_byte_size = byte_len;
        }
        self.queued_samples.fetch_add(pcm.len(), Ordering::AcqRel);
        let status = unsafe { audio_queue::AudioQueueEnqueueBuffer(self.queue, buffer, 0, ptr::null()) };
        if status != 0 {
            sub_saturating(&self.queued_samples, pcm.len());
            unsafe { audio_queue::AudioQueueFreeBuffer(self.queue, buffer) };
            return Err(format!("Couldn't queue sound for playback (error {status})."));
        }
        Ok(())
    }

    fn start(&mut self) {
        if !self.started {
            self.started = true;
            unsafe { audio_queue::AudioQueueStart(self.queue, std::ptr::null()) };
        }
    }

    fn waiting(&mut self) -> Duration {
        use std::sync::atomic::Ordering;
        let samples = self.queued_samples.load(Ordering::Acquire);
        Duration::from_secs_f64(samples as f64 / f64::from(self.rate))
    }
}

#[cfg(target_os = "macos")]
impl Drop for Player {
    fn drop(&mut self) {
        // Stopping and disposing synchronously drains callbacks before `queued_samples` drops.
        unsafe {
            audio_queue::AudioQueueStop(self.queue, 1);
            audio_queue::AudioQueueDispose(self.queue, 1);
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
struct Player;

#[cfg(not(any(windows, target_os = "macos")))]
impl Player {
    fn open(_rate: u32) -> Result<Self, String> {
        Err("Read aloud isn't implemented on this OS yet.".into())
    }

    fn queue(&mut self, _samples: &[f32]) -> Result<(), String> {
        Ok(())
    }

    fn start(&self) {}

    fn waiting(&mut self) -> Duration {
        Duration::ZERO
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_request_stops_and_cannot_change_what_shows() {
        let first = replace(Speech::Starting);
        report(first, Speech::Speaking);
        assert_eq!(state(), Speech::Speaking);
        stop();
        assert!(!is_latest(first));
        report(first, Speech::Failed("late".into()));
        assert_eq!(state(), Speech::Off);
        // A download nobody is waiting for stays quiet; the next request shows it.
        report_download(10);
        assert_eq!(state(), Speech::Off);
        let second = replace(Speech::Starting);
        report_download(20);
        assert_eq!(state(), Speech::Downloading { percent: 20 });
        assert!(is_latest(second));
        stop();
    }

    /// Downloads the voice if needed: `cargo test --release -- --ignored odd`.
    /// Release builds abort on a panic, so nothing a user can select may cause one.
    #[test]
    #[ignore]
    fn odd_selections_are_read_without_failing() {
        let mut voice = None;
        let voice = ready(&mut voice).unwrap();
        let long_word = "a1".repeat(3_000);
        let many_lines = "- one\r\n- two\r\n\r\n\t- three\n".repeat(20);
        for text in [
            "a", "7", "Hi \u{1f600}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}!", "\u{4f60}\u{597d}\u{ff0c}\u{4e16}\u{754c}", "\u{645}\u{631}\u{62d}\u{628}\u{627}", "a\u{0}b\u{7}c", "e\u{301}\u{301}\u{301}",
            "1/0 -- 99999999999999999999999999999999.99999% $$$5 31/02/2026 25:61", "{\"a\":[1,2,{\"b\":null}]}", "https://x.y/?q=%F0%9F%98%80#", &long_word, &many_lines,
        ] {
            let shown: String = text.chars().take(40).collect();
            let started = Instant::now();
            let mut samples = 0;
            let stream = voice.stream(text).unwrap_or_else(|error| panic!("{shown:?}: {error}"));
            let rate = stream.sample_rate();
            for chunk in stream {
                samples += chunk.unwrap_or_else(|error| panic!("{shown:?}: {error}")).len();
                // Enough to have gone through the text's oddities; the long ones take minutes.
                if samples > rate as usize * 20 {
                    break;
                }
            }
            eprintln!("{shown:?}: {:.1} s of audio in {} ms", samples as f64 / f64::from(rate), started.elapsed().as_millis());
            assert!(samples > 0, "{shown:?}: no audio");
        }
    }

    /// Plays a sentence out loud: `cargo test --release -- --ignored plays`.
    #[test]
    #[ignore]
    fn plays_to_the_end_and_stops_when_replaced() {
        let wait_for = |wanted: &dyn Fn(&Speech) -> bool| {
            let started = Instant::now();
            while !wanted(&state()) {
                assert!(started.elapsed() < Duration::from_secs(120), "stuck at {:?}", state());
                std::thread::sleep(Duration::from_millis(5));
            }
            started.elapsed()
        };
        speak("This is Maeve, reading a short sentence to the end.".into());
        wait_for(&|s| *s == Speech::Speaking);
        let spoke = wait_for(&|s| !s.is_on());
        assert_eq!(state(), Speech::Off);
        assert!(spoke > Duration::from_secs(1), "only {spoke:?} of sound");
        speak("This one is cut off long before it gets anywhere near the end of what it was going to say.".into());
        wait_for(&|s| *s == Speech::Speaking);
        std::thread::sleep(Duration::from_millis(600));
        stop();
        assert_eq!(state(), Speech::Off);
        // The thread has moved on once it can speak again.
        speak("Stopped.".into());
        assert!(wait_for(&|s| *s == Speech::Speaking) < Duration::from_secs(2));
        wait_for(&|s| !s.is_on());
    }
}
