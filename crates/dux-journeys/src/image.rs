//! The journey image and the host-built binary every journey uses, prepared once
//! before any journey's clock starts: the preview environment's Dockerfile with
//! its journey tools on, tagged by a hash of everything in it.
//!
//! The binary is built on the host, not here; [`dux_binary`] says how.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;

use crate::run::{cache_dir, run_id, sweep_dead_runs};

/// The repository name every journey image is tagged under.
pub const IMAGE_NAME: &str = "dux-journeys";

/// The label every container, network and image the suite creates carries.
pub const LABEL: &str = "dux-journeys";

/// The pinned third-party images, read from the file the CI workflow reads.
const PINNED: &str = include_str!("../../../tools/preview-env/journey-images.env");

/// The files the image is built from, relative to `tools/preview-env`. Every one
/// of them feeds the tag, so changing any of them builds a new image.
const IMAGE_INPUTS: &[&str] = &[
    "Dockerfile",
    "entrypoint.sh",
    "fake-agent.sh",
    "tailscale-stand-in.sh",
    "tui-driver.js",
    "tui-journey.example.js",
    "journey-images.env",
];

/// How long the one-time setup (an image build) may take. Generous on
/// purpose: a first build on a slow connection downloads Chromium.
const SETUP_DEADLINE: Duration = Duration::from_mins(30);

/// One pinned image reference (`name:tag@sha256:...`) from journey-images.env.
///
/// # Panics
///
/// When journey-images.env names no `key`.
pub fn pinned(key: &str) -> String {
    PINNED
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or_else(|| panic!("journey-images.env names no {key}"))
        .trim()
        .to_string()
}

/// Split an image reference into the `(name, tag)` testcontainers rejoins with a
/// colon: a digest stays on the tag, and a registry's port colon is not a tag.
pub fn split_reference(reference: &str) -> (String, String) {
    let (named, digest) = match reference.split_once('@') {
        Some((named, digest)) => (named, Some(digest)),
        None => (reference, None),
    };
    let last_slash = named.rfind('/').map_or(0, |i| i + 1);
    let (name, tag) = match named[last_slash..].rfind(':') {
        Some(colon) => (
            &named[..last_slash + colon],
            &named[last_slash + colon + 1..],
        ),
        None => (named, "latest"),
    };
    let tag = match digest {
        Some(digest) => format!("{tag}@{digest}"),
        None => tag.to_string(),
    };
    (name.to_string(), tag)
}

/// A pinned reference split for testcontainers.
pub fn pinned_parts(key: &str) -> (String, String) {
    split_reference(&pinned(key))
}

/// The repository root, found from this crate's own manifest.
///
/// # Panics
///
/// When the workspace root this crate's manifest names cannot be resolved.
pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the workspace root exists")
}

fn preview_env() -> PathBuf {
    workspace_root().join("tools/preview-env")
}

/// Where cargo writes this workspace's builds: `CARGO_TARGET_DIR` (relative to
/// the workspace root when relative) or `target/`.
fn target_dir() -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR").filter(|v| !v.is_empty()) {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            if dir.is_absolute() {
                dir
            } else {
                workspace_root().join(dir)
            }
        }
        None => workspace_root().join("target"),
    }
}

/// The newest modification time among the files that go into the dux binary, this
/// crate and build output excluded.
fn newest_source(root: &Path) -> Option<(SystemTime, PathBuf)> {
    fn walk(dir: &Path, newest: &mut Option<(SystemTime, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if matches!(
                name.as_ref(),
                "target" | "node_modules" | "dist" | "dux-journeys" | ".git"
            ) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                walk(&path, newest);
            } else if let Ok(modified) = meta.modified()
                && newest.as_ref().is_none_or(|(t, _)| modified > *t)
            {
                *newest = Some((modified, path));
            }
        }
    }
    let mut newest = None;
    // The workspace's Cargo.lock is left out on purpose: this crate's own
    // dependencies move it without changing a byte of dux.
    walk(&root.join("crates"), &mut newest);
    // The workspace manifest and the cargo config decide what the binary is
    // built from: a dependency bump or a profile change rebuilds it.
    for name in ["Cargo.toml", ".cargo/config.toml"] {
        let path = root.join(name);
        let Ok(modified) = std::fs::metadata(&path).and_then(|meta| meta.modified()) else {
            continue;
        };
        if newest.as_ref().is_none_or(|(t, _)| modified > *t) {
            newest = Some((modified, path));
        }
    }
    newest
}

/// The host-built dux binary to mount, refusing one older than the newest source
/// unless `DUX_JOURNEY_ALLOW_STALE=1` says an old one is intended.
///
/// # Panics
///
/// When `DUX_JOURNEY_BIN` names no file, no binary has been built, or the binary is older
/// than the newest source while `DUX_JOURNEY_ALLOW_STALE` is not `1`.
pub fn dux_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("DUX_JOURNEY_BIN") {
        let path = PathBuf::from(path);
        assert!(
            path.is_file(),
            "DUX_JOURNEY_BIN points at {}, which is not a file",
            path.display()
        );
        return path;
    }
    let path = target_dir().join("journeys/dux");
    assert!(
        path.is_file(),
        "no dux binary at {}. Build it first: cargo build --profile journeys --bin dux \
         (or set DUX_JOURNEY_BIN to a dux binary built on this machine)",
        path.display()
    );
    if std::env::var("DUX_JOURNEY_ALLOW_STALE").as_deref() != Ok("1") {
        let built = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .expect("the binary's modification time");
        if let Some((newest, source)) = newest_source(&workspace_root())
            && newest > built
        {
            panic!(
                "{} is older than {}. Rebuild it: cargo build --profile journeys --bin dux \
                 (or set DUX_JOURNEY_ALLOW_STALE=1 to run the journeys against it anyway)",
                path.display(),
                source.display()
            );
        }
    }
    path
}

/// The host's glibc, which the mounted binary was linked against.
fn host_glibc() -> String {
    Command::new("getconf")
        .arg("GNU_LIBC_VERSION")
        .output()
        .ok()
        .map_or_default(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// The image tag for this tree and this host.
fn content_tag() -> String {
    let mut hasher = Sha256::new();
    for name in IMAGE_INPUTS {
        let path = preview_env().join(name);
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|err| panic!("cannot read image input {}: {err}", path.display()));
        hasher.update(name.as_bytes());
        hasher.update([0]);
        hasher.update(&bytes);
        hasher.update([0]);
    }
    hasher.update(pinned("JOURNEY_BASE_IMAGE").as_bytes());
    hasher.update([0]);
    hasher.update(host_glibc().as_bytes());
    let digest = hasher.finalize();
    let hex = digest.iter().fold(String::new(), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    });
    format!("j-{}", &hex[..16])
}

static SETUP: OnceCell<Result<(String, String), String>> = OnceCell::const_new();

/// One-time setup before any journey's deadline starts: this run started, dead
/// runs swept and the journey image built. The proxy images are pulled by the
/// first journey that starts a proxy ([`pull_unless_present`]), so a run of
/// journeys that start none needs no registry.
///
/// # Panics
///
/// When a step fails (Docker missing, a heartbeat, the build failing) or the setup takes
/// over 30 minutes; every later call in the process then panics with the same reason.
pub async fn setup() -> (String, String) {
    once_within(
        &SETUP,
        "the journey setup (image build)",
        SETUP_DEADLINE,
        || {
            run_id();
            sweep_dead_runs();
            if let Ok(full) = std::env::var("DUX_JOURNEY_IMAGE") {
                split_reference(&full)
            } else {
                let tag = content_tag();
                ensure_built(&tag);
                (IMAGE_NAME.to_string(), tag)
            }
        },
    )
    .await
}

/// Run `work` once for `cell`, within `deadline`, and remember how it ended: a
/// later caller gets the same failure instead of a second run.
async fn once_within<T: Clone + Send + 'static>(
    cell: &OnceCell<Result<T, String>>,
    what: &str,
    deadline: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> T {
    let ended = cell
        .get_or_init(|| async {
            match tokio::time::timeout(deadline, tokio::task::spawn_blocking(work)).await {
                Ok(Ok(value)) => Ok(value),
                Ok(Err(error)) => Err(format!("{what} failed: {}", panic_text(error))),
                Err(_) => Err(format!("{what} took over {deadline:?}")),
            }
        })
        .await;
    match ended {
        Ok(value) => value.clone(),
        Err(why) => panic!("{why}"),
    }
}

/// What a blocking task that did not finish said as it ended.
fn panic_text(error: tokio::task::JoinError) -> String {
    if !error.is_panic() {
        return error.to_string();
    }
    let payload = error.into_panic();
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| {
            payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_string())
        })
        .unwrap_or_else(|| "it panicked".to_string())
}

/// The journey image, after [`setup`].
pub async fn journey_image() -> (String, String) {
    setup().await
}

fn docker(args: &[&str]) -> std::process::Output {
    Command::new("docker")
        .args(args)
        .output()
        .expect("run docker (is Docker installed and running?)")
}

fn image_present(reference: &str) -> bool {
    docker(&["image", "inspect", "--format", "{{.Id}}", reference])
        .status
        .success()
}

/// Pull `reference` unless this machine has it already.
///
/// # Panics
///
/// When the pull fails.
pub(crate) async fn pull_unless_present(reference: String) {
    tokio::task::spawn_blocking(move || {
        if image_present(&reference) {
            return;
        }
        let status = Command::new("docker")
            .args(["pull", "--quiet", &reference])
            .status()
            .expect("run docker pull");
        assert!(status.success(), "docker pull {reference} failed");
    })
    .await
    .expect("the pull finished");
}

/// The lock that makes concurrent test processes (two worktrees, say) wait for
/// one image build instead of racing their own. `None`, with a warning, when it
/// cannot be opened: the build then runs unguarded, costing one duplicate.
fn build_lock() -> Option<std::fs::File> {
    let dir = cache_dir();
    let path = dir.join("image-build.lock");
    let opened = std::fs::create_dir_all(&dir).and_then(|()| {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
    });
    match opened {
        Ok(file) => match file.lock() {
            Ok(()) => Some(file),
            Err(err) => {
                crate::util::say(&format!(
                    "dux-journeys: cannot lock {} ({err}); building without the lock",
                    path.display()
                ));
                None
            }
        },
        Err(err) => {
            crate::util::say(&format!(
                "dux-journeys: cannot open the image build lock {} ({err}); is the directory \
                 owned by another user? Building without the lock",
                path.display()
            ));
            None
        }
    }
}

/// Build the journey image unless it exists.
fn ensure_built(tag: &str) {
    let full = format!("{IMAGE_NAME}:{tag}");
    if image_present(&full) {
        return;
    }
    let _lock = build_lock();
    if image_present(&full) {
        return;
    }
    crate::util::say(&format!(
        "dux-journeys: building image {full} from tools/preview-env (once per change)"
    ));
    let base = format!("BASE_IMAGE={}", pinned("JOURNEY_BASE_IMAGE"));
    let status = Command::new("docker")
        .args([
            "build",
            "--build-arg",
            &base,
            "--build-arg",
            "AGENT_CLIS=0",
            "--build-arg",
            "JOURNEY_TOOLS=1",
            "--label",
            &format!("{LABEL}=1"),
            "-t",
            &full,
        ])
        .arg(preview_env())
        .status()
        .expect("run docker build");
    assert!(status.success(), "docker build of {full} failed");
}

/// Removes a container by name when dropped. It is created before the container
/// is, so a journey cancelled mid-start still removes it.
#[derive(Debug)]
pub(crate) struct Reaper(pub(crate) String);

impl Drop for Reaper {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", "-v", &self.0])
            .output();
    }
}

/// A Docker network of the journey's own, labelled with this run and removed
/// when dropped. Whoever holds it must drop it after the containers on it.
#[derive(Debug)]
pub struct JourneyNetwork {
    name: String,
}

impl JourneyNetwork {
    /// Create a new network, labelled as this run's.
    ///
    /// # Panics
    ///
    /// When `docker network create` fails.
    pub fn create() -> JourneyNetwork {
        let name = format!("dux-journeys-net-{}", crate::util::suffix());
        let output = docker(&[
            "network",
            "create",
            "--label",
            &format!("{LABEL}=1"),
            "--label",
            &format!("{}={}", crate::run::RUN_LABEL, run_id()),
            &name,
        ]);
        assert!(
            output.status.success(),
            "docker network create {name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        JourneyNetwork { name }
    }

    /// The network's name, for a container to join it by.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for JourneyNetwork {
    fn drop(&mut self) {
        let _ = docker(&["network", "rm", &self.name]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_splits_into_name_and_tag_the_way_docker_reads_it() {
        let cases = [
            ("dux-journeys:ci", ("dux-journeys", "ci")),
            ("dux-journeys", ("dux-journeys", "latest")),
            (
                "localhost:5000/dux-journeys",
                ("localhost:5000/dux-journeys", "latest"),
            ),
            (
                "localhost:5000/team/dux:j-1",
                ("localhost:5000/team/dux", "j-1"),
            ),
            (
                "nginx:1-alpine@sha256:abc",
                ("nginx", "1-alpine@sha256:abc"),
            ),
            (
                "registry:5000/nginx@sha256:abc",
                ("registry:5000/nginx", "latest@sha256:abc"),
            ),
        ];
        for (reference, (name, tag)) in cases {
            assert_eq!(
                split_reference(reference),
                (name.to_string(), tag.to_string()),
                "{reference}"
            );
        }
    }

    async fn try_once(
        cell: &'static OnceCell<Result<u32, String>>,
        deadline: Duration,
        work: impl FnOnce() -> u32 + Send + 'static,
    ) -> Result<u32, String> {
        tokio::spawn(once_within(cell, "the step", deadline, work))
            .await
            .map_err(panic_text)
    }

    fn fresh_cell() -> &'static OnceCell<Result<u32, String>> {
        Box::leak(Box::new(OnceCell::new()))
    }

    #[tokio::test]
    async fn a_failed_step_is_remembered_and_not_run_again() {
        let cell = fresh_cell();
        let first = try_once(cell, Duration::from_secs(10), || {
            panic!("docker build failed")
        })
        .await;
        assert_eq!(
            first,
            Err("the step failed: docker build failed".to_string())
        );
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ran_again = std::sync::Arc::clone(&ran);
        let second = try_once(cell, Duration::from_secs(10), move || {
            ran_again.store(true, std::sync::atomic::Ordering::SeqCst);
            1
        })
        .await;
        assert_eq!(second, first);
        assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_step_past_its_deadline_is_remembered_and_later_callers_do_not_wait() {
        let cell = fresh_cell();
        let first = try_once(cell, Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_secs(2));
            1
        })
        .await;
        assert_eq!(first, Err("the step took over 50ms".to_string()));
        let began = std::time::Instant::now();
        let second = try_once(cell, Duration::from_secs(10), || 2).await;
        assert_eq!(second, first);
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "{:?}",
            began.elapsed()
        );
    }

    #[tokio::test]
    async fn a_step_that_succeeds_is_run_once() {
        let cell = fresh_cell();
        assert_eq!(try_once(cell, Duration::from_secs(10), || 7).await, Ok(7));
        assert_eq!(try_once(cell, Duration::from_secs(10), || 8).await, Ok(7));
    }

    /// The helper that makes one file look older or newer than another.
    fn set_modified(path: &Path, seconds: u64) {
        std::fs::File::open(path)
            .unwrap()
            .set_times(
                std::fs::FileTimes::new()
                    .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
            )
            .unwrap();
    }

    /// The workspace manifest and the cargo config decide what the binary is
    /// built from, so a newer one of either makes an older binary stale.
    #[test]
    fn a_workspace_manifest_newer_than_the_crates_makes_the_binary_stale() {
        let root =
            std::env::temp_dir().join(format!("dux-journeys-newest-source-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("crates/dux-core/src")).unwrap();
        let source = root.join("crates/dux-core/src/lib.rs");
        std::fs::write(&source, "").unwrap();
        set_modified(&source, 1_700_000_000);

        let mut newest = source;
        for (manifest, seconds) in [
            ("Cargo.toml", 1_700_001_000),
            (".cargo/config.toml", 1_700_002_000),
        ] {
            let path = root.join(manifest);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            set_modified(&path, seconds);
            assert_eq!(
                newest_source(&root).map(|(_, path)| path),
                Some(path.clone()),
                "{manifest}, newer than {}, makes the binary built before it stale",
                newest.display()
            );
            newest = path;
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_pinned_images_are_all_pinned_by_digest() {
        for key in [
            "JOURNEY_BASE_IMAGE",
            "JOURNEY_NGINX_IMAGE",
            "JOURNEY_CADDY_IMAGE",
        ] {
            assert!(pinned(key).contains("@sha256:"), "{key}");
        }
    }
}
