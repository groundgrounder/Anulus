use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_anulus");
const FORBIDDEN_BOX_CHARS: &[char] = &['│', '┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼'];

struct CliFixture {
    _tmp: tempfile::TempDir,
    config_path: PathBuf,
    zh_config_path: PathBuf,
    data_dir: PathBuf,
    home_dir: PathBuf,
}

impl CliFixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for dir in ["root", "area", "data"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let base_toml = r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[engines.demo]
program = "true"
protocol = "acp"

[profiles]
general = [{ engine = "demo" }]
"#;
        let config_path = root.join("config.toml");
        fs::write(&config_path, base_toml).unwrap();

        let zh_config_path = root.join("config_zh.toml");
        fs::write(
            &zh_config_path,
            format!("{base_toml}\n[tui]\nlanguage = \"zh\"\n"),
        )
        .unwrap();

        Self {
            _tmp: tmp,
            config_path,
            zh_config_path,
            data_dir: root.join("data"),
            home_dir: root,
        }
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.env("HOME", &self.home_dir)
            .env("ANULUS_DATA_DIR", &self.data_dir)
            .env("LC_ALL", "zh_CN.UTF-8")
            .env("LANG", "zh_CN.UTF-8");
        cmd
    }
}

fn assert_no_box_chars(text: &str, label: &str) {
    for ch in FORBIDDEN_BOX_CHARS {
        assert!(
            !text.contains(*ch),
            "{label} contained forbidden box char {ch:?}:\n{text}"
        );
    }
}

#[test]
fn tui_help_and_non_tty_guard() {
    let help = Command::new(BIN).args(["tui", "--help"]).output().unwrap();
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("--dump-frame"));
    assert!(stdout.contains("--lang"));
    assert!(stdout.contains("--theme"));

    let fixture = CliFixture::new();
    let non_tty = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.config_path)
        .arg("--standalone")
        .output()
        .unwrap();
    assert!(!non_tty.status.success());
    let stderr = String::from_utf8_lossy(&non_tty.stderr);
    assert!(stderr.contains("interactive terminal") || stderr.contains("--dump-frame"));
}

#[test]
fn dump_frame_defaults_to_english_even_under_zh_locale_and_supports_overrides() {
    let fixture = CliFixture::new();

    // Default English despite LC_ALL=zh_CN.UTF-8 LANG=zh_CN.UTF-8
    let out = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.config_path)
        .args(["--standalone", "--dump-frame", "156x42"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let en_frame = String::from_utf8(out.stdout).unwrap();
    assert!(en_frame.contains("Workspaces"), "{en_frame}");
    assert!(en_frame.contains("History"), "{en_frame}");
    assert!(en_frame.contains("Level 1"), "{en_frame}");
    assert!(!en_frame.contains("工作区"), "{en_frame}");
    assert!(!en_frame.contains("一级工作区"), "{en_frame}");
    assert_no_box_chars(&en_frame, "156x42 en");

    // --lang zh switches to Simplified Chinese
    let out_zh = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.config_path)
        .args(["--standalone", "--lang", "zh", "--dump-frame", "156x42"])
        .output()
        .unwrap();
    assert!(out_zh.status.success());
    let zh_frame = String::from_utf8(out_zh.stdout).unwrap();
    assert!(zh_frame.contains("工作区"), "{zh_frame}");
    assert!(zh_frame.contains("历史"), "{zh_frame}");
    assert!(zh_frame.contains("一级工作区"), "{zh_frame}");
    assert_no_box_chars(&zh_frame, "156x42 zh");

    // [tui].language = "zh" switches to Chinese, --lang en overrides back to English
    let out_cfg_zh = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.zh_config_path)
        .args(["--standalone", "--dump-frame", "112x38"])
        .output()
        .unwrap();
    assert!(out_cfg_zh.status.success());
    let cfg_zh = String::from_utf8(out_cfg_zh.stdout).unwrap();
    assert!(cfg_zh.contains("工作区"), "{cfg_zh}");
    assert_no_box_chars(&cfg_zh, "112x38 config zh");

    let out_override = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.zh_config_path)
        .args(["--standalone", "--lang", "en", "--dump-frame", "84x34"])
        .output()
        .unwrap();
    assert!(out_override.status.success());
    let compact_en = String::from_utf8(out_override.stdout).unwrap();
    assert!(compact_en.contains("Workspaces"), "{compact_en}");
    assert!(compact_en.contains("Alt+1"), "{compact_en}");
    assert!(compact_en.contains("Alt+2"), "{compact_en}");
    assert!(compact_en.contains("Alt+3"), "{compact_en}");
    assert_no_box_chars(&compact_en, "84x34 compact en");

    // ansi and fallback theme handling
    let out_ansi = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.config_path)
        .args(["--standalone", "--theme", "ansi", "--dump-frame", "112x38"])
        .output()
        .unwrap();
    assert!(out_ansi.status.success());
    assert!(String::from_utf8(out_ansi.stdout).unwrap().contains("ansi"));

    let out_bad_theme = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.config_path)
        .args([
            "--standalone",
            "--theme",
            "missing_theme_x.toml",
            "--dump-frame",
            "156x42",
        ])
        .output()
        .unwrap();
    assert!(out_bad_theme.status.success());
    let fallback_frame = String::from_utf8(out_bad_theme.stdout).unwrap();
    assert!(
        fallback_frame.contains("catppuccin_mocha"),
        "{fallback_frame}"
    );
    assert!(
        fallback_frame.contains("Theme fallback applied"),
        "{fallback_frame}"
    );
}

#[test]
fn pty_smoke_enters_alt_screen_without_1003_and_detaches_cleanly() {
    let fixture = CliFixture::new();
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 36,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();

    let mut cmd = CommandBuilder::new(BIN);
    cmd.args(["tui"]);
    cmd.arg(&fixture.config_path);
    cmd.arg("--standalone");
    cmd.env("HOME", &fixture.home_dir);
    cmd.env("ANULUS_DATA_DIR", &fixture.data_dir);
    cmd.env("TERM", "xterm-256color");

    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut writer = pair.master.take_writer().unwrap();

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let reader_thread = thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut captured = Vec::new();
    let start_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < start_deadline {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => {
                captured.extend_from_slice(&chunk);
                if captured
                    .windows(b"\x1b[?2026l".len())
                    .any(|w| w == b"\x1b[?2026l")
                {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    // Press 'q' to detach cleanly.
    writer.write_all(b"q").unwrap();
    writer.flush().unwrap();

    let status = child.wait().unwrap();
    let end_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end_deadline {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => captured.extend_from_slice(&chunk),
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(writer);
    let _ = reader_thread.join();

    assert!(status.success(), "PTY child exited with {status:?}");
    let output = String::from_utf8_lossy(&captured);
    assert!(output.contains("\x1b[?1049h"), "missing alt screen enter");
    assert!(
        output.contains("\x1b[?2004h"),
        "missing bracketed paste enter"
    );
    assert!(output.contains("\x1b[?2026h"), "missing DEC 2026 begin");
    assert!(output.contains("\x1b[?2026l"), "missing DEC 2026 end");
    assert!(!output.contains("\x1b[?1003h"), "must never enable ?1003h");
    assert!(
        output.contains("\x1b[?2004l"),
        "missing bracketed paste reset"
    );
    assert!(output.contains("\x1b[?1049l"), "missing alt screen exit");
}
