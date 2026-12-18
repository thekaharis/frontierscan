//! In-app updates from GitHub releases.
//!
//! The newest release is looked up through the GitHub API. On Apple Silicon
//! Macs the release's prebuilt app (`*-macos-arm64.zip`) replaces the running
//! copy. Without one (Intel Macs, other Unix systems, older releases) the
//! release's source is downloaded and built locally, with the same
//! `scripts/bundle-macos.sh` that makes the app bundle. Windows uses the
//! release's installer (or portable zip), since building there needs the MSVC
//! toolchain and the Windows SDK.
//!
//! The repository is public, so no login is needed. A GitHub token is still
//! sent when one is available (`FRONTIERSCAN_GITHUB_TOKEN`, `GH_TOKEN`,
//! `GITHUB_TOKEN`, or the GitHub CLI's login): it raises the API rate limit
//! and keeps updates working for a private fork. Network access goes through
//! the system `curl`, so the app needs no TLS stack of its own.
//!
//! Environment overrides: `FRONTIERSCAN_UPDATE_REPO=owner/name` points at
//! another repository; `FRONTIERSCAN_NO_UPDATE_CHECK=1` turns off the
//! automatic check (the menu item still works).

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::ffi::OsStr;
use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const DEFAULT_REPO: &str = "thekaharis/frontierscan";
const CANCELLED: &str = "Update cancelled";

pub fn repo() -> String {
    std::env::var("FRONTIERSCAN_UPDATE_REPO").ok().filter(|s| s.split('/').count() == 2).unwrap_or_else(|| DEFAULT_REPO.into())
}

pub fn auto_check_enabled() -> bool {
    std::env::var_os("FRONTIERSCAN_NO_UPDATE_CHECK").is_none()
}

// ───────────────────────────── versions ─────────────────────────────

/// `major.minor.patch`; a leading `v` and any `-pre`/`+build` suffix are ignored.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().trim_start_matches(['v', 'V']);
        let core = s.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let mut next = |required: bool| match parts.next() {
            Some(p) => p.parse::<u64>().ok(),
            None if required => None,
            None => Some(0),
        };
        let v = Version(next(true)?, next(false)?, next(false)?);
        parts.next().is_none().then_some(v)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// The running build's version. Builds made by the updater also record the
/// release tag they came from, so a release whose Cargo.toml version wasn't
/// bumped isn't offered again and again.
pub fn current_version() -> Version {
    let pkg = Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version(0, 0, 0));
    option_env!("FRONTIERSCAN_BUILD_TAG").and_then(Version::parse).map_or(pkg, |tag| tag.max(pkg))
}

// ───────────────────────────── releases ─────────────────────────────

#[derive(Clone, Debug, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    pub html_url: String,
    #[serde(default)]
    pub tarball_url: Option<String>,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    /// API URL; with `Accept: application/octet-stream` it serves the file
    /// (works for private repositories, unlike `browser_download_url`).
    pub url: String,
}

impl Release {
    pub fn version(&self) -> Option<Version> {
        Version::parse(&self.tag_name)
    }
    pub fn is_newer(&self) -> bool {
        self.version().is_some_and(|v| v > current_version())
    }
}

/// The repository's latest published release (drafts and pre-releases are
/// skipped by GitHub). `Ok(None)` when there is none yet.
pub fn latest_release() -> Result<Option<Release>> {
    let repo = repo();
    let token = token();
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let (status, body) = curl_get(&url, token.as_deref())?;
    match status {
        200 => Ok(Some(serde_json::from_slice(&body).context("unexpected reply from GitHub")?)),
        // No release yet. (A private repository without access looks the same.)
        404 => Ok(None),
        401 => bail!("GitHub rejected the token for {repo}. Check GITHUB_TOKEN or sign in again (gh auth login)"),
        403 | 429 => bail!("GitHub refused the request (rate limit?), try again later"),
        s => bail!("GitHub answered HTTP {s}"),
    }
}

// ───────────────────────────── cancellation ─────────────────────────────

/// Cancels a running [`prepare`], killing whatever it is running at the time.
#[derive(Clone, Default)]
pub struct Cancel {
    flag: Arc<AtomicBool>,
    running: Arc<Mutex<Option<u32>>>,
}

impl Cancel {
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        if let Some(pid) = self.running.lock().ok().and_then(|mut r| r.take()) {
            kill_tree(pid);
        }
    }
    fn check(&self) -> Result<()> {
        if self.flag.load(Ordering::SeqCst) {
            bail!(CANCELLED);
        }
        Ok(())
    }
}

pub fn is_cancelled(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.to_string() == CANCELLED)
}

fn kill_tree(pid: u32) {
    // Children are started as process-group leaders, so this also stops the
    // compilers a build script started.
    #[cfg(unix)]
    let _ = Command::new("/bin/kill").args(["-TERM", &format!("-{pid}")]).status();
    #[cfg(windows)]
    let _ = command("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).status();
}

// ───────────────────────────── download, build, install ─────────────────────────────

/// What [`prepare`] left ready; [`relaunch`] finishes it.
#[derive(Debug, Clone)]
pub enum Prepared {
    /// The new build already replaced the old one; restarting runs it.
    Installed { app: PathBuf },
    /// Windows: the installer runs once the app has quit, then the app restarts.
    Installer { setup: PathBuf, app: PathBuf },
}

impl Prepared {
    pub fn app(&self) -> &Path {
        match self {
            Prepared::Installed { app } | Prepared::Installer { app, .. } => app,
        }
    }
}

/// Where downloads, the source and its (reused) build folders live.
pub fn work_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("FrontierScan").join("updates")
}

pub fn log_path() -> PathBuf {
    work_dir().join("update.log")
}

struct Job<'a> {
    cancel: &'a Cancel,
    log: std::fs::File,
    progress: &'a mut dyn FnMut(String),
}

impl Job<'_> {
    fn step(&mut self, s: impl Into<String>) {
        let s = s.into();
        let _ = writeln!(self.log, "== {s}");
        (self.progress)(s);
    }

    /// Run a command to completion, logging its output and handing each line
    /// to `on_line`. Cancellable.
    fn run(&mut self, mut cmd: Command, what: &str, mut on_line: impl FnMut(&mut Self, &str)) -> Result<()> {
        self.cancel.check()?;
        let _ = writeln!(self.log, "$ {cmd:?}");
        let (reader, writer) = std::io::pipe()?;
        cmd.stdin(Stdio::null()).stdout(writer.try_clone()?).stderr(writer);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.spawn().with_context(|| format!("could not start {what}"))?;
        // The command holds copies of the pipe's write end; drop them so the
        // read below ends when the child does.
        drop(cmd);
        *self.running() = Some(child.id());
        let mut tail: Vec<String> = Vec::new();
        for line in BufReader::new(reader).lines() {
            let Ok(line) = line else { break };
            let _ = writeln!(self.log, "{line}");
            on_line(self, &line);
            tail.push(line);
            if tail.len() > 12 {
                tail.remove(0);
            }
        }
        let status = child.wait()?;
        *self.running() = None;
        self.cancel.check()?;
        if !status.success() {
            let detail = tail.iter().rev().find(|l| l.contains("error")).or(tail.last()).cloned().unwrap_or_default();
            bail!("{what} failed{}", if detail.is_empty() { String::new() } else { format!(": {}", detail.trim()) });
        }
        Ok(())
    }

    fn running(&self) -> std::sync::MutexGuard<'_, Option<u32>> {
        self.cancel.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn download(&mut self, url: &str, accept: &str, out: &Path) -> Result<()> {
        let token = token();
        let mut cmd = curl_command(accept, token.is_some());
        cmd.args(["--fail", "--retry", "2", "--connect-timeout", "20", "-o"]).arg(out).arg(url);
        // The token goes in through stdin, not the command line.
        let (cfg_r, mut cfg_w) = std::io::pipe()?;
        cfg_w.write_all(curl_config(token.as_deref()).as_bytes())?;
        drop(cfg_w);
        self.cancel.check()?;
        cmd.stdin(cfg_r);
        let _ = writeln!(self.log, "$ curl {url}");
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let child = cmd.stdout(Stdio::null()).stderr(Stdio::piped()).spawn().context("could not start curl")?;
        drop(cmd);
        *self.running() = Some(child.id());
        let out = child.wait_with_output()?;
        *self.running() = None;
        self.cancel.check()?;
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if !err.is_empty() {
            let _ = writeln!(self.log, "{err}");
        }
        if !out.status.success() {
            bail!("download failed: {}", if err.is_empty() { "curl error" } else { &err });
        }
        Ok(())
    }
}

/// Download `release` and get it ready to run: build it from source (macOS,
/// Unix) or fetch its prebuilt package (Windows). Blocking; run it on a
/// background thread. `progress` receives short status lines.
pub fn prepare(release: &Release, cancel: &Cancel, mut progress: impl FnMut(String)) -> Result<Prepared> {
    let dir = work_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let log = std::fs::File::create(log_path())?;
    let mut job = Job { cancel, log, progress: &mut progress };
    let _ = writeln!(job.log, "frontierscan {} → {}", current_version(), release.tag_name);
    let res = prepare_platform(release, &dir, &mut job);
    if let Err(e) = &res {
        let _ = writeln!(job.log, "!! {e:#}");
    }
    res
}

/// Release asset with the prebuilt macOS app (Apple Silicon), made by
/// `.github/workflows/macos.yml`.
const MAC_ASSET_SUFFIX: &str = "-macos-arm64.zip";

/// Whether updating to `release` downloads a ready-made build (true) or
/// builds it from source (false). `FRONTIERSCAN_UPDATE_FROM_SOURCE=1`
/// forces a source build on macOS.
pub fn uses_prebuilt(release: &Release) -> bool {
    cfg!(windows) || prebuilt_mac_asset(release).is_some()
}

fn prebuilt_mac_asset(release: &Release) -> Option<&Asset> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) || std::env::var_os("FRONTIERSCAN_UPDATE_FROM_SOURCE").is_some() {
        return None;
    }
    release.assets.iter().find(|a| a.name.to_ascii_lowercase().ends_with(MAC_ASSET_SUFFIX))
}

#[cfg(not(windows))]
fn prepare_platform(release: &Release, dir: &Path, job: &mut Job) -> Result<Prepared> {
    if let Some(asset) = prebuilt_mac_asset(release) {
        match install_prebuilt_mac(asset, dir, job) {
            Ok(p) => return Ok(p),
            Err(e) if is_cancelled(&e) => return Err(e),
            Err(e) => {
                let _ = writeln!(job.log, "!! prebuilt app failed: {e:#}");
                if find_tool("cargo").is_none() {
                    return Err(e);
                }
                job.step("Download failed, building from source instead");
            }
        }
    }
    build_from_source(release, dir, job)
}

/// Download the release's prebuilt `frontierscan.app` and swap it in.
#[cfg(not(windows))]
fn install_prebuilt_mac(asset: &Asset, dir: &Path, job: &mut Job) -> Result<Prepared> {
    job.step("Downloading");
    let archive = dir.join(&asset.name);
    job.download(&asset.url, "application/octet-stream", &archive)?;
    job.step("Unpacking");
    let unpacked = dir.join("unpacked");
    let _ = std::fs::remove_dir_all(&unpacked);
    std::fs::create_dir_all(&unpacked)?;
    let mut ditto = Command::new("/usr/bin/ditto");
    ditto.args(["-x", "-k"]).arg(&archive).arg(&unpacked);
    job.run(ditto, "unpacking", |_, _| {})?;
    let _ = std::fs::remove_file(&archive);
    let built = unpacked.join("frontierscan.app");
    if !built.join("Contents").join("MacOS").join("frontierscan").is_file() {
        bail!("{} holds no frontierscan.app", asset.name);
    }
    // curl downloads carry no quarantine flag, but clear it in case, so
    // Gatekeeper doesn't stop the ad-hoc signed app on its first start.
    let _ = Command::new("/usr/bin/xattr").args(["-dr", "com.apple.quarantine"]).arg(&built).status();
    job.step("Installing");
    let target = mac_install_target()?;
    replace_path(&built, &target, job)?;
    let _ = std::fs::remove_dir_all(&unpacked);
    job.step("Ready");
    Ok(Prepared::Installed { app: target })
}

/// The running app bundle, or `~/Applications/frontierscan.app` for a dev build.
#[cfg(not(windows))]
fn mac_install_target() -> Result<PathBuf> {
    running_bundle()
        .or_else(|| dirs::home_dir().map(|h| h.join("Applications").join("frontierscan.app")))
        .ok_or_else(|| anyhow!("no place to install the app"))
}

#[cfg(not(windows))]
fn build_from_source(release: &Release, dir: &Path, job: &mut Job) -> Result<Prepared> {
    let cargo = find_tool("cargo").ok_or_else(|| {
        anyhow!("building the update needs Rust (rustup.rs) and the Xcode Command Line Tools (xcode-select --install)")
    })?;

    job.step("Downloading source");
    let url = release.tarball_url.clone().unwrap_or_else(|| format!("https://api.github.com/repos/{}/tarball/{}", repo(), release.tag_name));
    let archive = dir.join("source.tar.gz");
    job.download(&url, "application/vnd.github+json", &archive)?;

    job.step("Unpacking");
    let unpack = dir.join("unpack");
    let _ = std::fs::remove_dir_all(&unpack);
    std::fs::create_dir_all(&unpack)?;
    let mut tar = Command::new("tar");
    // -m: stamp files with the current time, so cargo never mistakes the
    // previous build's outputs for newer than this release's sources.
    tar.arg("-xzmf").arg(&archive).arg("-C").arg(&unpack);
    job.run(tar, "unpacking", |_, _| {})?;
    let _ = std::fs::remove_file(&archive);
    // GitHub's tarballs hold one folder, `owner-repo-sha/`.
    let fresh = std::fs::read_dir(&unpack)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.join("Cargo.toml").is_file())
        .ok_or_else(|| anyhow!("the release's source has no Cargo.toml"))?;
    // The source always lives at the same path and inherits the previous
    // update's build folders, so later updates only recompile what changed.
    let root = dir.join("frontierscan");
    for rel in ["target", "tools/icongen/target"] {
        let (old, new) = (root.join(rel), fresh.join(rel));
        if old.is_dir() && !new.exists() {
            let _ = std::fs::rename(&old, &new);
        }
    }
    let _ = std::fs::remove_dir_all(&root);
    std::fs::rename(&fresh, &root)?;
    let _ = std::fs::remove_dir_all(&unpack);

    job.step("Building (the first update takes several minutes)");
    let mut compiled = 0usize;
    let mut build = if cfg!(target_os = "macos") {
        let mut c = Command::new("/bin/bash");
        c.arg("scripts/bundle-macos.sh");
        c
    } else {
        let mut c = Command::new(&cargo);
        c.args(["build", "--release", "--bin", "frontierscan"]);
        c
    };
    build
        .current_dir(&root)
        .env("PATH", tool_path(&cargo))
        .env_remove("CARGO_TARGET_DIR")
        .env("CARGO_TERM_COLOR", "never")
        .env("FRONTIERSCAN_BUILD_TAG", &release.tag_name);
    job.run(build, "build", |job, line| {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("▸ ") {
            job.step(capitalise(rest));
        } else if let Some(rest) = l.strip_prefix("Compiling ") {
            compiled += 1;
            let krate = rest.split_whitespace().next().unwrap_or(rest);
            (job.progress)(format!("Compiling {krate} ({compiled})"));
        }
    })?;

    job.step("Installing");
    let app = if cfg!(target_os = "macos") {
        let built = root.join("dist").join("frontierscan.app");
        if !built.is_dir() {
            bail!("the build didn't produce {}", built.display());
        }
        let target = mac_install_target()?;
        replace_path(&built, &target, job)?;
        target
    } else {
        let built = root.join("target").join("release").join("frontierscan");
        let target = std::env::current_exe()?;
        replace_path(&built, &target, job)?;
        target
    };
    job.step("Ready");
    Ok(Prepared::Installed { app })
}

/// The `.app` bundle the running binary belongs to, if any.
#[cfg(not(windows))]
fn running_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)
}

/// Copy `new` next to `target`, then swap it in. A running app keeps working
/// from the old files it already has open.
#[cfg(not(windows))]
fn replace_path(new: &Path, target: &Path, job: &mut Job) -> Result<()> {
    let parent = target.parent().ok_or_else(|| anyhow!("bad install path {}", target.display()))?;
    std::fs::create_dir_all(parent)?;
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let staged = parent.join(format!(".{name}.new"));
    let old = parent.join(format!(".{name}.old"));
    for p in [&staged, &old] {
        remove_any(p);
    }
    let mut copy = if cfg!(target_os = "macos") { Command::new("/usr/bin/ditto") } else { Command::new("cp") };
    if !cfg!(target_os = "macos") {
        copy.arg("-R");
    }
    copy.arg(new).arg(&staged);
    job.run(copy, "copying the new build", |_, _| {})
        .with_context(|| format!("could not write to {}", parent.display()))?;
    let had_old = target.exists();
    if had_old {
        std::fs::rename(target, &old).with_context(|| format!("could not replace {}", target.display()))?;
    }
    if let Err(e) = std::fs::rename(&staged, target) {
        if had_old {
            let _ = std::fs::rename(&old, target);
        }
        return Err(e).with_context(|| format!("could not replace {}", target.display()));
    }
    remove_any(&old);
    Ok(())
}

#[cfg(not(windows))]
fn remove_any(p: &Path) {
    let _ = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
}

#[cfg(not(windows))]
fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

#[cfg(windows)]
fn prepare_platform(release: &Release, dir: &Path, job: &mut Job) -> Result<Prepared> {
    let exe = std::env::current_exe()?;
    let exe_dir = exe.parent().ok_or_else(|| anyhow!("unknown install folder"))?.to_path_buf();
    // Installed with the setup program (it leaves its uninstaller beside the
    // app): update through the installer, so Windows' app list stays right.
    let installed = exe_dir.join("unins000.exe").exists();
    let asset = |suffix: &str| release.assets.iter().find(|a| a.name.to_ascii_lowercase().ends_with(suffix));
    let setup = asset("-setup.exe");
    let zip = asset("-windows-x64.zip");

    if let Some(setup) = setup.filter(|_| installed || zip.is_none()) {
        job.step("Downloading installer");
        let out = dir.join(&setup.name);
        job.download(&setup.url, "application/octet-stream", &out)?;
        job.step("Ready");
        return Ok(Prepared::Installer { setup: out, app: exe });
    }
    let zip = zip.ok_or_else(|| anyhow!("{} has no Windows build attached yet", release.tag_name))?;
    job.step("Downloading");
    let archive = dir.join(&zip.name);
    job.download(&zip.url, "application/octet-stream", &archive)?;
    job.step("Unpacking");
    let unpacked = dir.join("unpacked");
    let _ = std::fs::remove_dir_all(&unpacked);
    std::fs::create_dir_all(&unpacked)?;
    let mut tar = command("tar");
    tar.arg("-xf").arg(&archive).arg("-C").arg(&unpacked);
    job.run(tar, "unpacking", |_, _| {})?;
    let _ = std::fs::remove_file(&archive);

    job.step("Installing");
    // A running .exe can't be overwritten, but it can be renamed out of the way.
    let mut swapped: Vec<(PathBuf, PathBuf)> = Vec::new();
    for name in ["frontierscan.exe", "fscli.exe"] {
        let new = unpacked.join(name);
        if !new.is_file() {
            continue;
        }
        let dst = exe_dir.join(name);
        let old = exe_dir.join(format!("{name}.old"));
        let _ = std::fs::remove_file(&old);
        let had = dst.exists();
        let res = (|| -> Result<()> {
            if had {
                std::fs::rename(&dst, &old)?;
            }
            std::fs::copy(&new, &dst)?;
            Ok(())
        })();
        if let Err(e) = res {
            // Put back whatever was already swapped.
            for (dst, old) in swapped.iter().chain(std::iter::once(&(dst.clone(), old.clone()))) {
                if old.exists() {
                    let _ = std::fs::remove_file(dst);
                    let _ = std::fs::rename(old, dst);
                }
            }
            return Err(e).with_context(|| format!("could not replace {} (download the installer from the release page instead)", dst.display()));
        }
        swapped.push((dst, old));
    }
    if swapped.is_empty() {
        bail!("the Windows package holds no frontierscan.exe");
    }
    let _ = std::fs::remove_dir_all(&unpacked);
    job.step("Ready");
    Ok(Prepared::Installed { app: exe })
}

/// Start a helper that waits for this process to exit, finishes the update if
/// needed and starts the new version. Quit the app right after.
pub fn relaunch(p: &Prepared) -> Result<()> {
    let pid = std::process::id();
    #[cfg(unix)]
    {
        let launch = if cfg!(target_os = "macos") { r#"exec /usr/bin/open "$2""# } else { r#"exec "$2""# };
        let script = format!(r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; {launch}"#);
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(script).arg("sh").arg(pid.to_string()).arg(p.app());
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().context("could not restart")?;
    }
    #[cfg(windows)]
    {
        let q = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', "''"));
        let mut script = format!("Wait-Process -Id {pid} -ErrorAction SilentlyContinue; ");
        if let Prepared::Installer { setup, .. } = p {
            script += &format!(
                "Start-Process -FilePath {} -ArgumentList '/SILENT','/SUPPRESSMSGBOXES','/NORESTART','/SP-' -Wait; ",
                q(setup.as_path())
            );
        }
        script += &format!("Start-Process -FilePath {}", q(p.app()));
        command("powershell")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("could not restart")?;
    }
    Ok(())
}

/// Remove what an earlier update left behind (Windows keeps the replaced
/// executables until the next start).
pub fn clean_up_after_update() {
    #[cfg(windows)]
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        for name in ["frontierscan.exe.old", "fscli.exe.old"] {
            let _ = std::fs::remove_file(dir.join(name));
        }
    }
}

// ───────────────────────────── tools ─────────────────────────────

/// A command that opens no console window on Windows.
fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// Where developer tools live when the app was started from Finder (whose
/// PATH is only the system folders).
fn extra_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(h) = dirs::home_dir() {
        v.push(h.join(".cargo").join("bin"));
    }
    if cfg!(windows) {
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            v.push(PathBuf::from(pf).join("GitHub CLI"));
        }
    } else {
        v.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
    }
    v
}

fn find_tool(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).chain(extra_dirs()).map(|d| d.join(&file)).find(|p| p.is_file())
}

/// PATH for the build: the tool's own folder first, then the usual places.
#[cfg(not(windows))]
fn tool_path(tool: &Path) -> std::ffi::OsString {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = tool.parent().map(Path::to_path_buf).into_iter().chain(std::env::split_paths(&path)).chain(extra_dirs());
    std::env::join_paths(dirs).unwrap_or(path)
}

fn token() -> Option<String> {
    for key in ["FRONTIERSCAN_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(v) = std::env::var(key) {
            if !v.trim().is_empty() {
                return Some(v.trim().to_string());
            }
        }
    }
    let gh = find_tool("gh")?;
    let out = command(gh).args(["auth", "token", "--hostname", "github.com"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let t = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !t.is_empty()).then_some(t)
}

fn curl_command(accept: &str, with_config: bool) -> Command {
    let curl = if cfg!(windows) { PathBuf::from("curl.exe") } else { find_tool("curl").unwrap_or_else(|| "curl".into()) };
    let mut c = command(curl);
    c.args(["-sS", "-L", "--proto", "=https"])
        .args(["-H", &format!("Accept: {accept}")])
        .args(["-H", "X-GitHub-Api-Version: 2022-11-28"])
        .args(["-A", concat!("frontierscan/", env!("CARGO_PKG_VERSION"))]);
    if with_config {
        c.args(["--config", "-"]);
    }
    c
}

/// curl config carrying the Authorization header (read from stdin). curl drops
/// it when a download redirects to another host, so it only reaches GitHub.
fn curl_config(token: Option<&str>) -> String {
    token.map(|t| format!("header = \"Authorization: Bearer {}\"\n", t.replace(['"', '\\', '\n', '\r'], ""))).unwrap_or_default()
}

/// GET a small API resource; returns the HTTP status and body.
fn curl_get(url: &str, token: Option<&str>) -> Result<(u32, Vec<u8>)> {
    let mut cmd = curl_command("application/vnd.github+json", token.is_some());
    cmd.args(["--max-time", "30", "-w", "\n%{http_code}"]).arg(url);
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("could not start curl")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(curl_config(token).as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("could not reach GitHub{}", if err.is_empty() { String::new() } else { format!(" ({err})") });
    }
    let mut body = out.stdout;
    let split = body.iter().rposition(|&b| b == b'\n').ok_or_else(|| anyhow!("unexpected reply from GitHub"))?;
    let status = std::str::from_utf8(&body[split + 1..]).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    body.truncate(split);
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(Version::parse("v1.2.3"), Some(Version(1, 2, 3)));
        assert_eq!(Version::parse("0.4"), Some(Version(0, 4, 0)));
        assert_eq!(Version::parse("V2"), Some(Version(2, 0, 0)));
        assert_eq!(Version::parse("v1.2.3-rc.1"), Some(Version(1, 2, 3)));
        assert_eq!(Version::parse("1.2.3.4"), None);
        assert_eq!(Version::parse("nightly"), None);
        assert!(Version(0, 10, 0) > Version(0, 9, 9));
        assert!(Version(1, 0, 0) > Version(0, 99, 99));
    }

    #[test]
    fn newer_than_running() {
        let rel = |tag: &str| Release { tag_name: tag.into(), name: None, html_url: String::new(), tarball_url: None, assets: vec![] };
        let cur = current_version();
        assert!(!rel(&format!("v{cur}")).is_newer());
        assert!(rel(&format!("v{}.0.0", cur.0 + 1)).is_newer());
        assert!(!rel("v0.0.0").is_newer());
        assert!(!rel("latest").is_newer());
    }

    #[test]
    fn release_json() {
        let r: Release = serde_json::from_str(
            r#"{"tag_name":"v0.2.0","name":"0.2","html_url":"https://x","tarball_url":"https://t","body":"notes",
                "assets":[{"name":"frontierscan-0.2.0-windows-x64-setup.exe","url":"https://a","size":1}]}"#,
        )
        .unwrap();
        assert_eq!(r.version(), Some(Version(0, 2, 0)));
        assert_eq!(r.assets[0].name, "frontierscan-0.2.0-windows-x64-setup.exe");
    }

    #[test]
    fn token_never_breaks_config() {
        assert_eq!(curl_config(Some("ab\"c\nd")), "header = \"Authorization: Bearer abcd\"\n");
        assert_eq!(curl_config(None), "");
    }
}
