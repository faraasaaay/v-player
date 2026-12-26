use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use crossbeam_channel::{Receiver, Sender, unbounded};

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const LATEST_RELEASE_API: &str = "https://api.github.com/repos/faraasaaay/v-player/releases/latest";

/// Current lifecycle state of the background Velopack auto-updater.
#[derive(Debug, Clone)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available { version: String },
    Downloading { version: String, progress: i16 },
    ReadyToRestart { version: String },
    Portable,
    Error(String),
}

enum UpdateCommand {
    Check,
    DownloadAndRestart,
}

/// Non-blocking handle wrapping Velopack on a dedicated background thread so
/// the GPUI thread never waits on network or disk I/O.
pub struct Updater {
    cmd_tx: Sender<UpdateCommand>,
    state_rx: Receiver<UpdateState>,
    busy: Arc<AtomicBool>,
}

impl Updater {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = unbounded::<UpdateCommand>();
        let (state_tx, state_rx) = unbounded::<UpdateState>();
        let busy = Arc::new(AtomicBool::new(false));
        let busy_worker = Arc::clone(&busy);

        let _ = thread::Builder::new()
            .name("v-player-updater".into())
            .spawn(move || run_updater(cmd_rx, state_tx, busy_worker));

        Self {
            cmd_tx,
            state_rx,
            busy,
        }
    }

    pub fn check_now(&self) {
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let _ = self.cmd_tx.send(UpdateCommand::Check);
        }
    }

    pub fn download_and_restart(&self) {
        if self
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let _ = self.cmd_tx.send(UpdateCommand::DownloadAndRestart);
        }
    }

    pub fn poll_states(&self) -> Vec<UpdateState> {
        let mut states = Vec::new();
        while let Ok(state) = self.state_rx.try_recv() {
            states.push(state);
        }
        states
    }
}

#[cfg(target_os = "windows")]
mod fast_github {
    use std::path::Path;
    use std::sync::mpsc::Sender;

    use semver::Version;
    use serde::Deserialize;
    use velopack::bundle::Manifest;
    use velopack::sources::UpdateSource;
    use velopack::{Error, HttpHeader, HttpOptions, VelopackAsset, VelopackAssetFeed, download};

    const API_TIMEOUT_MS: u64 = 15_000;
    const FEED_TIMEOUT_MS: u64 = 30_000;

    #[derive(Deserialize)]
    struct GithubRelease {
        tag_name: String,
        #[serde(default)]
        assets: Vec<GithubReleaseAsset>,
    }

    #[derive(Deserialize)]
    struct GithubReleaseAsset {
        name: Option<String>,
        browser_download_url: Option<String>,
    }

    /// Queries only the single `/releases/latest` endpoint instead of downloading
    /// `releases.win.json` sequentially for up to 10 historical releases.
    #[derive(Clone)]
    pub struct FastGithubSource {
        latest_api_url: String,
    }

    impl FastGithubSource {
        pub fn new(latest_api_url: &str) -> Self {
            Self {
                latest_api_url: latest_api_url.to_string(),
            }
        }

        fn options(accept: &str, timeout_ms: u64) -> HttpOptions {
            HttpOptions {
                Headers: vec![
                    HttpHeader {
                        Name: "Accept".to_string(),
                        Value: accept.to_string(),
                    },
                    HttpHeader {
                        Name: "User-Agent".to_string(),
                        Value: format!("v-player/{}", env!("CARGO_PKG_VERSION")),
                    },
                ],
                TimeoutMilliseconds: timeout_ms,
            }
        }

        fn fetch_latest(&self) -> Result<GithubRelease, Error> {
            let opts = Self::options("application/vnd.github.v3+json", API_TIMEOUT_MS);
            let json = download::download_url_as_string(&self.latest_api_url, Some(&opts))?;
            Ok(serde_json::from_str(&json)?)
        }

        fn find_asset_url(release: &GithubRelease, asset_name: &str) -> Result<String, Error> {
            release
                .assets
                .iter()
                .find(|a| {
                    a.name
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(asset_name))
                })
                .and_then(|a| a.browser_download_url.clone())
                .ok_or_else(|| {
                    Error::Other(format!(
                        "Release {} is missing asset '{asset_name}'.",
                        release.tag_name
                    ))
                })
        }
    }

    impl UpdateSource for FastGithubSource {
        fn get_release_feed(
            &self,
            channel: &str,
            app: &Manifest,
            _staged_user_id: &str,
        ) -> Result<VelopackAssetFeed, Error> {
            let latest = self.fetch_latest()?;
            let raw_ver = latest.tag_name.trim_start_matches(['v', 'V']);
            let remote_ver = Version::parse(raw_ver).map_err(|err| {
                Error::Other(format!("Invalid release tag '{}': {err}", latest.tag_name))
            })?;

            // Short-circuit when already on the latest version so we never touch
            // `release-assets.githubusercontent.com` unnecessarily.
            if remote_ver <= app.version {
                return Ok(VelopackAssetFeed {
                    Assets: vec![VelopackAsset {
                        PackageId: app.id.clone(),
                        Version: app.version.to_string(),
                        Type: "Full".to_string(),
                        ..Default::default()
                    }],
                });
            }

            let feed_name = format!("releases.{channel}.json");
            let feed_url = Self::find_asset_url(&latest, &feed_name)?;
            let feed_opts = Self::options("application/octet-stream", FEED_TIMEOUT_MS);
            let feed_json =
                download::download_url_as_string(&feed_url, Some(&feed_opts)).map_err(|err| {
                    Error::Other(format!(
                        "Found v{remote_ver}, but failed to download {feed_name}: {err}"
                    ))
                })?;
            let feed: VelopackAssetFeed = serde_json::from_str(&feed_json)?;
            if feed.Assets.is_empty() {
                return Err(Error::Other(format!(
                    "Update feed {feed_name} for v{remote_ver} was empty."
                )));
            }
            Ok(feed)
        }

        fn download_release_entry(
            &self,
            asset: &VelopackAsset,
            local_file: &Path,
            progress_sender: Option<Sender<i16>>,
        ) -> Result<(), Error> {
            let latest = self.fetch_latest()?;
            let url = Self::find_asset_url(&latest, &asset.FileName)?;
            // Leave timeout unset (0) so large full packages finish on slower links.
            let opts = Self::options("application/octet-stream", 0);
            download::download_url_to_file(&url, local_file, Some(&opts), move |p| {
                if let Some(tx) = &progress_sender {
                    let _ = tx.send(p);
                }
            })
        }
    }
}

#[cfg(target_os = "windows")]
fn run_updater(
    cmd_rx: Receiver<UpdateCommand>,
    state_tx: Sender<UpdateState>,
    busy: Arc<AtomicBool>,
) {
    use velopack::{UpdateCheck, UpdateInfo, UpdateManager};

    let make_manager = || {
        let source = fast_github::FastGithubSource::new(LATEST_RELEASE_API);
        UpdateManager::new(source, None, None)
    };

    let mut pending_update: Option<UpdateInfo> = None;

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            UpdateCommand::Check => {
                let _ = state_tx.send(UpdateState::Checking);
                let manager = match make_manager() {
                    Ok(m) => m,
                    Err(err) => {
                        let msg = err.to_string();
                        if is_not_installed(&msg) {
                            let _ = state_tx.send(UpdateState::Portable);
                        } else {
                            tracing::debug!(error = %msg, "updater init failed");
                            let _ = state_tx.send(UpdateState::Error(msg));
                        }
                        busy.store(false, Ordering::Release);
                        continue;
                    }
                };

                match manager.check_for_updates() {
                    Ok(UpdateCheck::UpdateAvailable(info)) => {
                        let version = info.TargetFullRelease.Version.clone();
                        tracing::info!(%version, "update available");
                        pending_update = Some(*info);
                        let _ = state_tx.send(UpdateState::Available { version });
                    }
                    Ok(UpdateCheck::NoUpdateAvailable) => {
                        pending_update = None;
                        let _ = state_tx.send(UpdateState::UpToDate);
                    }
                    Ok(UpdateCheck::RemoteIsEmpty) => {
                        pending_update = None;
                        let _ = state_tx.send(UpdateState::Error(
                            "Update feed was empty or unreachable.".to_string(),
                        ));
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        tracing::debug!(error = %msg, "update check failed");
                        let _ = state_tx.send(UpdateState::Error(msg));
                    }
                }
                busy.store(false, Ordering::Release);
            }
            UpdateCommand::DownloadAndRestart => {
                let Some(info) = pending_update.clone() else {
                    busy.store(false, Ordering::Release);
                    continue;
                };
                let version = info.TargetFullRelease.Version.clone();
                let manager = match make_manager() {
                    Ok(m) => m,
                    Err(err) => {
                        let _ = state_tx.send(UpdateState::Error(err.to_string()));
                        busy.store(false, Ordering::Release);
                        continue;
                    }
                };

                let _ = state_tx.send(UpdateState::Downloading {
                    version: version.clone(),
                    progress: 0,
                });

                let (prog_tx, prog_rx) = std::sync::mpsc::channel::<i16>();
                let version_dl = version.clone();
                let tx_dl = state_tx.clone();
                let fwd = thread::spawn(move || {
                    let mut last = -1;
                    while let Ok(p) = prog_rx.recv() {
                        if p != last {
                            last = p;
                            let _ = tx_dl.send(UpdateState::Downloading {
                                version: version_dl.clone(),
                                progress: p,
                            });
                        }
                    }
                });

                let dl_res = manager.download_updates(&info, Some(prog_tx));
                let _ = fwd.join();

                match dl_res {
                    Ok(()) => {
                        let _ = state_tx.send(UpdateState::ReadyToRestart { version });
                        if let Err(err) = manager.apply_updates_and_restart(&info) {
                            let _ = state_tx.send(UpdateState::Error(err.to_string()));
                        }
                    }
                    Err(err) => {
                        let _ = state_tx.send(UpdateState::Error(err.to_string()));
                    }
                }
                busy.store(false, Ordering::Release);
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn is_not_installed(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("not installed")
        || lower.contains("velopack") && lower.contains("directory")
        || lower.contains("update.exe")
}

#[cfg(not(target_os = "windows"))]
fn run_updater(
    cmd_rx: Receiver<UpdateCommand>,
    state_tx: Sender<UpdateState>,
    busy: Arc<AtomicBool>,
) {
    while let Ok(_cmd) = cmd_rx.recv() {
        let _ = state_tx.send(UpdateState::Portable);
        busy.store(false, Ordering::Release);
    }
}
