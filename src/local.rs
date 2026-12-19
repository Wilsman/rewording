//! On-device model: Gemma 4 E2B (a 3.1 GB GGUF) run in-process with llama.cpp
//! on the GPU through Vulkan, the way Hex runs its speech models. It downloads
//! once on first launch; after that there's no key and no network.
//!
//! One thread owns the model and runs requests in order. A request can stop
//! between tokens, so a dismissed explanation doesn't hold up the next rewrite.

use std::io::{Read, Write};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::sampling::LlamaSampler;
use sha2::{Digest, Sha256};

pub struct ModelFile {
    pub name: &'static str,
    pub file: &'static str,
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// Picked in a December 2026 bake-off: on an RTX 4080 SUPER a short rewrite
/// takes 0.1 to 0.3 s, it always starts explanations with the `[[Kind]]` tag,
/// and it keeps URLs and @mentions. Apache 2.0. Pinned to a revision so the
/// checksum stays valid.
pub const MODEL: ModelFile = ModelFile {
    name: "Gemma 4 E2B",
    file: "gemma-4-E2B-it-Q4_K_M.gguf",
    url: "https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF/resolve/0314792d7f1f7e229411f620751375812bb9faf2/gemma-4-E2B-it-Q4_K_M.gguf",
    size: 3_106_738_272,
    sha256: "740185b21d22ceb83a11c3aa62ad5842ef32c70f6096d756bbee85a1e4ec34b8",
};

/// Selections longer than this many tokens are cut, with a note, rather than
/// failing. About 6,000 words.
pub const MAX_INPUT_TOKENS: usize = 8192;

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Missing,
    Downloading { done: u64, total: u64 },
    Verifying,
    Loading,
    Ready,
    /// Freed after sitting unused; the next request loads it again.
    Unloaded,
    Failed(String),
}

impl Status {
    /// Why a request can't run yet, in words for the pill or bubble.
    pub fn blocker(&self) -> Option<String> {
        match self {
            Self::Ready | Self::Loading | Self::Unloaded => None,
            Self::Missing => Some("The on-device model isn't downloaded yet. Open Settings to download it.".into()),
            Self::Downloading { done, total } => {
                Some(format!("The on-device model is still downloading ({}%). Try again when it's done.", percent(*done, *total)))
            }
            Self::Verifying => Some("The on-device model is almost ready. Try again in a few seconds.".into()),
            Self::Failed(error) => Some(error.clone()),
        }
    }
}

pub fn percent(done: u64, total: u64) -> u64 {
    (done * 100).checked_div(total).unwrap_or(0).min(100)
}

static STATUS: Mutex<Status> = Mutex::new(Status::Missing);
static STARTED: AtomicBool = AtomicBool::new(false);
static WORKER: Mutex<Option<Sender<Message>>> = Mutex::new(None);
static NOTIFY: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
/// Seconds the model may sit unused before it's freed; 0 keeps it loaded.
static UNLOAD_AFTER_SECS: AtomicU64 = AtomicU64::new(0);

/// How long the loaded model may sit unused before it's freed (the way Hex's
/// "Free memory when idle" works). None keeps it loaded for good.
pub fn set_unload_after(after: Option<Duration>) {
    let secs = after.map_or(0, |after| after.as_secs().max(1));
    if UNLOAD_AFTER_SECS.swap(secs, Ordering::AcqRel) != secs {
        // Wake the model thread so the new time applies to the wait it's in.
        if let Some(worker) = WORKER.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            let _ = worker.send(Message::Recheck);
        }
    }
}

/// Frees the loaded model from memory now. The next request loads it again.
pub fn unload_now() {
    if let Some(worker) = WORKER.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        let _ = worker.send(Message::Unload);
    }
}

fn unload_after() -> Option<Duration> {
    match UNLOAD_AFTER_SECS.load(Ordering::Acquire) {
        0 => None,
        secs => Some(Duration::from_secs(secs)),
    }
}

pub fn status() -> Status {
    STATUS.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

pub fn set_status(status: Status) {
    *STATUS.lock().unwrap_or_else(|p| p.into_inner()) = status;
    if let Some(notify) = NOTIFY.get() {
        notify();
    }
}

/// Asks Settings to redraw, for a change that isn't a status (a new entry in the history).
pub fn notify() {
    if let Some(notify) = NOTIFY.get() {
        notify();
    }
}

/// Called whenever the status changes, so Settings can redraw.
pub fn on_change(notify: impl Fn() + Send + Sync + 'static) {
    let _ = NOTIFY.set(Box::new(notify));
}

/// `REWORDING_MODEL_DIR` keeps test downloads off the system drive.
pub fn models_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("REWORDING_MODEL_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    crate::store::local_data().map(|dir| dir.join("Rewording").join("models"))
}

fn model_path() -> Option<PathBuf> {
    models_dir().map(|dir| dir.join(MODEL.file))
}

pub fn is_downloaded() -> bool {
    model_path().and_then(|path| std::fs::metadata(path).ok()).is_some_and(|meta| meta.len() == MODEL.size)
}

/// Downloads the model if needed, then loads it. Safe to call again: it does
/// nothing while running, and retries after a failure.
pub fn start(download: bool) {
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    if !download && !is_downloaded() {
        STARTED.store(false, Ordering::Release);
        set_status(Status::Missing);
        return;
    }
    let (tasks, queue) = mpsc::channel::<Message>();
    *WORKER.lock().unwrap_or_else(|p| p.into_inner()) = Some(tasks);
    std::thread::Builder::new()
        .name("local-model".into())
        .spawn(move || {
            let loaded = fetch_model().and_then(|path| {
                set_status(Status::Loading);
                let started = Instant::now();
                let local = Local::load(&path, !cfg!(debug_assertions))?;
                crate::stats::record_load(started.elapsed().as_millis());
                local.warm_up();
                eprintln!("local: loaded and warmed in {} ms", started.elapsed().as_millis());
                Ok(local)
            });
            let mut local = match loaded {
                Ok(local) => local,
                Err(error) => return stop_worker(error),
            };
            set_status(Status::Ready);
            let mut last_used = Instant::now();
            loop {
                // While loaded and allowed to unload, wait only until it's been idle long enough.
                let message = match unload_after().filter(|_| local.is_loaded()) {
                    Some(after) => match queue.recv_timeout(after.saturating_sub(last_used.elapsed())) {
                        Ok(message) => message,
                        Err(RecvTimeoutError::Timeout) => {
                            local.unload();
                            eprintln!("local: freed the model after {} s unused", last_used.elapsed().as_secs());
                            set_status(Status::Unloaded);
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => return,
                    },
                    None => match queue.recv() {
                        Ok(message) => message,
                        Err(_) => return,
                    },
                };
                let task = match message {
                    Message::Run(task) => task,
                    Message::Unload => {
                        if local.is_loaded() {
                            local.unload();
                            eprintln!("local: freed the model on request");
                            set_status(Status::Unloaded);
                        }
                        continue;
                    }
                    Message::Recheck => continue,
                };
                // A request whose caller already gave up is skipped.
                if task.stop.load(Ordering::Acquire) {
                    continue;
                }
                if !local.is_loaded() {
                    set_status(Status::Loading);
                    let started = Instant::now();
                    if let Err(error) = local.reload() {
                        let _ = task.events.send(Event::Done(Err(error.clone())));
                        return stop_worker(error);
                    }
                    eprintln!("local: reloaded in {} ms", started.elapsed().as_millis());
                    crate::stats::record_load(started.elapsed().as_millis());
                    set_status(Status::Ready);
                }
                let result = local.generate(&task.prompt, task.max_tokens, task.whole, &mut |so_far| {
                    !task.stop.load(Ordering::Acquire) && task.events.send(Event::Text(so_far.to_owned())).is_ok()
                });
                if let Ok(reply) = &result {
                    let timing = reply.timing;
                    crate::stats::record_run(timing.prompt, timing.tokens, timing.first_ms, timing.gen_ms);
                }
                let _ = task.events.send(Event::Done(result));
                last_used = Instant::now();
                notify();
            }
        })
        .expect("spawn the model thread");
}

/// Ends the model thread after a failure, so "Try again" can start a new one.
fn stop_worker(error: String) {
    *WORKER.lock().unwrap_or_else(|p| p.into_inner()) = None;
    STARTED.store(false, Ordering::Release);
    set_status(Status::Failed(error));
}

enum Message {
    Run(Task),
    /// The idle time changed; look at it again.
    Recheck,
    /// Free the model now (the tray's menu). A request already running finishes first.
    Unload,
}

struct Task {
    prompt: String,
    max_tokens: usize,
    whole: bool,
    events: Sender<Event>,
    stop: Arc<AtomicBool>,
}

enum Event {
    Text(String),
    Done(Result<Reply, String>),
}

/// A finished reply. `complete` is false when it stopped at the length limit,
/// was stopped by the caller, or the input had to be cut to fit.
pub struct Reply {
    pub text: String,
    pub complete: bool,
    pub timing: Timing,
}

/// How a reply went, for the Model page's history.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timing {
    /// Tokens read and tokens written.
    pub prompt: usize,
    pub tokens: usize,
    /// Reading the prompt, until the first word could be written.
    pub first_ms: u128,
    pub gen_ms: u128,
}

/// Runs one request on the model thread and waits for it. `on_piece` gets the
/// reply so far, on this thread, and returns false to stop. Waits for loading,
/// not for a download.
/// With `whole`, input too long to fit fails before any decoding instead of being cut.
pub fn run(system: &str, user: &str, max_tokens: usize, whole: bool, mut on_piece: impl FnMut(&str) -> bool) -> Result<Reply, String> {
    if let Some(blocker) = status().blocker() {
        return Err(blocker);
    }
    let (events, replies) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let task = Task { prompt: prompt(system, user), max_tokens, whole, events, stop: stop.clone() };
    let sent = WORKER.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|worker| worker.send(Message::Run(task)).is_ok());
    if sent != Some(true) {
        return Err(status().blocker().unwrap_or_else(|| STOPPED.into()));
    }
    for event in replies {
        match event {
            Event::Text(so_far) => {
                if !on_piece(&so_far) {
                    stop.store(true, Ordering::Release);
                }
            }
            Event::Done(result) => return result,
        }
    }
    Err(STOPPED.into())
}

const STOPPED: &str = "The on-device model stopped. Restart Rewording.";

/// Gemma 4's turn format, written out because llama.cpp's built-in template
/// list predates it. Thinking stays off: there is no `<|think|>` token.
fn prompt(system: &str, user: &str) -> String {
    format!("<|turn>system\n{system}<turn|>\n<|turn>user\n{user}<turn|>\n<|turn>model\n")
}

// ---------------------------------------------------------------------------
// Download

fn fetch_model() -> Result<PathBuf, String> {
    let path = model_path().ok_or("LOCALAPPDATA isn't set, so there's nowhere to keep the model.")?;
    if !is_downloaded() {
        fetch(&MODEL, &path, &set_status)?;
    }
    Ok(path)
}

/// Downloads `file` to `path` and checks it, telling `progress` how far it is.
pub fn fetch(file: &ModelFile, path: &Path, progress: &dyn Fn(Status)) -> Result<(), String> {
    let dir = path.parent().expect("model path has a folder");
    std::fs::create_dir_all(dir).map_err(|error| format!("Couldn't create {}: {error}", dir.display()))?;
    let part = path.with_added_extension("part");
    // Each connection gets a fixed budget (ureq has no idle timeout), so a long
    // download is several resumed connections. Give up only after three
    // attempts in a row that got nowhere.
    let size = |part: &Path| std::fs::metadata(part).map(|meta| meta.len()).unwrap_or(0);
    let mut stuck = 0;
    loop {
        let before = size(&part);
        match download(file, &part, progress) {
            Ok(()) => break,
            Err(error) => {
                eprintln!("local: download connection ended: {error}");
                stuck = if size(&part) > before { 0 } else { stuck + 1 };
                if stuck == 3 {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_secs(if stuck == 0 { 0 } else { 2 }));
            }
        }
    }
    progress(Status::Verifying);
    if let Err(error) = verify(&part, file.sha256) {
        let _ = std::fs::remove_file(&part);
        return Err(error);
    }
    std::fs::rename(&part, path).map_err(|error| format!("Couldn't finish the download: {error}"))
}

/// Downloads into `part`, picking up where an earlier attempt stopped.
fn download(wanted: &ModelFile, part: &Path, progress: &dyn Fn(Status)) -> Result<(), String> {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    let mut have = std::fs::metadata(part).map(|meta| meta.len()).unwrap_or(0);
    if have > wanted.size {
        have = 0;
    }
    if have == wanted.size {
        return Ok(());
    }
    check_space(part, wanted.size - have)?;
    // Its own agent: the shared one has a 90 s overall timeout. The body budget
    // is per connection: it ends a stalled one, and caps a slow CDN connection
    // (seen at under 2 MB/s while a fresh one ran at 50) at a minute. The caller resumes.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build())
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .user_agent("Rewording")
        .build()
        .into();
    let mut request = agent.get(wanted.url);
    if have > 0 {
        request = request.header("Range", format!("bytes={have}-"));
    }
    eprintln!("local: downloading from byte {have}");
    let started = Instant::now();
    let response = request.call().map_err(|error| format!("Couldn't download the model: {error}"))?;
    eprintln!(
        "local: HTTP {} after {} ms, length {:?}",
        response.status(),
        started.elapsed().as_millis(),
        response.headers().get("content-length")
    );
    let append = match response.status().as_u16() {
        206 => true,
        200 => {
            have = 0;
            false
        }
        code => return Err(format!("Couldn't download the model (HTTP {code}).")),
    };
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(part)
        .map_err(|error| format!("Couldn't save the model: {error}"))?;
    let mut out = std::io::BufWriter::with_capacity(1 << 20, file);
    let mut body = response.into_body().into_with_config().limit(u64::MAX).reader();
    let mut buffer = vec![0u8; 1 << 20];
    let mut last = Instant::now();
    let mut logged = have;
    progress(Status::Downloading { done: have, total: wanted.size });
    // Some CDN connections crawl at a few hundred KB/s while a new one runs at
    // full speed, so a connection that stays slow is dropped and resumed.
    let (mut window_start, mut window_bytes) = (Instant::now(), 0u64);
    loop {
        let read = body.read(&mut buffer).map_err(|error| format!("The download stopped: {error}"))?;
        window_bytes += read as u64;
        if window_start.elapsed() >= SLOW_WINDOW {
            if window_bytes < SLOW_BYTES {
                out.flush().map_err(|error| format!("Couldn't save the model: {error}"))?;
                return Err(format!("slow connection ({} KB in {} s)", window_bytes >> 10, SLOW_WINDOW.as_secs()));
            }
            (window_start, window_bytes) = (Instant::now(), 0);
        }
        if read == 0 {
            break;
        }
        out.write_all(&buffer[..read]).map_err(|error| format!("Couldn't save the model: {error}"))?;
        have += read as u64;
        if last.elapsed() >= Duration::from_millis(250) {
            if have >> 28 != logged >> 28 {
                logged = have;
                eprintln!("local: {} MB after {} s", have >> 20, started.elapsed().as_secs());
            }
            last = Instant::now();
            progress(Status::Downloading { done: have, total: wanted.size });
        }
    }
    out.flush().map_err(|error| format!("Couldn't save the model: {error}"))?;
    if have != wanted.size {
        return Err(format!("The download stopped early ({} of {} MB).", have >> 20, wanted.size >> 20));
    }
    Ok(())
}

const SLOW_WINDOW: Duration = Duration::from_secs(15);
const SLOW_BYTES: u64 = 15 << 20;

fn verify(part: &Path, sha256: &str) -> Result<(), String> {
    let mut file = std::fs::File::open(part).map_err(|error| format!("Couldn't check the model: {error}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 4 << 20];
    loop {
        let read = file.read(&mut buffer).map_err(|error| format!("Couldn't check the model: {error}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    if digest == sha256 { Ok(()) } else { Err("The downloaded model was damaged. Try the download again.".into()) }
}

#[cfg(windows)]
fn check_space(part: &Path, needed: u64) -> Result<(), String> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::HSTRING;
    let dir = part.parent().unwrap_or(part);
    let mut free = 0u64;
    if unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir.as_os_str()), Some(&mut free), None, None) }.is_ok()
        && free < needed + (512 << 20)
    {
        return Err(format!(
            "Not enough free space for the model: it needs {:.1} GB and {} has {:.1} GB.",
            needed as f64 / 1e9,
            dir.display(),
            free as f64 / 1e9
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn check_space(_: &Path, _: u64) -> Result<(), String> {
    Ok(())
}

// ---------------------------------------------------------------------------
// Inference

/// The backend lives as long as the thread; the model (the 3.1 GB of weights
/// in graphics memory) can be freed while idle and loaded again.
pub struct Local {
    backend: LlamaBackend,
    model: Option<LlamaModel>,
    path: PathBuf,
}

impl Local {
    pub fn load(path: &Path, quiet: bool) -> Result<Self, String> {
        let mut backend = LlamaBackend::init().map_err(|error| format!("Couldn't start the on-device model: {error}"))?;
        if quiet {
            // The release build has no console, and llama.cpp is chatty.
            backend.void_logs();
        }
        let mut local = Self { backend, model: None, path: path.to_owned() };
        local.reload()?;
        Ok(local)
    }

    fn reload(&mut self) -> Result<(), String> {
        if self.model.is_none() {
            let params = LlamaModelParams::default().with_n_gpu_layers(999);
            let model =
                LlamaModel::load_from_file(&self.backend, &self.path, &params).map_err(|error| format!("Couldn't load the model: {error}"))?;
            self.model = Some(model);
        }
        Ok(())
    }

    fn unload(&mut self) {
        self.model = None;
    }

    fn is_loaded(&self) -> bool {
        self.model.is_some()
    }

    /// Vulkan compiles its shaders the first time each shape runs (up to 20 s
    /// on a fresh driver cache). Running both prompt shapes once at load moves
    /// that off the first shortcut press.
    fn warm_up(&self) {
        let filler = "The quick brown fox jumps over the lazy dog. ".repeat(40);
        let (system, user) = crate::ai::explain_messages(&filler);
        let _ = self.generate(&prompt(&system, &user), 2, false, &mut |_| true);
        let _ = self.generate(&prompt("Reply with one word.", "Hi"), 2, false, &mut |_| true);
    }

    /// Generates a reply to a formatted prompt. `on_piece` gets the reply so far
    /// and returns false to stop.
    pub fn generate(&self, prompt: &str, max_tokens: usize, whole: bool, on_piece: &mut dyn FnMut(&str) -> bool) -> Result<Reply, String> {
        let model = self.model.as_ref().ok_or("The on-device model isn't loaded.")?;
        let vocab = model.vocab();
        let mut tokens = vocab.tokenize(prompt.as_bytes(), true, true);
        let cut = tokens.len() > MAX_INPUT_TOKENS;
        if cut && whole {
            return Err("That's too long for the on-device model in one go. Select a shorter passage.".into());
        }
        if cut {
            // Keep the end: it closes the turn and opens the model's reply.
            let tail = tokens.split_off(tokens.len() - 64);
            tokens.truncate(MAX_INPUT_TOKENS - 64);
            tokens.extend(tail);
        }
        let n_ctx = (tokens.len() + max_tokens + 16).next_power_of_two().max(1024) as u32;
        let params = LlamaContextParams::default().with_n_ctx(NonZeroU32::new(n_ctx)).with_n_batch(n_ctx);
        let started = Instant::now();
        let mut ctx = model.new_context(&self.backend, params).map_err(|error| format!("The on-device model ran out of memory: {error}"))?;

        let mut batch = LlamaBatch::new(n_ctx as usize, 1);
        let last = tokens.len() as i32 - 1;
        for (i, token) in (0_i32..).zip(tokens.iter()) {
            batch.add(*token, i, &[0], i == last).map_err(|error| error.to_string())?;
        }
        ctx.decode(&mut batch).map_err(|error| format!("The on-device model failed: {error}"))?;
        let prefill_ms = started.elapsed().as_millis();

        // Low temperature: rewrites should be faithful, not creative.
        let mut sampler = LlamaSampler::chain_simple([LlamaSampler::top_k(40), LlamaSampler::temp(0.2), LlamaSampler::dist(1234)]);
        let mut output = String::new();
        let mut pending = Vec::new();
        let mut pos = tokens.len() as i32;
        let mut generated = 0;
        let mut ended = false;
        while generated < max_tokens {
            let token = sampler.sample(&ctx, batch.n_tokens() - 1);
            sampler.accept(token);
            if vocab.is_eog(token) {
                ended = true;
                break;
            }
            pending.extend(vocab.token_to_piece(token, false, None));
            // Hand over whole UTF-8 characters only.
            let valid = match std::str::from_utf8(&pending) {
                Ok(_) => pending.len(),
                Err(error) => error.valid_up_to(),
            };
            if valid > 0 {
                output.push_str(std::str::from_utf8(&pending[..valid]).unwrap_or_default());
                pending.drain(..valid);
                if !on_piece(&output) {
                    break;
                }
            }
            batch.clear();
            batch.add(token, pos, &[0], true).map_err(|error| error.to_string())?;
            pos += 1;
            generated += 1;
            ctx.decode(&mut batch).map_err(|error| format!("The on-device model failed: {error}"))?;
        }
        let gen_ms = (started.elapsed().as_millis() - prefill_ms).max(1);
        eprintln!(
            "local: prompt {} tok in {prefill_ms} ms, {generated} tok in {gen_ms} ms ({:.0} tok/s)",
            tokens.len(),
            generated as f64 * 1000.0 / gen_ms as f64
        );
        let timing = Timing { prompt: tokens.len(), tokens: generated, first_ms: prefill_ms, gen_ms };
        Ok(Reply { text: output, complete: ended && !cut, timing })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_explain_what_blocks_a_request() {
        assert_eq!(Status::Ready.blocker(), None);
        assert_eq!(Status::Loading.blocker(), None);
        assert_eq!(Status::Unloaded.blocker(), None);
        assert!(Status::Downloading { done: 1, total: 4 }.blocker().unwrap().contains("25%"));
        assert_eq!(percent(5, 0), 0);
    }

    /// Needs the downloaded model and a GPU: `cargo test --release -- --ignored frees`.
    #[test]
    #[ignore]
    fn frees_the_model_when_idle_and_loads_it_again() {
        let wait_for = |wanted: fn(&Status) -> bool| {
            let started = Instant::now();
            while !wanted(&status()) {
                assert!(started.elapsed() < Duration::from_secs(120), "stuck at {:?}", status());
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        set_unload_after(Some(Duration::from_secs(2)));
        start(false);
        wait_for(|s| *s == Status::Ready);
        let reply = run("Reply with one word.", "Hi", 4, false, |_| true).unwrap();
        assert!(!reply.text.is_empty());
        wait_for(|s| *s == Status::Unloaded);
        let started = Instant::now();
        let reply = run("Reply with one word.", "Hi", 4, false, |_| true).unwrap();
        eprintln!("reload and reply took {} ms", started.elapsed().as_millis());
        assert!(!reply.text.is_empty());
        assert_eq!(status(), Status::Ready);
    }

    #[test]
    fn prompt_opens_the_model_turn() {
        assert!(prompt("s", "u").ends_with("<|turn>model\n"));
    }
}
