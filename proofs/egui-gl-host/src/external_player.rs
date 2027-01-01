//! External desktop player: safe launch, mpv JSON IPC progress, one stop report.
//!
//! The relay stays in this process. The player receives only the loopback
//! capability URL as one argv entry; no Jellyfin token, server URL or header is
//! ever written to the process arguments, the IPC channel or a log line.
//! Progress is read from mpv's local IPC socket and reported through the same
//! Jellyfin session API as embedded playback.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use jellyfin_playback_relay::RelayHandle;
pub(crate) use kattri_client_core::external_player::EndReason as ExternalEndReason;
use kattri_client_core::external_player::{
    self, EndReason, ExecutableSearch, ExternalPlayerError, HostPlatform, IpcLine, IpcLineBuffer,
    IpcSample, IpcSupport, MAX_IPC_LINE_BYTES, MpvIpcEvent, PlayerKind,
};
use kattri_client_core::external_player_report::ExternalReport;
use kattri_client_core::playback_reporting::{PlaybackReportAction, PlaybackReportMetadata};
use kattri_settings::{ExternalPlayerKind, PlaybackSettings};

/// Same cadence as the embedded player's progress reports.
const REPORT_CADENCE: Duration = Duration::from_secs(2);
/// How long the IPC reader waits for the player to create its socket.
const IPC_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IPC_RETRY_DELAY: Duration = Duration::from_millis(50);
const IPC_READ_CHUNK: usize = 4096;
// Limit both queued samples and the work one UI frame can spend on IPC.
const IPC_QUEUE_CAPACITY: usize = 256;

static IPC_NONCE: AtomicU64 = AtomicU64::new(0);

/// Messages from the IPC reader thread. They carry player state only.
enum IpcMessage {
    Sample(IpcSample),
    Closed,
}

struct IpcProgress {
    receiver: mpsc::Receiver<IpcMessage>,
    cancel: Arc<AtomicBool>,
    /// mpv creates this socket file on Unix; the pipe disappears with the process.
    #[cfg(unix)]
    address: PathBuf,
}

impl Drop for IpcProgress {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.address);
    }
}

struct IpcConnection {
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
}

#[cfg(windows)]
fn connect_ipc(address: &Path) -> std::io::Result<IpcConnection> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(address)?;
    let reader = file.try_clone()?;
    Ok(IpcConnection {
        reader: Box::new(reader),
        writer: Box::new(file),
    })
}

#[cfg(unix)]
fn connect_ipc(address: &Path) -> std::io::Result<IpcConnection> {
    let stream = std::os::unix::net::UnixStream::connect(address)?;
    let reader = stream.try_clone()?;
    Ok(IpcConnection {
        reader: Box::new(reader),
        writer: Box::new(stream),
    })
}

fn host_platform() -> HostPlatform {
    if cfg!(windows) {
        HostPlatform::Windows
    } else if cfg!(target_os = "macos") {
        HostPlatform::MacOs
    } else {
        HostPlatform::Linux
    }
}

fn player_kind(kind: ExternalPlayerKind) -> PlayerKind {
    match kind {
        ExternalPlayerKind::Mpv => PlayerKind::Mpv,
        ExternalPlayerKind::Vlc => PlayerKind::Vlc,
        ExternalPlayerKind::MpcHc => PlayerKind::MpcHc,
        ExternalPlayerKind::MpcBe => PlayerKind::MpcBe,
        ExternalPlayerKind::PotPlayer => PlayerKind::PotPlayer,
        ExternalPlayerKind::MpvNet => PlayerKind::MpvNet,
        ExternalPlayerKind::Iina => PlayerKind::Iina,
        ExternalPlayerKind::Celluloid => PlayerKind::Celluloid,
        ExternalPlayerKind::Haruna => PlayerKind::Haruna,
        ExternalPlayerKind::SmPlayer => PlayerKind::SmPlayer,
        ExternalPlayerKind::Custom => PlayerKind::Custom,
    }
}

/// Environment hints for a custom player script: resume offset and IPC address only.
fn custom_player_environment(
    kind: PlayerKind,
    resume_ticks: Option<i64>,
    ipc_address: Option<&Path>,
) -> Vec<(&'static str, std::ffi::OsString)> {
    if kind != PlayerKind::Custom {
        return Vec::new();
    }
    let resume_ticks = resume_ticks.and_then(|ticks| u64::try_from(ticks).ok());
    external_player::custom_player_env(resume_ticks, ipc_address.map(Path::as_os_str))
}

fn configure_player_environment(
    command: &mut Command,
    kind: PlayerKind,
    resume_ticks: Option<i64>,
    ipc_address: Option<&Path>,
) {
    // A player inherits the desktop environment, including any validation credentials
    // and stale script hints. Only set hints belonging to this playback.
    for key in [
        "KATTRI_DEBUG_URL",
        "KATTRI_DEBUG_USER",
        "KATTRI_DEBUG_PASSWORD",
        "JELLYFIN_TEST_URL",
        "JELLYFIN_TEST_USER",
        "JELLYFIN_TEST_PASSWORD",
        "JETFIN_START_SECONDS",
        "JETFIN_IPC_SERVER",
    ] {
        command.env_remove(key);
    }
    command.envs(custom_player_environment(kind, resume_ticks, ipc_address));
}

fn known_install_locations(kind: PlayerKind) -> Vec<PathBuf> {
    let mut locations = Vec::new();
    if cfg!(windows) {
        let relative = match kind {
            PlayerKind::Vlc => "VideoLAN/VLC/vlc.exe",
            PlayerKind::MpcHc => "MPC-HC/mpc-hc64.exe",
            PlayerKind::MpcBe => "MPC-BE x64/mpc-be64.exe",
            PlayerKind::PotPlayer => "DAUM/PotPlayer/PotPlayerMini64.exe",
            PlayerKind::MpvNet => "mpv.net/mpvnet.exe",
            _ => return locations,
        };
        for variable in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(root) = std::env::var_os(variable) {
                locations.push(PathBuf::from(root).join(relative));
            }
        }
    } else if cfg!(target_os = "macos") {
        match kind {
            PlayerKind::Vlc => locations.push(PathBuf::from("/Applications/VLC.app/Contents/MacOS/VLC")),
            PlayerKind::Iina => locations.push(PathBuf::from("/Applications/IINA.app/Contents/MacOS/iina-cli")),
            _ => {}
        }
    }
    locations
}

/// A nonce that is unique per launch without a random-number dependency.
fn next_nonce() -> u128 {
    let sequence = u128::from(IPC_NONCE.fetch_add(1, Ordering::Relaxed));
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    time ^ (u128::from(std::process::id()) << 64) ^ sequence
}

/// Map one mpv event to the partial sample it contributes.
fn sample_from_event(event: MpvIpcEvent) -> Option<IpcSample> {
    match event {
        MpvIpcEvent::Position(seconds) => Some(IpcSample {
            position_ticks: external_player::seconds_to_ticks(seconds),
            ..IpcSample::default()
        }),
        MpvIpcEvent::Paused(paused) => Some(IpcSample {
            paused: Some(paused),
            ..IpcSample::default()
        }),
        MpvIpcEvent::Duration(seconds) => Some(IpcSample {
            duration_ticks: external_player::seconds_to_ticks(seconds),
            ..IpcSample::default()
        }),
        MpvIpcEvent::EofReached(true) => Some(IpcSample {
            ended: Some(EndReason::Completed),
            ..IpcSample::default()
        }),
        MpvIpcEvent::EndFile(reason) => Some(IpcSample {
            ended: Some(reason),
            ..IpcSample::default()
        }),
        MpvIpcEvent::Shutdown => Some(IpcSample {
            ended: Some(EndReason::Stopped),
            ..IpcSample::default()
        }),
        MpvIpcEvent::EofReached(false) | MpvIpcEvent::FileLoaded | MpvIpcEvent::Ignored => None,
    }
}

/// Read mpv's JSON IPC stream on a worker thread.
///
/// The thread owns only the socket path. It never sees the relay URL or a
/// credential, and it stops on EOF, on a broken pipe, or when cancelled.
fn spawn_ipc_reader(
    address: PathBuf,
    sender: mpsc::SyncSender<IpcMessage>,
    cancel: Arc<AtomicBool>,
) -> std::io::Result<()> {
    let handle = thread::Builder::new()
        .name("jetfin-external-ipc".into())
        .spawn(move || {
            let deadline = Instant::now() + IPC_CONNECT_TIMEOUT;
            let connection = loop {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                match connect_ipc(&address) {
                    Ok(connection) => break connection,
                    Err(_) if Instant::now() < deadline => thread::sleep(IPC_RETRY_DELAY),
                    Err(_) => {
                        let _ = sender.send(IpcMessage::Closed);
                        return;
                    }
                }
            };
            let IpcConnection {
                mut reader,
                mut writer,
            } = connection;
            for command in external_player::mpv_observe_commands() {
                if writeln!(writer, "{command}").is_err() {
                    let _ = sender.send(IpcMessage::Closed);
                    return;
                }
            }
            if writer.flush().is_err() {
                let _ = sender.send(IpcMessage::Closed);
                return;
            }
            let mut lines = IpcLineBuffer::new(MAX_IPC_LINE_BYTES);
            let mut chunk = [0u8; IPC_READ_CHUNK];
            loop {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        for line in lines.feed(&chunk[..read]) {
                            let IpcLine::Text(text) = line else {
                                continue;
                            };
                            let Some(sample) =
                                sample_from_event(external_player::parse_mpv_event(&text))
                            else {
                                continue;
                            };
                            if sender.send(IpcMessage::Sample(sample)).is_err() {
                                return;
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            let _ = sender.send(IpcMessage::Closed);
        })?;
    // The reader is detached: it stops on its own when the session ends.
    drop(handle);
    Ok(())
}

/// Keep the IPC session only when its reader thread started. A failed spawn
/// drops the sender with the closure, so no sample could ever arrive and the UI
/// must not advertise progress sync.
fn ipc_progress_after_spawn(
    spawned: std::io::Result<()>,
    receiver: mpsc::Receiver<IpcMessage>,
    cancel: Arc<AtomicBool>,
    address: PathBuf,
) -> Option<IpcProgress> {
    spawned.ok()?;
    #[cfg(not(unix))]
    let _ = address;
    Some(IpcProgress {
        receiver,
        cancel,
        #[cfg(unix)]
        address,
    })
}

/// One running external player plus its report session.
pub(crate) struct ExternalPlayback {
    generation: u64,
    child: Option<Child>,
    relay: Option<RelayHandle>,
    ipc: Option<IpcProgress>,
    report: Option<ExternalReport>,
    label: &'static str,
    finished: bool,
}

impl ExternalPlayback {
    /// Start the configured player. `metadata` is present only when session
    /// reporting is enabled; without it the player still launches.
    pub(crate) fn launch(
        settings: &PlaybackSettings,
        url: &str,
        resume_ticks: Option<i64>,
        metadata: Option<PlaybackReportMetadata>,
        session_generation: u64,
    ) -> Result<Self, ExternalPlayerError> {
        let kind = player_kind(settings.external_player_kind);
        let takes_mpv_options = settings.external_player_takes_mpv_options;
        let platform = host_platform();
        let ipc_address = match external_player::ipc_support_with_options(kind, takes_mpv_options) {
            IpcSupport::MpvJson => Some(external_player::ipc_address(
                platform,
                std::process::id(),
                next_nonce(),
                &std::env::temp_dir(),
            )?),
            IpcSupport::Unsupported => None,
        };
        let path = std::env::var_os("PATH");
        let locations = known_install_locations(kind);
        let search = ExecutableSearch {
            path: path.as_deref(),
            extra_candidates: &locations,
            windows: cfg!(windows),
        };
        let program = external_player::resolve_executable(
            kind,
            settings.external_player_path.as_deref(),
            &search,
            |candidate| candidate.exists(),
            |candidate| candidate.is_file(),
        )?;
        let arguments = external_player::launch_arguments_with_options(
            kind,
            platform,
            url,
            resume_ticks,
            ipc_address.as_deref(),
            takes_mpv_options,
        )?;
        let mut command = Command::new(&program);
        configure_player_environment(&mut command, kind, resume_ticks, ipc_address.as_deref());
        let child = command
            .args(&arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| ExternalPlayerError::SpawnFailed)?;
        let (ipc, report) = match (ipc_address, metadata) {
            (Some(address), Some(metadata)) => {
                let (sender, receiver) = mpsc::sync_channel(IPC_QUEUE_CAPACITY);
                let cancel = Arc::new(AtomicBool::new(false));
                let spawned = spawn_ipc_reader(address.clone(), sender, Arc::clone(&cancel));
                let ipc = ipc_progress_after_spawn(spawned, receiver, cancel, address);
                // Without the reader thread no sample can arrive: keep the
                // player running but stop advertising progress support.
                let report = if ipc.is_some() {
                    ExternalReport::new(metadata, session_generation, REPORT_CADENCE, resume_ticks)
                        .ok()
                } else {
                    None
                };
                (ipc, report)
            }
            _ => (None, None),
        };
        Ok(Self {
            generation: session_generation,
            child: Some(child),
            relay: None,
            ipc,
            report,
            label: match kind {
                PlayerKind::Mpv => "MPV",
                PlayerKind::Vlc => "VLC",
                PlayerKind::MpcHc => "MPC-HC",
                PlayerKind::MpcBe => "MPC-BE",
                PlayerKind::PotPlayer => "PotPlayer",
                PlayerKind::MpvNet => "mpv.net",
                PlayerKind::Iina => "IINA",
                PlayerKind::Celluloid => "Celluloid",
                PlayerKind::Haruna => "Haruna",
                PlayerKind::SmPlayer => "SMPlayer",
                PlayerKind::Custom => "the custom player",
            },
            finished: false,
        })
    }

    /// Keep the loopback relay alive exactly as long as the player runs.
    pub(crate) fn attach_relay(&mut self, relay: RelayHandle) {
        self.relay = Some(relay);
    }

    pub(crate) fn label(&self) -> &'static str {
        self.label
    }

    /// Whether position/completion reports can arrive for this player.
    pub(crate) fn progress_supported(&self) -> bool {
        self.report.is_some()
    }

    /// Consume the IPC stop once, before network delivery can be delayed or retried.
    pub(crate) fn record_stop(
        &self,
        actions: &[PlaybackReportAction],
        app: &mut jellyfin_egui_client::KattriApp,
    ) {
        for action in actions {
            if let PlaybackReportAction::Stopped(stop) = action && !stop.failed {
                app.record_video_stop(self.generation, stop.position_ticks.map(|t| t.as_ticks()), false);
            }
        }
    }

    pub(crate) fn running(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|child| child.try_wait().is_ok_and(|status| status.is_none()))
    }

    /// Drain IPC samples into report inputs. Never blocks the UI thread.
    pub(crate) fn poll(&mut self, now: Duration) -> Vec<PlaybackReportAction> {
        let mut samples = Vec::new();
        if let Some(ipc) = self.ipc.as_mut() {
            for _ in 0..IPC_QUEUE_CAPACITY {
                match ipc.receiver.try_recv() {
                    Ok(IpcMessage::Sample(sample)) => samples.push(sample),
                    Ok(IpcMessage::Closed) | Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
        }
        let mut actions = Vec::new();
        if let Some(report) = self.report.as_mut() {
            for sample in samples {
                actions.extend(report.observe(now, sample));
            }
        }
        actions
    }

    /// Close the session once and return its final report inputs.
    pub(crate) fn finish(&mut self, now: Duration, reason: EndReason) -> Vec<PlaybackReportAction> {
        if self.finished {
            return Vec::new();
        }
        let mut actions = self.poll(now);
        if let Some(report) = self.report.as_mut() {
            actions.extend(report.finish(now, reason));
        }
        self.finished = true;
        if let Some(ipc) = self.ipc.as_ref() {
            ipc.cancel.store(true, Ordering::Relaxed);
        }
        actions
    }

    /// User or host cancellation: report a normal stop, then end the process.
    pub(crate) fn cancel(&mut self, now: Duration) -> Vec<PlaybackReportAction> {
        let actions = self.finish(now, EndReason::Stopped);
        self.kill();
        actions
    }

    fn kill(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.kill();
            // Reap off the UI thread so a hung external player cannot stall frame rendering.
            let _ = thread::Builder::new()
                .name("jetfin-external-reaper".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
    }
}

impl Drop for ExternalPlayback {
    fn drop(&mut self) {
        self.kill();
        self.ipc.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{OsStr, OsString};

    #[test]
    fn player_fallbacks_are_specific_to_the_selected_program() {
        for kind in [PlayerKind::Mpv, PlayerKind::Vlc, PlayerKind::Custom] {
            for path in known_install_locations(kind) {
                assert_eq!(kind, PlayerKind::Vlc);
                assert!(matches!(
                    path.file_name().and_then(|name| name.to_str()),
                    Some("vlc.exe" | "VLC")
                ));
            }
        }
    }

    fn test_address(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "jetfin-ipc-test-{}-{name}.sock",
            std::process::id()
        ))
    }

    #[test]
    fn a_failed_ipc_reader_start_keeps_no_progress_session() {
        let (_sender, receiver) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = ipc_progress_after_spawn(
            Err(std::io::Error::other("thread limit reached")),
            receiver,
            cancel,
            test_address("failed"),
        );
        assert!(progress.is_none());
    }

    #[test]
    fn a_started_ipc_reader_keeps_its_session() {
        let (_sender, receiver) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = ipc_progress_after_spawn(Ok(()), receiver, cancel, test_address("started"));
        assert!(progress.is_some());
    }

    fn playback_settings(kind: ExternalPlayerKind, takes_mpv_options: bool) -> PlaybackSettings {
        PlaybackSettings {
            external_player: true,
            external_player_kind: kind,
            external_player_takes_mpv_options: takes_mpv_options,
            ..PlaybackSettings::default()
        }
    }

    #[test]
    fn player_environment_excludes_validation_credentials_and_stale_script_hints() {
        for kind in [PlayerKind::Custom, PlayerKind::Mpv, PlayerKind::Vlc] {
            let mut command = Command::new("fixture");
            configure_player_environment(&mut command, kind, None, None);
            let vars = command
                .get_envs()
                .collect::<std::collections::BTreeMap<_, _>>();
            for key in [
                "KATTRI_DEBUG_PASSWORD",
                "KATTRI_DEBUG_USER",
                "KATTRI_DEBUG_URL",
                "JELLYFIN_TEST_PASSWORD",
                "JELLYFIN_TEST_USER",
                "JELLYFIN_TEST_URL",
                "JETFIN_START_SECONDS",
                "JETFIN_IPC_SERVER",
            ] {
                assert_eq!(vars.get(OsStr::new(key)), Some(&None), "{key}");
            }
        }
        let mut command = Command::new("fixture");
        configure_player_environment(&mut command, PlayerKind::Custom, Some(42_000_000), None);
        let vars = command
            .get_envs()
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(
            vars[OsStr::new("JETFIN_START_SECONDS")],
            Some(OsStr::new("4.2"))
        );
        assert_eq!(vars[OsStr::new("JETFIN_IPC_SERVER")], None);
    }

    #[test]
    fn custom_mpv_options_setting_enables_ipc_and_mpv_argv() {
        let settings = playback_settings(ExternalPlayerKind::Custom, true);
        let kind = player_kind(settings.external_player_kind);
        assert_eq!(
            external_player::ipc_support_with_options(
                kind,
                settings.external_player_takes_mpv_options
            ),
            IpcSupport::MpvJson
        );
        let ipc = Path::new(r"\\.\pipe\jetfin-mpv-test");
        let arguments = external_player::launch_arguments_with_options(
            kind,
            host_platform(),
            "http://127.0.0.1:1/r/token",
            Some(42_000_000),
            Some(ipc),
            settings.external_player_takes_mpv_options,
        )
        .expect("arguments");
        assert!(arguments.iter().any(|arg| arg == "--force-window=yes"));
        assert!(arguments.iter().any(|arg| arg == "--start=4.200"));
        assert!(arguments.iter().any(|arg| arg == "--"));
        assert!(
            arguments
                .iter()
                .any(|arg| { arg.to_string_lossy().starts_with("--input-ipc-server=") })
        );
        assert_eq!(
            arguments.last().map(|arg| arg.as_os_str()),
            Some(OsStr::new("http://127.0.0.1:1/r/token"))
        );
    }

    #[test]
    fn custom_without_mpv_options_keeps_ipc_off_and_uses_env_hints() {
        let settings = playback_settings(ExternalPlayerKind::Custom, false);
        let kind = player_kind(settings.external_player_kind);
        assert_eq!(
            external_player::ipc_support_with_options(
                kind,
                settings.external_player_takes_mpv_options
            ),
            IpcSupport::Unsupported
        );
        let arguments = external_player::launch_arguments_with_options(
            kind,
            host_platform(),
            "http://127.0.0.1:1/r/token",
            Some(42_000_000),
            None,
            settings.external_player_takes_mpv_options,
        )
        .expect("arguments");
        assert_eq!(arguments, [OsString::from("http://127.0.0.1:1/r/token")]);
        let environment = custom_player_environment(kind, Some(42_000_000), None);
        assert_eq!(
            environment,
            [("JETFIN_START_SECONDS", OsString::from("4.2"))]
        );
        let ipc = Path::new(r"\\.\pipe\jetfin-mpv-test");
        let with_ipc = custom_player_environment(kind, Some(42_000_000), Some(ipc));
        assert_eq!(
            with_ipc,
            [
                ("JETFIN_START_SECONDS", OsString::from("4.2")),
                (
                    "JETFIN_IPC_SERVER",
                    OsString::from(r"\\.\pipe\jetfin-mpv-test")
                ),
            ]
        );
        for (key, value) in &with_ipc {
            let text = value.to_string_lossy();
            assert!(!text.contains("http"), "{key} leaked a URL");
            assert!(!text.contains("token"), "{key} leaked a token");
        }
    }

    #[test]
    fn built_in_players_receive_no_custom_env_hints() {
        for kind in [PlayerKind::Mpv, PlayerKind::Vlc] {
            let ipc = Path::new(r"\\.\pipe\jetfin-mpv-test");
            assert!(custom_player_environment(kind, Some(42_000_000), Some(ipc)).is_empty());
        }
    }
}
