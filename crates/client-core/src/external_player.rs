//! External desktop player policy: executable choice, safe argv, mpv IPC parsing.
//!
//! This module is deliberately self-contained (std only) so it can be tested
//! without the rest of the crate. It never sees or stores a Jellyfin token or
//! server URL: the only URL it handles is the loopback relay capability URL
//! passed to the local player, and no error or `Debug` output carries it.
//!
//! The relay URL is a bearer capability. Callers must treat it like a secret:
//! pass it as one argv entry, never through a shell, and never log it.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};

/// Longest single IPC line kept in memory. mpv messages are small; a stuck
/// stream without a newline must not grow the buffer without bound.
pub const MAX_IPC_LINE_BYTES: usize = 64 * 1024;

/// Maximum JSON nesting accepted from the IPC stream.
const MAX_JSON_DEPTH: usize = 16;

/// Jellyfin ticks per second (100-nanosecond units).
const TICKS_PER_SECOND: f64 = 10_000_000.0;

/// Fraction of the runtime after which a stop counts as completion.
const NEAR_END_NUMERATOR: i64 = 9;
const NEAR_END_DENOMINATOR: i64 = 10;

/// Which desktop program the external-player handoff starts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlayerKind {
    Mpv,
    Vlc,
    MpcHc,
    MpcBe,
    PotPlayer,
    MpvNet,
    Iina,
    Celluloid,
    Haruna,
    SmPlayer,
    Custom,
}

impl PlayerKind {
    /// `Mpv` exposes a JSON IPC socket; the others are launched without it.
    pub const fn ipc_support(self) -> IpcSupport {
        ipc_support_with_options(self, false)
    }

    /// Resume flag understood by the player, when it is known.
    pub const fn resume_flag(self) -> Option<&'static str> {
        match self {
            Self::Mpv => Some("--start"),
            Self::Vlc => Some("--start-time"),
            Self::MpcHc
            | Self::MpcBe
            | Self::PotPlayer
            | Self::MpvNet
            | Self::Iina
            | Self::Celluloid
            | Self::Haruna
            | Self::SmPlayer
            | Self::Custom => None,
        }
    }
}

/// Whether a player can report its position over IPC.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IpcSupport {
    MpvJson,
    Unsupported,
}

/// IPC support for a player, including a custom executable that opted into mpv options.
///
/// Only `Mpv` and a `Custom` player explicitly configured to accept mpv options get the JSON
/// IPC channel. VLC never does, and a custom script without the opt-in keeps its plain argv.
pub const fn ipc_support_with_options(kind: PlayerKind, takes_mpv_options: bool) -> IpcSupport {
    match kind {
        PlayerKind::Mpv => IpcSupport::MpvJson,
        PlayerKind::Custom if takes_mpv_options => IpcSupport::MpvJson,
        PlayerKind::MpcHc
        | PlayerKind::MpcBe
        | PlayerKind::PotPlayer
        | PlayerKind::MpvNet
        | PlayerKind::Iina
        | PlayerKind::Celluloid
        | PlayerKind::Haruna
        | PlayerKind::SmPlayer
        | PlayerKind::Vlc
        | PlayerKind::Custom => IpcSupport::Unsupported,
    }
}

/// Platform whose path and player conventions apply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostPlatform {
    Windows,
    MacOs,
    Linux,
}

/// Typed failures that never carry a URL, credential or raw player output.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalPlayerError {
    CustomPathRequired,
    CustomPathNotAbsolute,
    CustomPathNotFound,
    CustomPathNotAFile,
    ExecutableNotFound,
    InvalidRelayUrl,
    InvalidIpcAddress,
    SpawnFailed,
}

impl fmt::Display for ExternalPlayerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::CustomPathRequired => "Choose the external player executable.",
            Self::CustomPathNotAbsolute => {
                "The external player path must be an absolute file path."
            }
            Self::CustomPathNotFound => "The external player executable was not found.",
            Self::CustomPathNotAFile => "The external player path is not a file.",
            Self::ExecutableNotFound => "The external player executable was not found.",
            Self::InvalidRelayUrl => "The playback handoff address is not a loopback relay URL.",
            Self::InvalidIpcAddress => "A local progress channel could not be named.",
            Self::SpawnFailed => "The external player could not be started.",
        };
        formatter.write_str(text)
    }
}

impl std::error::Error for ExternalPlayerError {}

/// Inputs for executable lookup, kept explicit so the search is testable.
pub struct ExecutableSearch<'a> {
    /// The process `PATH` value.
    pub path: Option<&'a OsStr>,
    /// Platform-specific known install locations, tried after `PATH`.
    pub extra_candidates: &'a [PathBuf],
    /// Whether the platform appends `.exe` to bare player names.
    pub windows: bool,
}

/// The bare executable name for a player on this platform.
pub fn executable_name(kind: PlayerKind, windows: bool) -> &'static str {
    let name = match kind {
        PlayerKind::Mpv => "mpv",
        PlayerKind::Vlc => "vlc",
        PlayerKind::MpcHc => "mpc-hc64.exe",
        PlayerKind::MpcBe => "mpc-be64.exe",
        PlayerKind::PotPlayer => "PotPlayerMini64.exe",
        PlayerKind::MpvNet => "mpvnet.exe",
        PlayerKind::Iina => "iina-cli",
        PlayerKind::Celluloid => "celluloid",
        PlayerKind::Haruna => "haruna",
        PlayerKind::SmPlayer => "smplayer",
        PlayerKind::Custom => "player",
    };
    if windows {
        match kind {
            PlayerKind::Mpv => "mpv.exe",
            PlayerKind::Vlc => "vlc.exe",
            PlayerKind::Custom => "player.exe",
            _ => name,
        }
    } else {
        name
    }
}

/// Validate a user-typed custom executable.
///
/// A relative path is refused because the process working directory is not a
/// stable place to look for a program. Existence checks are injected so the
/// policy stays pure.
pub fn validate_custom_executable(
    path: &Path,
    exists: impl Fn(&Path) -> bool,
    is_file: impl Fn(&Path) -> bool,
) -> Result<(), ExternalPlayerError> {
    if path.as_os_str().is_empty() {
        return Err(ExternalPlayerError::CustomPathRequired);
    }
    if !path.is_absolute() {
        return Err(ExternalPlayerError::CustomPathNotAbsolute);
    }
    if !exists(path) {
        return Err(ExternalPlayerError::CustomPathNotFound);
    }
    if !is_file(path) {
        return Err(ExternalPlayerError::CustomPathNotAFile);
    }
    Ok(())
}

/// Resolve the program to start.
///
/// `Custom` uses only the configured path: a missing custom executable is an
/// error, never a silent fallback to mpv or VLC. `Mpv`/`Vlc` search absolute
/// `PATH` entries first, then the platform candidates.
pub fn resolve_executable(
    kind: PlayerKind,
    custom_path: Option<&Path>,
    search: &ExecutableSearch<'_>,
    exists: impl Fn(&Path) -> bool,
    is_file: impl Fn(&Path) -> bool,
) -> Result<PathBuf, ExternalPlayerError> {
    if kind == PlayerKind::Custom {
        let path = custom_path.ok_or(ExternalPlayerError::CustomPathRequired)?;
        validate_custom_executable(path, exists, is_file)?;
        return Ok(path.to_path_buf());
    }

    let name = executable_name(kind, search.windows);
    if let Some(path) = search.path {
        for directory in std::env::split_paths(path) {
            // A relative PATH entry resolves against the working directory,
            // which an attacker or a launcher can change.
            if !directory.is_absolute() {
                continue;
            }
            let candidate = directory.join(name);
            if is_file(&candidate) {
                return Ok(candidate);
            }
        }
    }
    for candidate in search.extra_candidates {
        if candidate.is_absolute() && is_file(candidate) {
            return Ok(candidate.clone());
        }
    }
    Err(ExternalPlayerError::ExecutableNotFound)
}

/// Length cap for the relay URL argv entry.
const MAX_RELAY_URL_BYTES: usize = 8 * 1024;

/// Accept only a plain-HTTP loopback relay URL.
///
/// The relay is a local capability endpoint. Refusing anything else keeps a
/// misconfigured or tampered URL from turning the external handoff into a
/// remote request, and refuses control characters that could split argv.
pub fn validate_relay_url(url: &str) -> Result<(), ExternalPlayerError> {
    if url.len() > MAX_RELAY_URL_BYTES
        || !url.is_ascii()
        || url
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
    {
        return Err(ExternalPlayerError::InvalidRelayUrl);
    }
    let Some(rest) = url.strip_prefix("http://") else {
        return Err(ExternalPlayerError::InvalidRelayUrl);
    };
    let authority = rest.split('/').next().unwrap_or_default();
    // A bracketed IPv6 literal contains colons of its own; only a colon after
    // the closing bracket can start the port.
    let (host, port) = match authority.rfind(']') {
        Some(end) => {
            let (host, tail) = authority.split_at(end + 1);
            match tail.strip_prefix(':') {
                Some(port) => (host, Some(port)),
                None if tail.is_empty() => (host, None),
                None => (authority, None),
            }
        }
        None => match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        },
    };
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    // A present port must be a real `u16`: `99999` names an address the OS
    // cannot connect to, and an empty port after the colon is malformed.
    let port_ok = port.is_none_or(|port| port.parse::<u16>().is_ok());
    if loopback && port_ok && !rest.is_empty() {
        Ok(())
    } else {
        Err(ExternalPlayerError::InvalidRelayUrl)
    }
}

/// Resume position in seconds, or `None` for the start.
///
/// Only a positive, finite tick count is forwarded. The result is formatted
/// with three decimals so it cannot contain anything but digits and a dot.
pub fn resume_seconds(ticks: Option<i64>) -> Option<f64> {
    let ticks = ticks.filter(|ticks| *ticks > 0)?;
    let seconds = ticks as f64 / TICKS_PER_SECOND;
    seconds.is_finite().then_some(seconds)
}

/// Build the argv entries that follow the program path.
///
/// The relay URL is always the last entry and exactly one `OsString`. Known
/// players get a `--` terminator so a URL can never be read as an option.
/// Unknown custom players get the URL alone: they have no documented option
/// grammar, and the URL is validated to start with `http://`.
pub fn launch_arguments(
    kind: PlayerKind,
    platform: HostPlatform,
    url: &str,
    resume_ticks: Option<i64>,
    ipc: Option<&Path>,
) -> Result<Vec<OsString>, ExternalPlayerError> {
    launch_arguments_with_options(kind, platform, url, resume_ticks, ipc, false)
}

/// Build the argv entries with an explicit opt-in for mpv options.
///
/// A custom executable with `takes_mpv_options` set receives the same mpv-compatible options
/// as `Mpv` itself, including `--force-window=yes`, the IPC server, the resume position and a
/// `--` terminator before the relay URL. All other custom players keep the URL-only argv.
pub fn launch_arguments_with_options(
    kind: PlayerKind,
    platform: HostPlatform,
    url: &str,
    resume_ticks: Option<i64>,
    ipc: Option<&Path>,
    takes_mpv_options: bool,
) -> Result<Vec<OsString>, ExternalPlayerError> {
    validate_relay_url(url)?;
    let mut arguments: Vec<OsString> = Vec::new();
    let mpv_options = kind == PlayerKind::Mpv || (kind == PlayerKind::Custom && takes_mpv_options);
    if mpv_options {
        arguments.push("--no-config".into());
        arguments.push("--no-terminal".into());
        arguments.push("--force-window=yes".into());
        if let Some(ipc) = ipc {
            let mut argument = OsString::from("--input-ipc-server=");
            argument.push(ipc.as_os_str());
            arguments.push(argument);
        }
    } else if kind == PlayerKind::Vlc {
        arguments.push("--ignore-config".into());
        arguments.push("--no-one-instance".into());
        arguments.push("--play-and-exit".into());
        arguments.push("--no-media-library".into());
        arguments.push("--no-metadata-network-access".into());
        if matches!(platform, HostPlatform::Windows | HostPlatform::Linux) {
            arguments.push("--intf=qt".into());
            arguments.push("--no-qt-privacy-ask".into());
        }
    }
    if mpv_options {
        if let Some(seconds) = resume_seconds(resume_ticks) {
            arguments.push(format!("--start={seconds:.3}").into());
        }
    } else if let (Some(flag), Some(seconds)) = (kind.resume_flag(), resume_seconds(resume_ticks)) {
        arguments.push(format!("{flag}={seconds:.3}").into());
    }
    if mpv_options || kind == PlayerKind::Vlc {
        arguments.push("--".into());
    }
    arguments.push(url.into());
    Ok(arguments)
}

/// Format resume ticks as a clean decimal number of seconds.
///
/// Whole seconds have no decimal point and fractional seconds never keep trailing zeros.
/// Only ASCII digits and at most one dot are produced.
fn custom_player_start_seconds(ticks: u64) -> String {
    const TICKS_PER_SECOND_U64: u64 = 10_000_000;
    let whole = ticks / TICKS_PER_SECOND_U64;
    let fraction = ticks % TICKS_PER_SECOND_U64;
    if fraction == 0 {
        return whole.to_string();
    }
    let mut digits = format!("{fraction:07}");
    while digits.ends_with('0') {
        digits.pop();
    }
    format!("{whole}.{digits}")
}

/// Environment hints for a custom player script.
///
/// The returned entries carry only the resume offset and the local IPC address. They never
/// include a Jellyfin token, server URL or the relay capability URL.
pub fn custom_player_env(
    resume_ticks: Option<u64>,
    ipc_address: Option<&OsStr>,
) -> Vec<(&'static str, OsString)> {
    let mut environment = Vec::new();
    if let Some(ticks) = resume_ticks {
        environment.push((
            "JETFIN_START_SECONDS",
            OsString::from(custom_player_start_seconds(ticks)),
        ));
    }
    if let Some(address) = ipc_address {
        environment.push(("JETFIN_IPC_SERVER", address.to_os_string()));
    }
    environment
}

/// Name the local progress channel for one external session.
///
/// The name contains only the process id and a caller-supplied nonce; it never
/// carries the relay URL or a credential.
pub fn ipc_address(
    platform: HostPlatform,
    process_id: u32,
    nonce: u128,
    temp_dir: &Path,
) -> Result<PathBuf, ExternalPlayerError> {
    match platform {
        HostPlatform::Windows => Ok(PathBuf::from(format!(
            r"\\.\pipe\jetfin-mpv-{process_id}-{nonce:032x}"
        ))),
        HostPlatform::MacOs | HostPlatform::Linux => {
            if temp_dir.as_os_str().is_empty() || !temp_dir.is_absolute() {
                return Err(ExternalPlayerError::InvalidIpcAddress);
            }
            Ok(temp_dir.join(format!("jetfin-mpv-{process_id}-{nonce:032x}.sock")))
        }
    }
}

/// mpv IPC commands that subscribe to the properties progress sync needs.
///
/// These are constants: no item id, URL or token is ever written to the IPC
/// channel.
pub fn mpv_observe_commands() -> [&'static str; 4] {
    [
        r#"{"command":["observe_property",1,"time-pos"]}"#,
        r#"{"command":["observe_property",2,"pause"]}"#,
        r#"{"command":["observe_property",3,"duration"]}"#,
        r#"{"command":["observe_property",4,"eof-reached"]}"#,
    ]
}

/// One framed IPC line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IpcLine {
    Text(String),
    InvalidUtf8,
    TooLong,
}

/// Bounded newline framer for the IPC stream.
#[derive(Debug)]
pub struct IpcLineBuffer {
    buffer: Vec<u8>,
    max: usize,
    discarding: bool,
}

impl IpcLineBuffer {
    pub fn new(max: usize) -> Self {
        Self {
            buffer: Vec::new(),
            max: max.max(1),
            discarding: false,
        }
    }

    /// Consume bytes and return every complete line. A line longer than the
    /// cap yields one [`IpcLine::TooLong`] and is dropped up to its newline.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<IpcLine> {
        let mut lines = Vec::new();
        for &byte in bytes {
            if byte == b'\n' {
                if self.discarding {
                    self.discarding = false;
                    self.buffer.clear();
                    continue;
                }
                let mut line = std::mem::take(&mut self.buffer);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.is_empty() {
                    continue;
                }
                lines.push(match String::from_utf8(line) {
                    Ok(text) => IpcLine::Text(text),
                    Err(_) => IpcLine::InvalidUtf8,
                });
                continue;
            }
            if self.discarding {
                continue;
            }
            if self.buffer.len() >= self.max {
                self.buffer.clear();
                self.discarding = true;
                lines.push(IpcLine::TooLong);
                continue;
            }
            self.buffer.push(byte);
        }
        lines
    }
}

/// Minimal strict JSON value used to read mpv IPC messages.
#[derive(Clone, Debug, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    fn field(&self, key: &str) -> Option<&JsonValue> {
        let Self::Object(members) = self else {
            return None;
        };
        members
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(value) => Some(*value),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }
}

fn parse_json(text: &str) -> Option<JsonValue> {
    let mut parser = JsonParser {
        bytes: text.as_bytes(),
        pos: 0,
    };
    let value = parser.value(0)?;
    parser.skip_whitespace();
    (parser.pos == parser.bytes.len()).then_some(value)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl JsonParser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        Some(byte)
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        (self.bump()? == byte).then_some(())
    }

    fn literal(&mut self, word: &[u8]) -> Option<()> {
        let end = self.pos.checked_add(word.len())?;
        (self.bytes.get(self.pos..end)? == word).then(|| self.pos = end)
    }

    fn value(&mut self, depth: usize) -> Option<JsonValue> {
        if depth > MAX_JSON_DEPTH {
            return None;
        }
        self.skip_whitespace();
        match self.peek()? {
            b'{' => self.object(depth + 1),
            b'[' => self.array(depth + 1),
            b'"' => self.string().map(JsonValue::String),
            b't' => self.literal(b"true").map(|()| JsonValue::Bool(true)),
            b'f' => self.literal(b"false").map(|()| JsonValue::Bool(false)),
            b'n' => self.literal(b"null").map(|()| JsonValue::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn object(&mut self, depth: usize) -> Option<JsonValue> {
        self.expect(b'{')?;
        let mut members = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(JsonValue::Object(members));
        }
        loop {
            self.skip_whitespace();
            let key = self.string()?;
            self.skip_whitespace();
            self.expect(b':')?;
            let value = self.value(depth)?;
            members.push((key, value));
            self.skip_whitespace();
            match self.bump()? {
                b',' => {}
                b'}' => return Some(JsonValue::Object(members)),
                _ => return None,
            }
        }
    }

    fn array(&mut self, depth: usize) -> Option<JsonValue> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(JsonValue::Array(items));
        }
        loop {
            items.push(self.value(depth)?);
            self.skip_whitespace();
            match self.bump()? {
                b',' => {}
                b']' => return Some(JsonValue::Array(items)),
                _ => return None,
            }
        }
    }

    fn number(&mut self) -> Option<JsonValue> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let text = std::str::from_utf8(self.bytes.get(start..self.pos)?).ok()?;
        text.parse::<f64>().ok().map(JsonValue::Number)
    }

    fn string(&mut self) -> Option<String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            match self.bump()? {
                b'"' => return Some(out),
                b'\\' => match self.bump()? {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let first = self.hex4()?;
                        let code = if (0xD800..0xDC00).contains(&first) {
                            self.expect(b'\\')?;
                            self.expect(b'u')?;
                            let second = self.hex4()?;
                            if !(0xDC00..0xE000).contains(&second) {
                                return None;
                            }
                            0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
                        } else {
                            first
                        };
                        out.push(char::from_u32(code)?);
                    }
                    _ => return None,
                },
                byte if byte < 0x80 => out.push(byte as char),
                byte => {
                    // Re-read the whole UTF-8 sequence from the input.
                    let start = self.pos - 1;
                    let width = match byte {
                        0xC0..=0xDF => 2,
                        0xE0..=0xEF => 3,
                        0xF0..=0xF7 => 4,
                        _ => return None,
                    };
                    let end = start.checked_add(width)?;
                    let text = std::str::from_utf8(self.bytes.get(start..end)?).ok()?;
                    out.push_str(text);
                    self.pos = end;
                }
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let mut value = 0u32;
        for _ in 0..4 {
            let digit = self.bump()?;
            value = value * 16
                + match digit {
                    b'0'..=b'9' => u32::from(digit - b'0'),
                    b'a'..=b'f' => u32::from(digit - b'a') + 10,
                    b'A'..=b'F' => u32::from(digit - b'A') + 10,
                    _ => return None,
                };
        }
        Some(value)
    }
}

/// Why an external player stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndReason {
    /// Reached the end of the media.
    Completed,
    /// Closed by the user or the app.
    Stopped,
    /// Exited on an error.
    Failed,
}

/// One message from the mpv JSON IPC stream.
#[derive(Clone, Debug, PartialEq)]
pub enum MpvIpcEvent {
    Position(f64),
    Paused(bool),
    Duration(f64),
    EofReached(bool),
    FileLoaded,
    EndFile(EndReason),
    Shutdown,
    Ignored,
}

/// Parse one mpv IPC message. Unknown messages and command replies are
/// [`MpvIpcEvent::Ignored`]; the raw line is never retained.
pub fn parse_mpv_event(line: &str) -> MpvIpcEvent {
    if line.len() > MAX_IPC_LINE_BYTES {
        return MpvIpcEvent::Ignored;
    }
    let Some(message) = parse_json(line) else {
        return MpvIpcEvent::Ignored;
    };
    let Some(event) = message.field("event").and_then(JsonValue::as_str) else {
        return MpvIpcEvent::Ignored;
    };
    match event {
        "property-change" => {
            let name = message.field("name").and_then(JsonValue::as_str);
            let data = message.field("data");
            match (name, data) {
                (Some("time-pos"), Some(data)) => data
                    .as_f64()
                    .map_or(MpvIpcEvent::Ignored, MpvIpcEvent::Position),
                (Some("pause"), Some(data)) => data
                    .as_bool()
                    .map_or(MpvIpcEvent::Ignored, MpvIpcEvent::Paused),
                (Some("duration"), Some(data)) => data
                    .as_f64()
                    .map_or(MpvIpcEvent::Ignored, MpvIpcEvent::Duration),
                (Some("eof-reached"), Some(data)) => data
                    .as_bool()
                    .map_or(MpvIpcEvent::Ignored, MpvIpcEvent::EofReached),
                _ => MpvIpcEvent::Ignored,
            }
        }
        "file-loaded" => MpvIpcEvent::FileLoaded,
        "end-file" => {
            MpvIpcEvent::EndFile(match message.field("reason").and_then(JsonValue::as_str) {
                Some("eof") => EndReason::Completed,
                Some("error") => EndReason::Failed,
                _ => EndReason::Stopped,
            })
        }
        "shutdown" => MpvIpcEvent::Shutdown,
        _ => MpvIpcEvent::Ignored,
    }
}

/// Convert a player position in seconds to Jellyfin ticks.
///
/// Negative, non-finite and overflowing values are refused instead of being
/// clamped into a wrong resume point.
pub fn seconds_to_ticks(seconds: f64) -> Option<i64> {
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    let ticks = (seconds * TICKS_PER_SECOND).round();
    (ticks <= i64::MAX as f64).then_some(ticks as i64)
}

/// One partial observation assembled from IPC events.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IpcSample {
    pub position_ticks: Option<i64>,
    pub paused: Option<bool>,
    pub duration_ticks: Option<i64>,
    pub ended: Option<EndReason>,
}

/// A change the report adapter must turn into a Jellyfin report input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackedEvent {
    Position {
        ticks: i64,
        seek: bool,
    },
    Paused(bool),
    Duration(i64),
    /// Emitted at most once per session.
    Ended {
        final_position: Option<i64>,
        failed: bool,
    },
}

/// Tracks position, pause state and runtime for one external session.
///
/// The terminal event is latched: repeated `end-file` lines, a near-end stop
/// followed by an exit, and an explicit cancel all produce exactly one stop.
#[derive(Debug)]
pub struct ExternalProgress {
    position: Option<i64>,
    duration: Option<i64>,
    paused: bool,
    ended: bool,
    /// A first sample can sit slightly before the resume point (keyframe seek);
    /// only later backwards jumps are real seeks.
    observed_position: bool,
    /// The resume point handed to the player. The seeded `position` is not an
    /// observation, so the near-end heuristic must not fire on it alone.
    initial_position: Option<i64>,
}

impl ExternalProgress {
    /// `initial_position` is the resume point handed to the player.
    pub fn new(initial_position: Option<i64>) -> Self {
        let initial_position = initial_position.filter(|ticks| *ticks >= 0);
        Self {
            position: initial_position,
            duration: None,
            paused: false,
            ended: false,
            observed_position: false,
            initial_position,
        }
    }

    pub fn position_ticks(&self) -> Option<i64> {
        self.position
    }

    pub fn duration_ticks(&self) -> Option<i64> {
        self.duration
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }

    /// Apply one IPC observation and return the resulting changes.
    pub fn apply(&mut self, sample: IpcSample) -> Vec<TrackedEvent> {
        if self.ended {
            return Vec::new();
        }
        let mut events = Vec::new();
        if let Some(duration) = sample.duration_ticks.filter(|duration| *duration > 0)
            && self.duration != Some(duration)
        {
            self.duration = Some(duration);
            events.push(TrackedEvent::Duration(duration));
        }
        if let Some(paused) = sample.paused
            && paused != self.paused
        {
            self.paused = paused;
            events.push(TrackedEvent::Paused(paused));
        }
        if let Some(position) = sample.position_ticks.filter(|position| *position >= 0) {
            let seek =
                self.observed_position && self.position.is_some_and(|previous| position < previous);
            self.position = Some(position);
            self.observed_position = true;
            events.push(TrackedEvent::Position {
                ticks: position,
                seek,
            });
        }
        if let Some(reason) = sample.ended {
            events.extend(self.finish(reason));
            return events;
        }
        if self.near_end()
            && let Some(ended) = self.finish(EndReason::Completed)
        {
            events.push(ended);
        }
        events
    }

    /// Close the session once. A completion reports the runtime so the server
    /// records the item as finished even if the player stopped slightly early.
    pub fn finish(&mut self, reason: EndReason) -> Option<TrackedEvent> {
        if self.ended {
            return None;
        }
        self.ended = true;
        let final_position = match reason {
            EndReason::Completed => self.duration.or(self.position),
            EndReason::Stopped | EndReason::Failed => self.position,
        };
        Some(TrackedEvent::Ended {
            final_position,
            failed: reason == EndReason::Failed,
        })
    }

    fn near_end(&self) -> bool {
        // Only a position observed in this session can end it: the seeded resume
        // point is not playback, and a paused player has not finished.
        if self.paused || !self.observed_position {
            return false;
        }
        let (Some(position), Some(duration)) = (self.position, self.duration) else {
            return false;
        };
        if self
            .initial_position
            .is_some_and(|initial| position <= initial)
        {
            return false;
        }
        duration > 0
            && position.saturating_mul(NEAR_END_DENOMINATOR)
                >= duration.saturating_mul(NEAR_END_NUMERATOR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search<'a>(path: Option<&'a OsStr>, extra: &'a [PathBuf]) -> ExecutableSearch<'a> {
        ExecutableSearch {
            path,
            extra_candidates: extra,
            windows: cfg!(windows),
        }
    }

    fn always(_: &Path) -> bool {
        true
    }

    fn never(_: &Path) -> bool {
        false
    }

    #[test]
    fn custom_path_validation_reports_each_failure() {
        let file = if cfg!(windows) {
            Path::new("C:/players/mpv.exe")
        } else {
            Path::new("/players/mpv")
        };
        assert_eq!(
            validate_custom_executable(Path::new(""), always, always),
            Err(ExternalPlayerError::CustomPathRequired)
        );
        assert_eq!(
            validate_custom_executable(Path::new("mpv.exe"), always, always),
            Err(ExternalPlayerError::CustomPathNotAbsolute)
        );
        assert_eq!(
            validate_custom_executable(file, never, always),
            Err(ExternalPlayerError::CustomPathNotFound)
        );
        assert_eq!(
            validate_custom_executable(file, always, never),
            Err(ExternalPlayerError::CustomPathNotAFile)
        );
        assert_eq!(validate_custom_executable(file, always, always), Ok(()));
    }

    #[test]
    fn custom_kind_never_falls_back_to_a_player_on_path() {
        let dir = if cfg!(windows) {
            Path::new("C:/tools")
        } else {
            Path::new("/tools")
        };
        let path = std::env::join_paths([dir]).unwrap();
        let resolved = resolve_executable(
            PlayerKind::Custom,
            None,
            &search(Some(&path), &[]),
            always,
            always,
        );
        assert_eq!(resolved, Err(ExternalPlayerError::CustomPathRequired));
    }

    #[test]
    fn path_search_skips_relative_entries_and_returns_the_first_file() {
        let dir = if cfg!(windows) {
            Path::new("C:/tools")
        } else {
            Path::new("/tools")
        };
        let path = std::env::join_paths([Path::new("relative"), dir]).unwrap();
        let name = executable_name(PlayerKind::Mpv, cfg!(windows));
        let resolved = resolve_executable(
            PlayerKind::Mpv,
            None,
            &search(Some(&path), &[]),
            always,
            |candidate| candidate == dir.join(name),
        );
        assert_eq!(resolved, Ok(dir.join(name)));
    }

    #[test]
    fn platform_candidates_are_tried_after_path_and_only_when_absolute() {
        let candidate = if cfg!(windows) {
            PathBuf::from("C:/Program Files/VideoLAN/VLC/vlc.exe")
        } else {
            PathBuf::from("/usr/bin/vlc")
        };
        let extra = [PathBuf::from("relative/vlc.exe"), candidate.clone()];
        let resolved =
            resolve_executable(PlayerKind::Vlc, None, &search(None, &extra), always, |p| {
                p == candidate.as_path()
            });
        assert_eq!(resolved, Ok(candidate));
    }

    #[test]
    fn missing_player_is_a_typed_error() {
        assert_eq!(
            resolve_executable(PlayerKind::Mpv, None, &search(None, &[]), always, always),
            Err(ExternalPlayerError::ExecutableNotFound)
        );
    }

    #[test]
    fn relay_url_must_be_plain_http_loopback() {
        assert_eq!(
            validate_relay_url("http://127.0.0.1:43123/r/abc/source"),
            Ok(())
        );
        assert_eq!(validate_relay_url("http://[::1]:43123/r/abc"), Ok(()));
        // The IPv6 literal keeps its own colons; a missing port is still loopback.
        assert_eq!(validate_relay_url("http://[::1]/r/abc"), Ok(()));
        assert_eq!(validate_relay_url("http://127.0.0.1:65535/r/abc"), Ok(()));
        assert_eq!(validate_relay_url("http://localhost:43123/r/abc"), Ok(()));
        for refused in [
            "https://127.0.0.1:43123/r/abc",
            "http://192.0.2.10:8096/r/abc",
            "http://127.0.0.1:43123/r/abc\r\n--x",
            "http://127.0.0.1:43123/r/abc --x",
            "file:///tmp/movie",
            "http://127.0.0.1:65536/r/abc",
            "http://127.0.0.1:999999/r/abc",
            "http://127.0.0.1:/r/abc",
            "http://[::1]:99999/r/abc",
            "http://[::1]:/r/abc",
            "http://[::1]x/r/abc",
            "",
        ] {
            assert_eq!(
                validate_relay_url(refused),
                Err(ExternalPlayerError::InvalidRelayUrl),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn desktop_presets_only_receive_the_validated_relay_argument() {
        let relay = "http://127.0.0.1:1/r/example";
        for kind in [
            PlayerKind::MpcHc,
            PlayerKind::MpcBe,
            PlayerKind::PotPlayer,
            PlayerKind::MpvNet,
            PlayerKind::Iina,
            PlayerKind::Celluloid,
            PlayerKind::Haruna,
            PlayerKind::SmPlayer,
        ] {
            for opts in [false, true] {
                for platform in [
                    HostPlatform::Windows,
                    HostPlatform::MacOs,
                    HostPlatform::Linux,
                ] {
                    assert_eq!(
                        ipc_support_with_options(kind, opts),
                        IpcSupport::Unsupported
                    );
                    let args = launch_arguments_with_options(
                        kind,
                        platform,
                        relay,
                        Some(90_000_000),
                        Some(Path::new("unused")),
                        opts,
                    )
                    .unwrap();
                    assert_eq!(args, vec![OsString::from(relay)]);
                    assert!(
                        launch_arguments(kind, platform, "https://example.invalid/", None, None)
                            .is_err()
                    );
                }
            }
        }
    }

    #[test]
    fn mpv_arguments_keep_the_url_last_and_carry_ipc_and_resume() {
        let ipc = Path::new(r"\\.\pipe\jetfin-mpv-1-2");
        let arguments = launch_arguments(
            PlayerKind::Mpv,
            HostPlatform::Windows,
            "http://127.0.0.1:1/r/token",
            Some(425_000_000),
            Some(ipc),
        )
        .unwrap();
        assert_eq!(arguments.last().unwrap(), "http://127.0.0.1:1/r/token");
        assert!(arguments.iter().any(|arg| arg == "--start=42.500"));
        assert!(arguments.iter().any(|arg| arg == "--force-window=yes"));
        assert!(arguments.iter().any(|arg| arg == "--"));
        assert!(arguments.iter().any(|arg| arg == "--no-config"));
        let ipc_argument = arguments
            .iter()
            .find(|arg| arg.to_string_lossy().starts_with("--input-ipc-server="))
            .unwrap();
        assert!(
            ipc_argument
                .to_string_lossy()
                .ends_with(r"\\.\pipe\jetfin-mpv-1-2")
        );
        assert_eq!(
            arguments
                .iter()
                .filter(|arg| *arg == "http://127.0.0.1:1/r/token")
                .count(),
            1
        );
    }

    #[test]
    fn vlc_arguments_use_their_own_resume_flag_and_platform_ui() {
        let windows = launch_arguments(
            PlayerKind::Vlc,
            HostPlatform::Windows,
            "http://127.0.0.1:1/r/t",
            Some(10_000_000),
            None,
        )
        .unwrap();
        assert!(windows.iter().any(|arg| arg == "--start-time=1.000"));
        assert!(windows.iter().any(|arg| arg == "--intf=qt"));
        let macos = launch_arguments(
            PlayerKind::Vlc,
            HostPlatform::MacOs,
            "http://127.0.0.1:1/r/t",
            None,
            None,
        )
        .unwrap();
        assert!(!macos.iter().any(|arg| arg == "--intf=qt"));
    }

    #[test]
    fn custom_player_gets_only_the_url_and_no_resume_flag() {
        let arguments = launch_arguments(
            PlayerKind::Custom,
            HostPlatform::Windows,
            "http://127.0.0.1:1/r/t",
            Some(10_000_000),
            None,
        )
        .unwrap();
        assert_eq!(arguments, [OsString::from("http://127.0.0.1:1/r/t")]);
    }

    #[test]
    fn ipc_support_with_options_extends_only_opted_in_custom_players() {
        assert_eq!(
            ipc_support_with_options(PlayerKind::Mpv, false),
            IpcSupport::MpvJson
        );
        assert_eq!(
            ipc_support_with_options(PlayerKind::Mpv, true),
            IpcSupport::MpvJson
        );
        assert_eq!(
            ipc_support_with_options(PlayerKind::Vlc, true),
            IpcSupport::Unsupported
        );
        assert_eq!(
            ipc_support_with_options(PlayerKind::Custom, false),
            IpcSupport::Unsupported
        );
        assert_eq!(
            ipc_support_with_options(PlayerKind::Custom, true),
            IpcSupport::MpvJson
        );
    }

    #[test]
    fn custom_player_with_mpv_options_matches_the_mpv_argv() {
        let ipc = Path::new(r"\\.\pipe\jetfin-mpv-1-2");
        let arguments = launch_arguments_with_options(
            PlayerKind::Custom,
            HostPlatform::Windows,
            "http://127.0.0.1:1/r/token",
            Some(425_000_000),
            Some(ipc),
            true,
        )
        .unwrap();
        assert_eq!(arguments.last().unwrap(), "http://127.0.0.1:1/r/token");
        assert!(arguments.iter().any(|arg| arg == "--force-window=yes"));
        assert!(arguments.iter().any(|arg| arg == "--no-config"));
        assert!(arguments.iter().any(|arg| arg == "--no-terminal"));
        assert!(arguments.iter().any(|arg| arg == "--start=42.500"));
        assert!(arguments.iter().any(|arg| arg == "--"));
        let ipc_argument = arguments
            .iter()
            .find(|arg| arg.to_string_lossy().starts_with("--input-ipc-server="))
            .unwrap();
        assert!(
            ipc_argument
                .to_string_lossy()
                .ends_with(r"\\.\pipe\jetfin-mpv-1-2")
        );
        assert_eq!(
            arguments
                .iter()
                .filter(|arg| *arg == "http://127.0.0.1:1/r/token")
                .count(),
            1
        );
    }

    #[test]
    fn custom_player_with_mpv_options_carries_resume_and_terminator() {
        let arguments = launch_arguments_with_options(
            PlayerKind::Custom,
            HostPlatform::Linux,
            "http://127.0.0.1:1/r/t",
            Some(42_500_000),
            None,
            true,
        )
        .unwrap();
        assert!(arguments.iter().any(|arg| arg == "--force-window=yes"));
        assert!(arguments.iter().any(|arg| arg == "--start=4.250"));
        assert!(arguments.iter().any(|arg| arg == "--"));
        assert_eq!(arguments.last().unwrap(), "http://127.0.0.1:1/r/t");
    }

    #[test]
    fn custom_player_without_mpv_options_ignores_mpv_only_directories() {
        // A custom script stored under a directory whose name mentions mpv is still plain Custom.
        let path = if cfg!(windows) {
            Path::new(r"C:\mpv\scripts\play.cmd")
        } else {
            Path::new("/opt/mpv/scripts/play.sh")
        };
        let file_name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            file_name,
            if cfg!(windows) { "play.cmd" } else { "play.sh" }
        );
        let arguments = launch_arguments_with_options(
            PlayerKind::Custom,
            HostPlatform::Windows,
            "http://127.0.0.1:1/r/t",
            Some(10_000_000),
            None,
            false,
        )
        .unwrap();
        assert_eq!(arguments, [OsString::from("http://127.0.0.1:1/r/t")]);
        assert_eq!(
            ipc_support_with_options(PlayerKind::Custom, false),
            IpcSupport::Unsupported
        );
    }

    #[test]
    fn custom_player_env_formats_resume_and_ipc_without_secrets() {
        let ipc = OsStr::new(r"\\.\pipe\jetfin-mpv-7-abc");
        let environment = custom_player_env(Some(42_500_000), Some(ipc));
        assert_eq!(
            environment,
            [
                ("JETFIN_START_SECONDS", OsString::from("4.25")),
                (
                    "JETFIN_IPC_SERVER",
                    OsString::from(r"\\.\pipe\jetfin-mpv-7-abc")
                ),
            ]
        );
        for (key, value) in &environment {
            let text = value.to_string_lossy();
            assert!(!text.contains("http"), "{key} leaked a URL");
            assert!(!text.contains("token"), "{key} leaked a token");
        }
    }

    #[test]
    fn custom_player_env_formats_whole_seconds_and_omits_missing_values() {
        assert_eq!(
            custom_player_env(Some(100_000_000), None),
            [("JETFIN_START_SECONDS", OsString::from("10"))]
        );
        assert_eq!(
            custom_player_env(Some(10_000_001), None),
            [("JETFIN_START_SECONDS", OsString::from("1.0000001"))]
        );
        assert_eq!(
            custom_player_env(None, Some(OsStr::new("ipc"))),
            [("JETFIN_IPC_SERVER", OsString::from("ipc"))]
        );
        assert!(custom_player_env(None, None).is_empty());
    }

    #[test]
    fn a_zero_or_negative_resume_adds_nothing() {
        for ticks in [None, Some(0), Some(-5)] {
            let arguments = launch_arguments(
                PlayerKind::Mpv,
                HostPlatform::Linux,
                "http://127.0.0.1:1/r/t",
                ticks,
                None,
            )
            .unwrap();
            assert!(
                !arguments
                    .iter()
                    .any(|arg| arg.to_string_lossy().starts_with("--start"))
            );
        }
    }

    #[test]
    fn ipc_addresses_are_local_and_carry_no_url() {
        let windows = ipc_address(HostPlatform::Windows, 42, 0xab, Path::new("C:/temp")).unwrap();
        assert_eq!(
            windows,
            PathBuf::from(r"\\.\pipe\jetfin-mpv-42-000000000000000000000000000000ab")
        );
        let unix = ipc_address(
            HostPlatform::Linux,
            42,
            0xab,
            Path::new(if cfg!(windows) { "C:/tmp" } else { "/tmp" }),
        )
        .unwrap();
        assert_eq!(
            unix,
            Path::new(if cfg!(windows) { "C:/tmp" } else { "/tmp" })
                .join("jetfin-mpv-42-000000000000000000000000000000ab.sock")
        );
        assert_eq!(
            ipc_address(HostPlatform::Linux, 42, 0xab, Path::new("relative")),
            Err(ExternalPlayerError::InvalidIpcAddress)
        );
        assert!(!windows.to_string_lossy().contains("http"));
        assert!(!unix.to_string_lossy().contains("http"));
    }

    #[test]
    fn line_buffer_frames_partial_crlf_and_invalid_lines() {
        let mut buffer = IpcLineBuffer::new(16);
        assert!(buffer.feed(b"{\"a\":1}").is_empty());
        assert_eq!(
            buffer.feed(b"\r\n{\"b\":2}\n"),
            [
                IpcLine::Text("{\"a\":1}".into()),
                IpcLine::Text("{\"b\":2}".into())
            ]
        );
        assert_eq!(buffer.feed(&[0xff, b'\n']), [IpcLine::InvalidUtf8]);
    }

    #[test]
    fn line_buffer_bounds_an_oversized_line_and_recovers() {
        let mut buffer = IpcLineBuffer::new(4);
        assert_eq!(buffer.feed(b"abcdef"), [IpcLine::TooLong]);
        assert!(buffer.feed(b"gh").is_empty());
        assert_eq!(buffer.feed(b"\nok\n"), [IpcLine::Text("ok".into())]);
    }

    #[test]
    fn json_reader_handles_escapes_numbers_and_nesting() {
        let value =
            parse_json(r#"{"s":"a\u00e9\n\"","n":-1.5e2,"b":true,"z":null,"a":[1,{"k":2}]}"#)
                .unwrap();
        assert_eq!(
            value.field("s").and_then(JsonValue::as_str),
            Some("a\u{e9}\n\"")
        );
        assert_eq!(value.field("n").and_then(JsonValue::as_f64), Some(-150.0));
        assert_eq!(value.field("b").and_then(JsonValue::as_bool), Some(true));
        assert!(value.field("z").is_some());
        assert!(matches!(value.field("a"), Some(JsonValue::Array(_))));
    }

    #[test]
    fn json_reader_rejects_truncated_trailing_and_deep_input() {
        assert!(parse_json("{\"a\":1").is_none());
        assert!(parse_json("{} trailing").is_none());
        let deep = format!("{}1{}", "[".repeat(64), "]".repeat(64));
        assert!(parse_json(&deep).is_none());
    }

    #[test]
    fn mpv_events_map_to_typed_samples() {
        assert_eq!(
            parse_mpv_event(r#"{"event":"property-change","name":"time-pos","data":12.5}"#),
            MpvIpcEvent::Position(12.5)
        );
        assert_eq!(
            parse_mpv_event(r#"{"event":"property-change","name":"pause","data":true}"#),
            MpvIpcEvent::Paused(true)
        );
        assert_eq!(
            parse_mpv_event(r#"{"event":"property-change","name":"duration","data":90.0}"#),
            MpvIpcEvent::Duration(90.0)
        );
        assert_eq!(
            parse_mpv_event(r#"{"event":"property-change","name":"eof-reached","data":true}"#),
            MpvIpcEvent::EofReached(true)
        );
        assert_eq!(
            parse_mpv_event(r#"{"event":"file-loaded"}"#),
            MpvIpcEvent::FileLoaded
        );
        assert_eq!(
            parse_mpv_event(r#"{"event":"end-file","reason":"eof"}"#),
            MpvIpcEvent::EndFile(EndReason::Completed)
        );
        assert_eq!(
            parse_mpv_event(r#"{"event":"end-file","reason":"error"}"#),
            MpvIpcEvent::EndFile(EndReason::Failed)
        );
        assert_eq!(
            parse_mpv_event(r#"{"event":"end-file","reason":"quit"}"#),
            MpvIpcEvent::EndFile(EndReason::Stopped)
        );
        assert_eq!(
            parse_mpv_event(r#"{"event":"shutdown"}"#),
            MpvIpcEvent::Shutdown
        );
        assert_eq!(
            parse_mpv_event(r#"{"request_id":1,"error":"success","data":1.0}"#),
            MpvIpcEvent::Ignored
        );
        assert_eq!(parse_mpv_event("not json"), MpvIpcEvent::Ignored);
    }

    #[test]
    fn observe_commands_are_constant_and_name_no_media() {
        let commands = mpv_observe_commands();
        assert_eq!(commands.len(), 4);
        for command in commands {
            assert!(command.starts_with(r#"{"command":["observe_property""#));
            assert!(!command.contains("http"));
            assert!(!command.contains("token"));
        }
    }

    #[test]
    fn seconds_to_ticks_refuses_invalid_positions() {
        assert_eq!(seconds_to_ticks(1.5), Some(15_000_000));
        assert_eq!(seconds_to_ticks(-1.0), None);
        assert_eq!(seconds_to_ticks(f64::NAN), None);
        assert_eq!(seconds_to_ticks(f64::INFINITY), None);
    }

    fn position(ticks: i64) -> IpcSample {
        IpcSample {
            position_ticks: Some(ticks),
            ..IpcSample::default()
        }
    }

    #[test]
    fn progress_reports_a_backwards_jump_as_a_seek() {
        let mut progress = ExternalProgress::new(Some(0));
        assert_eq!(
            progress.apply(position(500)),
            [TrackedEvent::Position {
                ticks: 500,
                seek: false
            }]
        );
        assert_eq!(
            progress.apply(position(100)),
            [TrackedEvent::Position {
                ticks: 100,
                seek: true
            }]
        );
    }

    #[test]
    fn a_first_sample_before_the_resume_point_is_not_a_seek() {
        let mut progress = ExternalProgress::new(Some(1_000));
        assert_eq!(
            progress.apply(position(990)),
            [TrackedEvent::Position {
                ticks: 990,
                seek: false
            }]
        );
    }

    #[test]
    fn progress_ends_once_on_a_near_end_position() {
        let mut progress = ExternalProgress::new(Some(0));
        progress.apply(IpcSample {
            duration_ticks: Some(1_000),
            ..IpcSample::default()
        });
        let events = progress.apply(position(950));
        assert_eq!(
            events,
            [
                TrackedEvent::Position {
                    ticks: 950,
                    seek: false
                },
                TrackedEvent::Ended {
                    final_position: Some(1_000),
                    failed: false
                }
            ]
        );
        assert!(progress.apply(position(960)).is_empty());
        assert_eq!(progress.finish(EndReason::Stopped), None);
    }

    #[test]
    fn resuming_near_the_end_does_not_complete_before_forward_playback() {
        let mut progress = ExternalProgress::new(Some(950));
        // mpv commonly reports duration before the first time-pos sample.
        assert_eq!(
            progress.apply(IpcSample {
                duration_ticks: Some(1_000),
                ..IpcSample::default()
            }),
            [TrackedEvent::Duration(1_000)]
        );
        assert!(!progress.is_ended());
        // A keyframe seek can land slightly before the resume point.
        assert_eq!(
            progress.apply(position(940)),
            [TrackedEvent::Position {
                ticks: 940,
                seek: false
            }]
        );
        assert!(!progress.is_ended());
        // Pausing near the end must not complete either.
        assert_eq!(
            progress.apply(IpcSample {
                position_ticks: Some(960),
                paused: Some(true),
                ..IpcSample::default()
            }),
            [
                TrackedEvent::Paused(true),
                TrackedEvent::Position {
                    ticks: 960,
                    seek: false
                }
            ]
        );
        assert!(!progress.is_ended());
        // After resuming and moving past the resume point, the near-end
        // heuristic still reports completion exactly once.
        assert_eq!(
            progress.apply(IpcSample {
                position_ticks: Some(965),
                paused: Some(false),
                ..IpcSample::default()
            }),
            [
                TrackedEvent::Paused(false),
                TrackedEvent::Position {
                    ticks: 965,
                    seek: false
                },
                TrackedEvent::Ended {
                    final_position: Some(1_000),
                    failed: false
                }
            ]
        );
        assert!(progress.apply(position(970)).is_empty());
    }

    #[test]
    fn progress_keeps_the_last_position_on_stop_and_marks_a_failure() {
        let mut progress = ExternalProgress::new(Some(100));
        progress.apply(position(700));
        assert_eq!(
            progress.finish(EndReason::Failed),
            Some(TrackedEvent::Ended {
                final_position: Some(700),
                failed: true
            })
        );
        assert_eq!(progress.finish(EndReason::Completed), None);
    }

    #[test]
    fn progress_ignores_events_after_the_terminal_one() {
        let mut progress = ExternalProgress::new(None);
        assert!(progress.finish(EndReason::Stopped).is_some());
        assert!(progress.apply(position(10)).is_empty());
        assert!(progress.is_ended());
    }
}
