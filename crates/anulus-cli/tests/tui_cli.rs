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
        cmd.current_dir(env!("CARGO_MANIFEST_DIR"));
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
fn dump_frame_discovers_skills_in_target_triple_build_layout() {
    let fixture = CliFixture::new();
    let layout = fixture.home_dir.join("build-layout");
    let exe_dir = layout
        .join("target")
        .join("x86_64-unknown-linux-gnu")
        .join("release");
    fs::create_dir_all(&exe_dir).unwrap();
    let copied = exe_dir.join("anulus");
    fs::copy(BIN, &copied).unwrap();
    let skill = layout.join("workflow/skills/level2-core/SKILL.md");
    fs::create_dir_all(skill.parent().unwrap()).unwrap();
    fs::write(&skill, "# skill\n").unwrap();
    let cwd = layout.join("elsewhere/a/b/c");
    fs::create_dir_all(&cwd).unwrap();

    let out = {
        let mut attempts = 0;
        loop {
            match Command::new(&copied)
                .current_dir(&cwd)
                .env("HOME", &fixture.home_dir)
                .env("ANULUS_DATA_DIR", &fixture.data_dir)
                .env_remove("ANULUS_SKILLS")
                .env_remove("XDG_DATA_HOME")
                .env_remove("ANULUS_CONFIG")
                .arg("tui")
                .arg(&fixture.config_path)
                .args(["--standalone", "--dump-frame", "112x38"])
                .output()
            {
                Err(err)
                    if err.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 50 =>
                {
                    attempts += 1;
                    thread::sleep(Duration::from_millis(10));
                }
                result => break result.unwrap(),
            }
        }
    };
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let frame = String::from_utf8(out.stdout).unwrap();
    assert!(frame.contains("Workspaces"), "{frame}");
}

fn output_with_busy_retry(cmd: &mut Command) -> std::process::Output {
    let mut attempts = 0;
    loop {
        match cmd.output() {
            Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 50 => {
                attempts += 1;
                thread::sleep(Duration::from_millis(10));
            }
            result => return result.unwrap(),
        }
    }
}

#[test]
fn symlinked_binary_in_local_bin_discovers_app_bundle_and_share_skills() {
    use std::os::unix::fs::symlink;

    let fixture = CliFixture::new();
    let layout = fixture.home_dir.join("symlink-layout");
    let empty_work = layout.join("empty-work");
    let local_bin = layout.join("local-bin");
    fs::create_dir_all(&empty_work).unwrap();
    fs::create_dir_all(&local_bin).unwrap();

    let bundle_target = layout.join("Fake.app/Contents/Helpers/anulus");
    fs::create_dir_all(bundle_target.parent().unwrap()).unwrap();
    fs::copy(BIN, &bundle_target).unwrap();
    let bundle_skill =
        layout.join("Fake.app/Contents/Resources/workflow/skills/level2-core/SKILL.md");
    fs::create_dir_all(bundle_skill.parent().unwrap()).unwrap();
    fs::write(&bundle_skill, "# skill\n").unwrap();

    let fhs_target = layout.join("pkg/bin/anulus");
    fs::create_dir_all(fhs_target.parent().unwrap()).unwrap();
    fs::copy(BIN, &fhs_target).unwrap();
    let fhs_skill = layout.join("pkg/share/anulus/skills/level2-core/SKILL.md");
    fs::create_dir_all(fhs_skill.parent().unwrap()).unwrap();
    fs::write(&fhs_skill, "# skill\n").unwrap();

    for (label, target) in [("app-bundle", &bundle_target), ("fhs-share", &fhs_target)] {
        let link = local_bin.join("anulus");
        if link.symlink_metadata().is_ok() {
            fs::remove_file(&link).unwrap();
        }
        symlink(target, &link).unwrap();
        let mut cmd = Command::new(&link);
        cmd.current_dir(&empty_work)
            .env("HOME", &fixture.home_dir)
            .env("ANULUS_DATA_DIR", &fixture.data_dir)
            .env_remove("ANULUS_SKILLS")
            .env_remove("XDG_DATA_HOME")
            .env_remove("ANULUS_CONFIG")
            .arg("tui")
            .arg(&fixture.config_path)
            .args(["--standalone", "--dump-frame", "112x38"]);
        let out = output_with_busy_retry(&mut cmd);
        assert!(
            out.status.success(),
            "{label} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let frame = String::from_utf8(out.stdout).unwrap();
        assert!(frame.contains("Workspaces"), "{label}: {frame}");
    }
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
    cmd.cwd(env!("CARGO_MANIFEST_DIR"));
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

#[test]
fn cli_keymap_flag_and_ascii_proto_dump_frame() {
    let fixture = CliFixture::new();
    let help = Command::new(BIN).args(["tui", "--help"]).output().unwrap();
    assert!(String::from_utf8_lossy(&help.stdout).contains("--keymap"));

    let bad = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.config_path)
        .args([
            "--standalone",
            "--keymap",
            "emacs",
            "--dump-frame",
            "120x36",
        ])
        .output()
        .unwrap();
    assert!(!bad.status.success());

    let vim_dump = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.config_path)
        .args([
            "--standalone",
            "--keymap",
            "vim",
            "--proto",
            "ascii",
            "--dump-frame",
            "156x42",
        ])
        .output()
        .unwrap();
    assert!(
        vim_dump.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&vim_dump.stderr)
    );
    let frame = String::from_utf8(vim_dump.stdout).unwrap();
    assert!(frame.contains("NORMAL"), "{frame}");
    assert!(frame.contains("Inspector"), "{frame}");
    assert!(frame.contains("Quick Jump"), "{frame}");
    assert!(frame.contains("Statistics"), "{frame}");
    assert!(frame.contains("Settings"), "{frame}");
    assert_no_box_chars(&frame, "156x42 vim ascii");
}

#[test]
fn pty_external_editor_suspends_updates_file_resumes_and_reloads() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = CliFixture::new();
    let sample_file = fixture.home_dir.join("root/sample.txt");
    fs::write(&sample_file, "INITIAL_BODY\n").unwrap();

    let mock_editor = fixture.home_dir.join("mock_editor.sh");
    fs::write(
        &mock_editor,
        "#!/bin/sh\nTARGET=\"$1\"\nprintf 'EDITED_BY_MOCK\\n' >> \"$TARGET\"\n",
    )
    .unwrap();
    let mut perms = fs::metadata(&mock_editor).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&mock_editor, perms).unwrap();

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 42,
            cols: 156,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();

    let mut cmd = CommandBuilder::new(BIN);
    cmd.cwd(env!("CARGO_MANIFEST_DIR"));
    cmd.args(["tui"]);
    cmd.arg(&fixture.config_path);
    cmd.args(["--standalone", "--proto", "ascii"]);
    cmd.env("HOME", &fixture.home_dir);
    cmd.env("ANULUS_DATA_DIR", &fixture.data_dir);
    cmd.env("TERM", "xterm-256color");
    cmd.env("VISUAL", &mock_editor);
    cmd.env_remove("EDITOR");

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

    let wait_for = |needle: &[u8], buf: &mut Vec<u8>, timeout: Duration| -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if buf.windows(needle.len()).any(|w| w == needle) {
                return true;
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => buf.extend_from_slice(&chunk),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        buf.windows(needle.len()).any(|w| w == needle)
    };

    let mut captured = Vec::new();
    assert!(
        wait_for(b"\x1b[?2026l", &mut captured, Duration::from_secs(5)),
        "timed out waiting for initial frame"
    );

    // Open Quick Jump (Ctrl+P), filter sample.txt, Enter to open in Inspector.
    writer.write_all(b"\x10sample.txt\r").unwrap();
    writer.flush().unwrap();
    assert!(
        wait_for(b"INITIAL_BODY", &mut captured, Duration::from_secs(4)),
        "timed out waiting for sample.txt preview"
    );

    // Trigger external editor (Ctrl+G).
    writer.write_all(b"\x07").unwrap();
    writer.flush().unwrap();
    assert!(
        wait_for(b"EDITED_BY_MOCK", &mut captured, Duration::from_secs(5)),
        "timed out waiting for reloaded EDITED_BY_MOCK content"
    );

    // Exit cleanly via Ctrl+D.
    writer.write_all(b"\x04").unwrap();
    writer.flush().unwrap();
    let status = child.wait().unwrap();
    drop(writer);
    let _ = reader_thread.join();

    assert!(status.success(), "PTY child exited with {status:?}");
    let disk = fs::read_to_string(&sample_file).unwrap();
    assert!(disk.contains("EDITED_BY_MOCK"), "file not updated: {disk}");

    // Verify exact ordering: exit alt screen (suspend) -> enter alt screen (resume) -> reloaded text.
    let output = String::from_utf8_lossy(&captured);
    let first_exit = output
        .find("\x1b[?1049l")
        .expect("missing suspend alt-screen exit");
    let after_exit = &output[first_exit + "\x1b[?1049l".len()..];
    let resume_rel = after_exit
        .find("\x1b[?1049h")
        .expect("missing resume alt-screen enter after suspend");
    let after_resume = &after_exit[resume_rel + "\x1b[?1049h".len()..];
    assert!(
        after_resume.contains("EDITED_BY_MOCK"),
        "expected reloaded EDITED_BY_MOCK after resume redraw"
    );
}
