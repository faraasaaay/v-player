use std::thread;

use crossbeam_channel::{Receiver, Sender, unbounded};

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const REPO_URL: &str = "https://github.com/faraasaaay/v-player";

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
}

impl Updater {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = unbounded::<UpdateCommand>();
        let (state_tx, state_rx) = unbounded::<UpdateState>();

        let _ = thread::Builder::new()
            .name("v-player-updater".into())
            .spawn(move || run_updater(cmd_rx, state_tx));

        Self { cmd_tx, state_rx }
    }

    pub fn check_now(&self) {
        let _ = self.cmd_tx.send(UpdateCommand::Check);
    }

    pub fn download_and_restart(&self) {
        let _ = self.cmd_tx.send(UpdateCommand::DownloadAndRestart);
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
fn run_updater(cmd_rx: Receiver<UpdateCommand>, state_tx: Sender<UpdateState>) {
    use velopack::{UpdateCheck, UpdateInfo, UpdateManager, sources};

    let make_manager = || {
        let source = sources::GithubSource::new(REPO_URL, None, false);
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
                    Ok(_) => {
                        pending_update = None;
                        let _ = state_tx.send(UpdateState::UpToDate);
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        tracing::debug!(error = %msg, "update check failed");
                        let _ = state_tx.send(UpdateState::Error(msg));
                    }
                }
            }
            UpdateCommand::DownloadAndRestart => {
                let Some(info) = pending_update.clone() else {
                    continue;
                };
                let version = info.TargetFullRelease.Version.clone();
                let manager = match make_manager() {
                    Ok(m) => m,
                    Err(err) => {
                        let _ = state_tx.send(UpdateState::Error(err.to_string()));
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
fn run_updater(cmd_rx: Receiver<UpdateCommand>, state_tx: Sender<UpdateState>) {
    while let Ok(_cmd) = cmd_rx.recv() {
        let _ = state_tx.send(UpdateState::Portable);
    }
}
