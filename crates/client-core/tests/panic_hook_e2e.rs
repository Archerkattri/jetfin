// End-to-end test of the installed panic hook.
//
// The parent never prints the synthetic payload. It spawns this same binary
// as a disposable child; the child first installs a silent predecessor hook
// that only records a marker file, then installs the real crash hook, then
// panics with a synthetic token, path and URL. The parent reads the saved
// report and checks redaction, path scrubbing and frame symbolization.
//
// Run with: cargo test -p kattri-client-core --test panic_hook_e2e
//
// Environment knobs used by the rustc-only harness (all optional):
// - FM07_HOOK_ALLOW_MESSAGE_ONLY=1: accept a message-only report, for a
//   release binary without symbolized frames.
// - FM07_HOOK_EXPECT_FRAMES=1: require a non-empty frames section.
// - FM07_HOOK_DIAGNOSTICS=1: print frame/message-only counts, never content.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use kattri_client_core::crash_report::{CrashReportingSettings, install_panic_hook};

const APP_VERSION: &str = "1.0.12-fm07";
const CRATE_NAMES: &[&str] = &["kattri_client_core", "panic_hook_e2e"];

// Every value here is synthetic. None of them belongs to a real profile,
// server or file.
const SYNTHETIC_TOKEN: &str = "tok_FAKE_fm07_0123456789abcdef";
const SYNTHETIC_PATH: &str = r"C:\Users\alice\Videos\private.mkv";
const SYNTHETIC_URL: &str = "https://media.example.org/Items?api_key=KEY123";

const CHILD_DIR_ENV: &str = "FM07_HOOK_CHILD_DIR";
const CHILD_ENABLED_ENV: &str = "FM07_HOOK_CHILD_ENABLED";
const ALLOW_MESSAGE_ONLY_ENV: &str = "FM07_HOOK_ALLOW_MESSAGE_ONLY";
const EXPECT_FRAMES_ENV: &str = "FM07_HOOK_EXPECT_FRAMES";
const DIAGNOSTICS_ENV: &str = "FM07_HOOK_DIAGNOSTICS";

fn payload() -> String {
    // The path comes first: a secret assignment later on the line redacts
    // every following token, which would hide the path-scrub result.
    format!("fm07 hook probe path={SYNTHETIC_PATH} token={SYNTHETIC_TOKEN} url={SYNTHETIC_URL}")
}

fn scratch_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "kattri-fm07-hook-{tag}-{}-{nanos}",
        std::process::id()
    ))
}

/// Run this binary again, filtered to the child entry point.
fn run_child(base: &Path, enabled: bool) -> Output {
    let exe = std::env::current_exe().expect("the test binary has a path");
    Command::new(exe)
        .args(["--exact", "child_process_entry", "--nocapture"])
        .env(CHILD_DIR_ENV, base)
        .env(CHILD_ENABLED_ENV, if enabled { "1" } else { "0" })
        .output()
        .expect("the child process starts")
}

/// Child side. Does nothing during a normal run; the parent sets the env var.
fn child_entry() {
    let Ok(base) = std::env::var(CHILD_DIR_ENV) else {
        return;
    };
    let enabled = std::env::var(CHILD_ENABLED_ENV).as_deref() == Ok("1");
    let base = PathBuf::from(base);
    let crash_dir = base.join("crashes");

    // A silent predecessor proves the hook chains without printing the
    // payload. The marker file records that it ran.
    let marker = base.join("previous-hook-ran.txt");
    std::panic::set_hook(Box::new(move |_| {
        let _ = fs::write(&marker, "previous hook ran\n");
    }));
    install_panic_hook(
        crash_dir,
        CrashReportingSettings { enabled },
        APP_VERSION,
        CRATE_NAMES,
    );
    panic!("{}", payload());
}

fn assert_no_synthetic_secret(text: &str, context: &str) {
    for secret in [
        SYNTHETIC_TOKEN,
        "alice",
        "private.mkv",
        "media.example.org",
        "KEY123",
    ] {
        assert!(
            !text.contains(secret),
            "synthetic secret survived in {context}"
        );
    }
}

fn assert_symbol_only(frame: &str) {
    assert!(!frame.is_empty(), "empty frame");
    assert!(frame.len() <= 160, "frame longer than 160 characters");
    assert!(frame.contains("::"), "frame is not a namespace path");
    assert!(!frame.contains(":::"), "frame has an empty segment");
    assert!(frame.is_ascii(), "frame is not ASCII");
    for character in frame.chars() {
        assert!(
            character.is_ascii_alphanumeric() || matches!(character, '_' | ':' | '$' | '{' | '}'),
            "frame has a forbidden character"
        );
    }
    for segment in frame.split("::") {
        assert!(!segment.is_empty(), "frame has an empty segment");
        let first = segment.chars().next().unwrap_or(' ');
        assert!(
            first.is_ascii_alphabetic() || first == '_' || first == '{',
            "frame segment does not start like a symbol"
        );
    }
}

fn report_files(crash_dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(crash_dir)
        .expect("crash directory is readable")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            name.starts_with("crash-") && name.ends_with(".txt")
        })
        .collect();
    files.sort();
    files
}

fn run_disabled_scenario() {
    let base = scratch_dir("disabled");
    fs::create_dir(&base).expect("scratch directory");

    let output = run_child(&base, false);

    assert!(!output.status.success(), "the child panicked as intended");
    assert!(
        base.join("previous-hook-ran.txt").is_file(),
        "the previous hook ran"
    );
    assert!(
        !base.join("crashes").exists(),
        "no crash directory or report is created while reporting is off"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_no_synthetic_secret(&stdout, "child stdout");
    assert_no_synthetic_secret(&stderr, "child stderr");

    let _ = fs::remove_dir_all(&base);
}

fn run_enabled_scenario() {
    let base = scratch_dir("enabled");
    fs::create_dir(&base).expect("scratch directory");

    let output = run_child(&base, true);

    assert!(!output.status.success(), "the child panicked as intended");
    assert!(
        base.join("previous-hook-ran.txt").is_file(),
        "the previous hook ran"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_no_synthetic_secret(&stdout, "child stdout");
    assert_no_synthetic_secret(&stderr, "child stderr");

    let reports = report_files(&base.join("crashes"));
    assert_eq!(reports.len(), 1, "exactly one report is saved");
    let text = fs::read_to_string(&reports[0]).expect("report is readable");

    assert!(text.starts_with("Kattri crash summary\n"), "report header");
    assert!(
        text.contains(&format!("version: {APP_VERSION}\n")),
        "report version"
    );
    assert!(
        text.contains("crates: kattri_client_core, panic_hook_e2e\n"),
        "report crate names"
    );
    assert_no_synthetic_secret(&text, "saved report");

    let message = text
        .lines()
        .find(|line| line.starts_with("message: "))
        .expect("report has a message line");
    assert!(message.contains("[redacted]"), "token is redacted");
    assert!(
        message.contains("[redacted-path]"),
        "synthetic path is scrubbed"
    );

    let frames: Vec<&str> = match text.split("frames:\n").nth(1) {
        Some(section) => section
            .lines()
            .filter_map(|line| line.split_once(": ").map(|(_, frame)| frame.trim_end()))
            .collect(),
        None => Vec::new(),
    };

    if frames.is_empty() {
        assert!(
            !cfg!(debug_assertions) && std::env::var(ALLOW_MESSAGE_ONLY_ENV).as_deref() == Ok("1"),
            "a symbolized build must produce frames"
        );
        assert!(
            !text.contains("frames:"),
            "message-only fallback has no frames section"
        );
    } else {
        assert!(frames.len() <= 32, "at most 32 frames are kept");
        for frame in &frames {
            assert_symbol_only(frame);
        }
        assert!(
            frames.iter().any(|frame| frame.contains("crash_report")),
            "the hook frame is symbolized"
        );
    }

    if std::env::var_os(EXPECT_FRAMES_ENV).is_some() {
        assert!(!frames.is_empty(), "frames are expected in this build");
    }

    // Counts only: never the report text or the payload.
    if std::env::var_os(DIAGNOSTICS_ENV).is_some() {
        println!(
            "fm07-hook: frames={} message_only={} report_bytes={}",
            frames.len(),
            !text.contains("frames:"),
            text.len()
        );
    }

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn child_process_entry() {
    child_entry();
}

#[test]
fn installed_hook_writes_nothing_without_consent() {
    run_disabled_scenario();
}

#[test]
fn installed_hook_saves_a_redacted_symbolized_report_with_consent() {
    run_enabled_scenario();
}
