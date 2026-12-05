//! In-app updates, the way Hex does them: one thread checks the latest GitHub
//! release 10 seconds after launch, then hourly or on "Check for updates".
//! A newer release downloads in the background, its size and SHA-256 (from
//! GitHub's asset digest) are checked, and its `rewording.exe` waits in
//! `%LOCALAPPDATA%\Rewording\updates` until the user restarts. Checks go on
//! while one waits, so a newer release replaces it. Restart to update starts
//! the new one; quitting with an update waiting installs it too, for the next
//! launch.
//!
//! Rewording is one exe (installed by installer/rewording.iss, or unzipped
//! anywhere). To install, the downloaded exe runs with `--install-update`: it
//! waits for the running copy to exit, copies itself over it, and keeps the
//! Apps & Features version current. Development builds and builds run from
//! `target\` never check; a copy in a folder it can't write to only links to
//! the download.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const RELEASES_PAGE: &str = "https://github.com/Wilsman/rewording/releases/latest";
const LATEST: &str = "https://api.github.com/repos/Wilsman/rewording/releases/latest";
const ASSET: &str = "rewording-windows-x64.zip";
const EXE: &str = "rewording.exe";
const STARTUP_DELAY: Duration = Duration::from_secs(10);
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// This copy never updates itself, and why.
    Off(&'static str),
    /// No check has finished yet.
    Waiting,
    Checking,
    Current,
    /// A newer release this copy can't install itself (its folder isn't writable).
    Available { version: String },
    Downloading { version: String, done: u64, total: u64 },
    /// Downloaded and checked; Restart to update installs it.
    Ready { version: String },
    /// Installed; the next launch runs it.
    Installed { version: String },
    Failed(String),
}

#[derive(Clone)]
struct Staged {
    version: String,
    exe: PathBuf,
}

struct Core {
    status: Status,
    staged: Option<Staged>,
    check_requested: bool,
}

static CORE: Mutex<Core> = Mutex::new(Core { status: Status::Waiting, staged: None, check_requested: false });
static WAKE: Condvar = Condvar::new();
static NOTIFY: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

fn core() -> std::sync::MutexGuard<'static, Core> {
    CORE.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn status() -> Status {
    core().status.clone()
}

/// Sets a status for `--preview` scenes.
pub fn preview(status: Status) {
    core().status = status;
}

fn set_status(status: Status) {
    core().status = status;
    if let Some(notify) = NOTIFY.get() {
        notify();
    }
}

/// `REWORDING_UPDATE_URL` points the check at another copy of the release
/// JSON, to test an update end to end.
fn latest_url() -> String {
    std::env::var("REWORDING_UPDATE_URL").ok().filter(|url| !url.is_empty()).unwrap_or_else(|| LATEST.into())
}

/// Why this copy can't update itself, if it can't.
fn off_reason(exe: &Path) -> Option<&'static str> {
    if cfg!(debug_assertions) {
        return Some("Development builds don't update themselves.");
    }
    let built_here = exe.components().any(|part| part.as_os_str().eq_ignore_ascii_case("target"));
    if built_here && std::env::var_os("REWORDING_UPDATE_URL").is_none() {
        return Some("Built from source: pull and rebuild to update.");
    }
    None
}

/// Whether Rewording can replace its own exe in this folder.
fn folder_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".rewording-write-test-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

fn updates_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Rewording").join("updates"))
}

/// Starts the update thread. `notify` runs whenever the status changes.
pub fn start(notify: impl Fn() + Send + Sync + 'static) {
    let _ = NOTIFY.set(Box::new(notify));
    let Ok(exe) = std::env::current_exe() else { return set_status(Status::Off("Couldn't find Rewording's own file.")) };
    clean_up(&exe);
    if let Some(reason) = off_reason(&exe) {
        return set_status(Status::Off(reason));
    }
    let writable = exe.parent().is_some_and(folder_writable);
    std::thread::Builder::new()
        .name("updater".into())
        .spawn(move || {
            wait(STARTUP_DELAY);
            loop {
                check(writable);
                wait(CHECK_INTERVAL);
            }
        })
        .expect("spawn the update thread");
}

/// Sleeps for `period`, or until "Check for updates" asks.
fn wait(period: Duration) {
    let mut core = core();
    let deadline = std::time::Instant::now() + period;
    while !core.check_requested {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        core = WAKE.wait_timeout(core, left).unwrap_or_else(|p| p.into_inner()).0;
    }
    core.check_requested = false;
}

/// "Check for updates": checks now, unless a check or download is running.
pub fn check_now() {
    let mut core = core();
    if matches!(core.status, Status::Off(_) | Status::Checking | Status::Downloading { .. } | Status::Installed { .. }) {
        return;
    }
    core.check_requested = true;
    WAKE.notify_all();
}

/// Removes what an earlier update left: the update that installed this copy
/// (still exiting, perhaps), downloads from a session that ended without
/// installing them, and the `.old` exe older versions left beside it.
fn clean_up(exe: &Path) {
    let leftovers: Vec<PathBuf> = [Some(exe.with_extension("exe.old")), Some(exe.with_extension("exe.new")), updates_dir()].into_iter().flatten().collect();
    std::thread::spawn(move || {
        for _ in 0..20 {
            for path in &leftovers {
                let _ = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
            }
            if leftovers.iter().all(|path| !path.exists()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

// ---------------------------------------------------------------------------
// Checking and downloading

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

fn agent(timeout: Duration) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    ureq::Agent::config_builder()
        .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build())
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .user_agent(concat!("Rewording/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn check(writable: bool) {
    let staged = core().staged.clone();
    // A waiting update stays offered while a background check runs.
    if staged.is_none() {
        set_status(Status::Checking);
    }
    match check_once(writable, staged.as_ref()) {
        Ok(status) => set_status(status),
        Err(error) => {
            eprintln!("updater: {error}");
            match staged {
                Some(staged) => set_status(Status::Ready { version: staged.version }),
                None => set_status(Status::Failed(error)),
            }
        }
    }
}

fn check_once(writable: bool, staged: Option<&Staged>) -> Result<Status, String> {
    let mut response = agent(Duration::from_secs(30))
        .get(&latest_url())
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|error| format!("Couldn't check for updates: {error}"))?;
    match response.status().as_u16() {
        200 => {}
        404 => return Ok(Status::Current),
        403 | 429 => return Err("GitHub is limiting update checks for now. Rewording tries again within the hour.".into()),
        code => return Err(format!("Couldn't check for updates (HTTP {code}).")),
    }
    let release: Release = response.body_mut().read_json().map_err(|error| format!("Couldn't read the update details: {error}"))?;
    let version = release.tag_name.trim_start_matches('v').to_owned();
    if release.draft || release.prerelease || !newer(&version, VERSION) {
        core().staged = None;
        return Ok(Status::Current);
    }
    if staged.is_some_and(|staged| staged.version == version) {
        return Ok(Status::Ready { version });
    }
    if !writable {
        return Ok(Status::Available { version });
    }
    let asset = release.assets.iter().find(|asset| asset.name == ASSET).ok_or_else(|| format!("Version {version} has no Windows download yet."))?;
    let sha256 = asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .ok_or_else(|| format!("Version {version} has no checksum, so it can't be checked."))?
        .to_ascii_lowercase();
    let exe = download(&version, asset, &sha256)?;
    let mut core = core();
    if let Some(old) = core.staged.replace(Staged { version: version.clone(), exe }) {
        let _ = old.exe.parent().map(std::fs::remove_dir_all);
    }
    Ok(Status::Ready { version })
}

/// Whether `candidate` (`1.2.3`, maybe with a `-suffix`) is later than `current`.
fn newer(candidate: &str, current: &str) -> bool {
    fn parse(version: &str) -> Option<(u64, u64, u64, bool)> {
        let (core, pre) = match version.split_once('-') {
            Some((core, _)) => (core, true),
            None => (version, false),
        };
        let mut parts = core.split('.').map(|part| part.parse::<u64>().ok());
        let parsed = (parts.next()??, parts.next().unwrap_or(Some(0))?, parts.next().unwrap_or(Some(0))?);
        // A pre-release comes before its release.
        Some((parsed.0, parsed.1, parsed.2, !pre))
    }
    match (parse(candidate), parse(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

/// Downloads the zip, checks it, and unpacks `rewording.exe` beside it.
fn download(version: &str, asset: &Asset, sha256: &str) -> Result<PathBuf, String> {
    let dir = updates_dir().ok_or("LOCALAPPDATA isn't set, so there's nowhere to put the update.")?.join(version);
    std::fs::create_dir_all(&dir).map_err(|error| format!("Couldn't create {}: {error}", dir.display()))?;
    let zip_path = dir.join(ASSET);
    let progress = |done| set_status(Status::Downloading { version: version.into(), done, total: asset.size });
    progress(0);
    let response = agent(Duration::from_secs(30 * 60))
        .get(&asset.browser_download_url)
        .call()
        .map_err(|error| format!("Couldn't download version {version}: {error}"))?;
    if response.status().as_u16() != 200 {
        return Err(format!("Couldn't download version {version} (HTTP {}).", response.status().as_u16()));
    }
    let mut body = response.into_body().into_with_config().limit(asset.size + 1).reader();
    let mut file = std::io::BufWriter::new(std::fs::File::create(&zip_path).map_err(|error| format!("Couldn't save the update: {error}"))?);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    let (mut done, mut last) = (0u64, std::time::Instant::now());
    loop {
        let read = body.read(&mut buffer).map_err(|error| format!("The update download stopped: {error}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read]).map_err(|error| format!("Couldn't save the update: {error}"))?;
        done += read as u64;
        if last.elapsed() >= Duration::from_millis(250) {
            last = std::time::Instant::now();
            progress(done);
        }
    }
    file.flush().map_err(|error| format!("Couldn't save the update: {error}"))?;
    drop(file);
    let digest: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    if done != asset.size || digest != sha256 {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("The download of version {version} was damaged. Rewording tries again within the hour."));
    }
    let exe = unpack(&zip_path, &dir)?;
    let _ = std::fs::remove_file(&zip_path);
    eprintln!("updater: version {version} is ready at {}", exe.display());
    Ok(exe)
}

fn unpack(zip_path: &Path, dir: &Path) -> Result<PathBuf, String> {
    let file = std::fs::File::open(zip_path).map_err(|error| format!("Couldn't open the update: {error}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| format!("The update isn't a valid zip: {error}"))?;
    let mut entry = archive.by_name(EXE).map_err(|_| "The update has no rewording.exe.".to_owned())?;
    let exe = dir.join(EXE);
    let part = dir.join("rewording.exe.part");
    let mut out = std::fs::File::create(&part).map_err(|error| format!("Couldn't unpack the update: {error}"))?;
    std::io::copy(&mut entry, &mut out).map_err(|error| format!("Couldn't unpack the update: {error}"))?;
    out.sync_all().map_err(|error| format!("Couldn't unpack the update: {error}"))?;
    drop(out);
    std::fs::rename(&part, &exe).map_err(|error| format!("Couldn't unpack the update: {error}"))?;
    Ok(exe)
}

// ---------------------------------------------------------------------------
// Installing

/// The argument that makes a downloaded update install itself:
/// `rewording.exe --install-update <installed exe> <pid> [--relaunch]`.
pub const INSTALL_UPDATE: &str = "--install-update";

/// Hands the waiting update over to its own exe, which installs itself once
/// this process has exited (`finish_install`). The running exe is never
/// touched: on a first run the graphics driver keeps it open for up to
/// 20 s while it compiles shaders, so it can't be renamed or replaced then.
fn hand_over(relaunch: bool) -> Result<(), String> {
    let staged = core().staged.take().ok_or("No update is ready.")?;
    let put_back = |error: String| {
        core().staged = Some(staged.clone());
        error
    };
    let target = std::env::current_exe().map_err(|error| put_back(format!("Couldn't find Rewording's own file: {error}")))?;
    let mut command = std::process::Command::new(&staged.exe);
    command.arg(INSTALL_UPDATE).arg(&target).arg(std::process::id().to_string());
    if relaunch {
        command.arg("--relaunch");
    }
    detach(&mut command);
    command.spawn().map_err(|error| put_back(format!("Couldn't start the update: {error}")))?;
    set_status(Status::Installed { version: staged.version.clone() });
    eprintln!("updater: handed version {} over to install itself", staged.version);
    Ok(())
}

fn detach(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

/// Restart to update: the update installs itself once this process exits,
/// then starts. The caller quits next.
pub fn restart() -> Result<(), String> {
    hand_over(true)
}

/// Quitting with an update waiting installs it, so the next launch runs it.
pub fn install_on_quit() {
    if core().staged.is_some() {
        if let Err(error) = hand_over(false) {
            eprintln!("updater: couldn't install on quit: {error}");
        }
    }
}

/// `--install-update`, run from the downloaded exe: waits for the Rewording
/// it replaces to exit, copies this exe over it, and starts it again when
/// asked. If the copy fails, the old version starts as before.
pub fn finish_install(args: &[String]) {
    let (Some(target), Some(pid)) = (args.get(2).map(PathBuf::from), args.get(3).and_then(|pid| pid.parse::<u32>().ok())) else { return };
    let relaunch = args.iter().any(|arg| arg == "--relaunch");
    wait_for(pid, Duration::from_secs(60));
    match std::env::current_exe().map_err(|error| error.to_string()).and_then(|me| replace(&me, &target)) {
        Ok(()) => follow_in_apps_and_features(&target, VERSION),
        Err(error) => eprintln!("updater: couldn't install version {VERSION}: {error}"),
    }
    if relaunch {
        let mut command = std::process::Command::new(&target);
        detach(&mut command);
        let _ = command.spawn();
    }
}

/// Copies `source` beside `target`, then swaps it in, retrying for up to 30 s
/// while something (an antivirus scan, the exiting process) still holds it.
fn replace(source: &Path, target: &Path) -> Result<(), String> {
    let new = target.with_extension("exe.new");
    let started = std::time::Instant::now();
    loop {
        let result = std::fs::copy(source, &new).and_then(|_| std::fs::rename(&new, target));
        match result {
            Ok(()) => return Ok(()),
            Err(error) if started.elapsed() < Duration::from_secs(30) => {
                eprintln!("updater: waiting to replace {}: {error}", target.display());
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(error) => {
                let _ = std::fs::remove_file(&new);
                return Err(error.to_string());
            }
        }
    }
}

/// The installer's Apps & Features entry (installer/rewording.iss, its AppId).
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{B6FA34A7-4D0D-4558-B64C-40AD36FF3CCA}_is1";

/// Shows the new version in Apps & Features, as Hex does, when `exe` is the
/// installed copy. A portable copy has no entry, or another folder's.
fn follow_in_apps_and_features(exe: &Path, version: &str) {
    use winreg::{RegKey, enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE}};
    let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(UNINSTALL_KEY, KEY_READ | KEY_SET_VALUE) else { return };
    let Ok(location) = key.get_value::<String, _>("InstallLocation") else { return };
    let installed = Path::new(location.trim_end_matches('\\'));
    if exe.parent().is_some_and(|dir| dir.as_os_str().eq_ignore_ascii_case(installed.as_os_str())) {
        let _ = key.set_value("DisplayVersion", &version.to_owned());
    }
}

/// Waits, at most `limit`, for process `pid` to exit.
fn wait_for(pid: u32, limit: Duration) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    unsafe {
        if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(process, limit.as_millis() as u32);
            let _ = CloseHandle(process);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("0.3.0", "0.2.0"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0.0", "0.99.0"));
        assert!(!newer("0.2.0", "0.2.0"));
        assert!(!newer("0.1.9", "0.2.0"));
        assert!(newer("0.3.0", "0.3.0-beta.1"));
        assert!(!newer("0.3.0-beta.1", "0.3.0"));
        assert!(!newer("nightly", "0.2.0"));
    }

    #[test]
    fn github_release_json_parses() {
        let json = r#"{"tag_name":"v0.3.0","draft":false,"prerelease":false,"assets":[{"name":"rewording-windows-x64.zip","size":5,"digest":"sha256:ab","browser_download_url":"https://example.com/a.zip","extra":1}],"body":"x"}"#;
        let release: Release = serde_json::from_str(json).unwrap();
        assert_eq!(release.tag_name, "v0.3.0");
        assert_eq!(release.assets[0].digest.as_deref(), Some("sha256:ab"));
    }
}
