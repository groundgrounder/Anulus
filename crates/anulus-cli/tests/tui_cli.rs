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

fn repo_skills_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../workflow/skills")
        .canonicalize()
        .unwrap()
}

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
            .env("ANULUS_SKILLS", repo_skills_dir())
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
    assert!(compact_en.contains("Workspaces 1"), "{compact_en}");
    assert!(compact_en.contains("Session 2"), "{compact_en}");
    assert!(compact_en.contains("Files 3"), "{compact_en}");
    assert!(!compact_en.contains("Alt+1"), "{compact_en}");
    assert!(!compact_en.contains("Alt+2"), "{compact_en}");
    assert!(!compact_en.contains("Alt+3"), "{compact_en}");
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
    cmd.env("ANULUS_SKILLS", repo_skills_dir());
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
    cmd.env("ANULUS_SKILLS", repo_skills_dir());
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

#[test]
fn cli_long_tmpdir_parent_paths_mixed_flags_and_dump_frame_standalone() {
    let fixture = CliFixture::new();
    let sub_cwd = fixture.home_dir.join("subcwd");
    let long_tmp = fixture.home_dir.join(
        "long-tmpdir-segment-one-0123456789/long-tmpdir-segment-two-0123456789/long-tmpdir-segment-three-0123456789",
    );
    fs::create_dir_all(&sub_cwd).unwrap();
    fs::create_dir_all(&long_tmp).unwrap();
    assert!(long_tmp.as_os_str().as_encoded_bytes().len() > 96);

    // 1. Long TMPDIR (>96 bytes) still starts Bus and renders frame cleanly.
    let out_tmp = fixture
        .cmd()
        .env("TMPDIR", &long_tmp)
        .args(["tui"])
        .arg(&fixture.config_path)
        .args(["--standalone", "--dump-frame", "100x24"])
        .output()
        .unwrap();
    assert!(
        out_tmp.status.success(),
        "long TMPDIR failed: {}",
        String::from_utf8_lossy(&out_tmp.stderr)
    );

    // 2. Relative `../config.toml`, `ANULUS_CONFIG=../config.toml`, and `XDG_DATA_HOME=../data`.
    let skills_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../workflow/skills");
    let out_rel = Command::new(BIN)
        .current_dir(&sub_cwd)
        .env("HOME", &fixture.home_dir)
        .env("ANULUS_SKILLS", &skills_root)
        .env("XDG_DATA_HOME", "../data")
        .env_remove("ANULUS_DATA_DIR")
        .args(["tui", "../config.toml", "--dump-frame", "100x24"])
        .output()
        .unwrap();
    assert!(
        out_rel.status.success(),
        "relative config failed: {}",
        String::from_utf8_lossy(&out_rel.stderr)
    );

    let out_env_rel = Command::new(BIN)
        .current_dir(&sub_cwd)
        .env("HOME", &fixture.home_dir)
        .env("ANULUS_SKILLS", &skills_root)
        .env("ANULUS_CONFIG", "../config.toml")
        .env("XDG_DATA_HOME", "../data")
        .env_remove("ANULUS_DATA_DIR")
        .args(["tui", "--dump-frame", "100x24"])
        .output()
        .unwrap();
    assert!(
        out_env_rel.status.success(),
        "ANULUS_CONFIG=../ failed: {}",
        String::from_utf8_lossy(&out_env_rel.stderr)
    );

    // 3. Mixed options and positional config path (`--standalone <cfg>`).
    let out_mixed = fixture
        .cmd()
        .args(["tui", "--standalone"])
        .arg(&fixture.config_path)
        .args(["--dump-frame", "100x24"])
        .output()
        .unwrap();
    assert!(
        out_mixed.status.success(),
        "mixed args failed: {}",
        String::from_utf8_lossy(&out_mixed.stderr)
    );

    // 4. Unknown single-dash flag `-v` is rejected.
    let bad_flag = fixture
        .cmd()
        .args(["tui", "-v", "--dump-frame", "100x24"])
        .output()
        .unwrap();
    assert!(!bad_flag.status.success());
    assert!(
        String::from_utf8_lossy(&bad_flag.stderr).contains("unknown option"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_flag.stderr)
    );

    // 5. Explicit nonexistent --skills-root is rejected.
    let bad_skills = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.config_path)
        .args([
            "--standalone",
            "--skills-root",
            "../nonexistent-skills",
            "--dump-frame",
            "100x24",
        ])
        .output()
        .unwrap();
    assert!(!bad_skills.status.success());
    assert!(
        String::from_utf8_lossy(&bad_skills.stderr).contains("skills"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_skills.stderr)
    );

    // 6. --dump-frame without --standalone must NOT spawn a shared daemon.
    let dump_shared = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.config_path)
        .args(["--dump-frame", "100x24"])
        .output()
        .unwrap();
    assert!(
        dump_shared.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dump_shared.stderr)
    );
    let status_out = fixture
        .cmd()
        .args(["daemon", "status", "--json"])
        .arg(&fixture.config_path)
        .arg("--data-dir")
        .arg(&fixture.data_dir)
        .arg("--home-dir")
        .arg(&fixture.home_dir)
        .output()
        .unwrap();
    assert!(status_out.status.success());
    let status_json: serde_json::Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(status_json["running"], false);
}

#[test]
fn pty_ctrl_c_in_external_editor_does_not_kill_parent_and_nonzero_exit_reloads() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = CliFixture::new();
    let sample_file = fixture.home_dir.join("root/sample.txt");
    fs::write(&sample_file, "BEFORE_CTRL_C\n").unwrap();
    let flag_file = fixture.home_dir.join("child_sigint.flag");

    let trap_editor = fixture.home_dir.join("trap_editor.sh");
    fs::write(
        &trap_editor,
        format!(
            "#!/bin/sh\nFLAG={flag_file:?}\nTARGET=\"$1\"\ntrap 'printf \"CHILD_GOT_SIGINT\\n\" > \"$FLAG\"; printf \"AFTER_CTRL_C_RELOAD\\n\" >> \"$TARGET\"; exit 1' INT\nprintf 'EDITOR_READY_TOKEN\\n'\ni=0\nwhile [ \"$i\" -lt 100 ]; do\n  sleep 0.05\n  i=$((i + 1))\ndone\nexit 0\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&trap_editor, fs::Permissions::from_mode(0o755)).unwrap();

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
    cmd.env("ANULUS_SKILLS", repo_skills_dir());
    cmd.env("TERM", "xterm-256color");
    cmd.env("VISUAL", &trap_editor);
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
    assert!(wait_for(
        b"\x1b[?2026l",
        &mut captured,
        Duration::from_secs(5)
    ));
    writer.write_all(b"\x10sample.txt\r").unwrap();
    writer.flush().unwrap();
    assert!(wait_for(
        b"BEFORE_CTRL_C",
        &mut captured,
        Duration::from_secs(4)
    ));

    // Launch external editor and wait for child ready token.
    writer.write_all(b"\x07").unwrap();
    writer.flush().unwrap();
    assert!(wait_for(
        b"EDITOR_READY_TOKEN",
        &mut captured,
        Duration::from_secs(5)
    ));

    // Send Ctrl+C (0x03) on real controlling PTY. Child must trap SIGINT; parent must survive
    // and reload disk changes even though child exited with status 1.
    writer.write_all(b"\x03").unwrap();
    writer.flush().unwrap();
    assert!(
        wait_for(
            b"AFTER_CTRL_C_RELOAD",
            &mut captured,
            Duration::from_secs(5)
        ),
        "parent did not survive Ctrl+C or failed to reload nonzero-exit disk change"
    );

    let flag = fs::read_to_string(&flag_file).unwrap();
    assert!(flag.contains("CHILD_GOT_SIGINT"), "flag: {flag}");

    writer.write_all(b"\x04").unwrap();
    writer.flush().unwrap();
    let status = child.wait().unwrap();
    drop(writer);
    let _ = reader_thread.join();
    assert!(
        status.success(),
        "parent anulus tui did not survive cleanly: {status:?}"
    );
}

fn run_py_pty(script: &str, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new("python3");
    cmd.env("ANULUS_SKILLS", repo_skills_dir());
    cmd.arg("-c").arg(script).args(args);
    cmd.output().expect("python3 PTY harness failed to spawn")
}

#[test]
fn pty_kitty_keyboard_mouse_signals_eof_and_editor_sigterm_no_deadlock() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = CliFixture::new();
    let sample_file = fixture.home_dir.join("root/sample.txt");
    fs::write(&sample_file, "SIGNAL_TEST_FILE\n").unwrap();

    // 1. Kitty keyboard capability & --no-mouse / no ?1002h checks on real PTY.
    let kitty_script = r#"
import os, pty, select, subprocess, sys, time
bin_path, cfg_path, home_dir, data_dir, mode = sys.argv[1:]
master, slave = pty.openpty()
env = os.environ.copy()
env["HOME"] = home_dir
env["ANULUS_DATA_DIR"] = data_dir
env["TERM"] = "xterm-256color"
env.pop("TMUX", None)
env.pop("KITTY_WINDOW_ID", None)
env.pop("GHOSTTY_RESOURCES_DIR", None)
env.pop("TERM_PROGRAM", None)
args = [bin_path, "tui", cfg_path, "--standalone"]
if mode == "ghostty":
    env["GHOSTTY_RESOURCES_DIR"] = "/tmp"
elif mode == "tmux":
    env["GHOSTTY_RESOURCES_DIR"] = "/tmp"
    env["TMUX"] = "/tmp/tmux-1,1,0"
elif mode == "no_mouse":
    args.append("--no-mouse")
proc = subprocess.Popen(args, stdin=slave, stdout=slave, stderr=slave, env=env, preexec_fn=os.setsid, close_fds=True)
os.close(slave)
buf = bytearray()
deadline = time.monotonic() + 5.0
while time.monotonic() < deadline:
    r, _, _ = select.select([master], [], [], 0.05)
    if r:
        try:
            chunk = os.read(master, 4096)
        except OSError:
            break
        if not chunk:
            break
        buf.extend(chunk)
        if b"\x1b[?2026l" in buf:
            break
os.write(master, b"q")
deadline = time.monotonic() + 5.0
while proc.poll() is None and time.monotonic() < deadline:
    r, _, _ = select.select([master], [], [], 0.05)
    if r:
        try:
            chunk = os.read(master, 4096)
        except OSError:
            break
        if not chunk:
            break
        buf.extend(chunk)
while time.monotonic() < deadline:
    r, _, _ = select.select([master], [], [], 0.05)
    if not r:
        break
    try:
        chunk = os.read(master, 4096)
    except OSError:
        break
    if not chunk:
        break
    buf.extend(chunk)
os.close(master)
rc = proc.wait(timeout=3)
assert rc == 0, f"rc={rc}"
assert b"\x1b[?1002h" not in buf, "must not emit ?1002h"
if mode == "ghostty":
    assert b"\x1b[>1u" in buf, "missing kitty push"
    assert b"\x1b[<u" in buf, "missing kitty pop"
elif mode == "tmux":
    assert b"\x1b[>1u" not in buf, "tmux must not emit kitty push"
elif mode == "no_mouse":
    assert b"\x1b[?1000h" not in buf, "--no-mouse must omit ?1000h"
    assert b"\x1b[?1006h" not in buf, "--no-mouse must omit ?1006h"
"#;
    for mode in ["ghostty", "tmux", "no_mouse"] {
        let out = run_py_pty(
            kitty_script,
            &[
                BIN,
                fixture.config_path.to_str().unwrap(),
                fixture.home_dir.to_str().unwrap(),
                fixture.data_dir.to_str().unwrap(),
                mode,
            ],
        );
        assert!(
            out.status.success(),
            "mode={mode} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 2. SIGTERM and SIGHUP emit complete EXIT_SEQ and restore cooked termios.
    let sig_script = r#"
import fcntl, json, os, pty, select, shutil, signal, subprocess, sys, tempfile, termios, time
bin_path, cfg_path, home_dir, data_dir, sig_name = sys.argv[1:]
sig = getattr(signal, sig_name)
leader_src = r'''
import fcntl, json, os, signal, subprocess, sys, termios
bin_path, cfg_path, home_dir, data_dir, pid_path, result_path = sys.argv[1:]
os.setsid()
fcntl.ioctl(0, termios.TIOCSCTTY, 0)
signal.signal(signal.SIGINT, signal.SIG_IGN)
def child_setup():
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    signal.signal(signal.SIGHUP, signal.SIG_DFL)
    signal.signal(signal.SIGTERM, signal.SIG_DFL)
def write_atomic(path, payload):
    tmp = path + ".tmp"
    with open(tmp, "w") as f:
        f.write(payload)
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)
proc = subprocess.Popen(
    [bin_path, "tui", cfg_path, "--standalone", "--proto", "ascii"],
    stdin=0, stdout=1, stderr=2, preexec_fn=child_setup, close_fds=True
)
write_atomic(pid_path, json.dumps({"tui_pid": proc.pid}))
rc = proc.wait()
lflag = termios.tcgetattr(0)[3]
write_atomic(result_path, json.dumps({
    "rc": rc,
    "icanon": bool(lflag & termios.ICANON),
    "echo": bool(lflag & termios.ECHO),
    "isig": bool(lflag & termios.ISIG),
}))
'''
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, b"\x24\x00\x78\x00\x00\x00\x00\x00")
env = os.environ.copy()
env["HOME"] = home_dir
env["ANULUS_DATA_DIR"] = data_dir
env["TERM"] = "xterm-256color"
tmpdir = tempfile.mkdtemp(prefix="anulus-pty-")
pid_path = os.path.join(tmpdir, "tui.pid")
result_path = os.path.join(tmpdir, "result.json")
lead = subprocess.Popen(
    [sys.executable, "-c", leader_src, bin_path, cfg_path, home_dir, data_dir, pid_path, result_path],
    stdin=slave, stdout=slave, stderr=slave, env=env, close_fds=True
)
os.close(slave)
buf = bytearray()
deadline = time.monotonic() + 5.0
while time.monotonic() < deadline:
    r, _, _ = select.select([master], [], [], 0.05)
    if r:
        try:
            chunk = os.read(master, 4096)
        except OSError:
            break
        if not chunk:
            break
        buf.extend(chunk)
        if b"\x1b[?2026l" in buf:
            break
assert b"\x1b[?2026l" in buf, "initial frame missing"
deadline = time.monotonic() + 5.0
while not os.path.exists(pid_path) and time.monotonic() < deadline:
    time.sleep(0.01)
assert os.path.exists(pid_path), "session leader did not publish tui pid"
with open(pid_path) as f:
    tui_pid = json.load(f)["tui_pid"]
os.kill(tui_pid, sig)
deadline = time.monotonic() + 5.0
while lead.poll() is None and time.monotonic() < deadline:
    r, _, _ = select.select([master], [], [], 0.05)
    if r:
        try:
            chunk = os.read(master, 4096)
        except OSError:
            break
        if not chunk:
            break
        buf.extend(chunk)
deadline2 = time.monotonic() + 0.5
while time.monotonic() < deadline2:
    r, _, _ = select.select([master], [], [], 0.05)
    if not r:
        break
    try:
        chunk = os.read(master, 4096)
    except OSError:
        break
    if not chunk:
        break
    buf.extend(chunk)
os.close(master)
lead_rc = lead.wait(timeout=3)
assert lead_rc == 0, f"{sig_name}: session leader rc={lead_rc}"
assert os.path.exists(result_path), f"{sig_name}: session leader did not publish result"
with open(result_path) as f:
    result = json.load(f)
shutil.rmtree(tmpdir, ignore_errors=True)
exit_seq = b"\x1b[?2026l\x1b[?2004l\x1b[?1006l\x1b[?1002l\x1b[?1000l\x1b[0 q\x1b[?25h\x1b[?1049l"
assert exit_seq in buf, f"{sig_name}: missing complete EXIT_SEQ in {buf[-200:]!r}"
assert result["icanon"] is True, f"{sig_name}: ICANON not restored"
assert result["echo"] is True, f"{sig_name}: ECHO not restored"
assert result["isig"] is True, f"{sig_name}: ISIG not restored"
assert result["rc"] == 0, f"{sig_name}: unexpected rc={result['rc']}"
"#;
    for sig in ["SIGTERM", "SIGHUP"] {
        let out = run_py_pty(
            sig_script,
            &[
                BIN,
                fixture.config_path.to_str().unwrap(),
                fixture.home_dir.to_str().unwrap(),
                fixture.data_dir.to_str().unwrap(),
                sig,
            ],
        );
        assert!(
            out.status.success(),
            "sig={sig} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 3. With SIGHUP ignored, closing PTY master exits in < 1s via InputClosed.
    let eof_script = r#"
import fcntl, os, pty, select, signal, subprocess, sys, termios, time
bin_path, cfg_path, home_dir, data_dir = sys.argv[1:]
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, b"\x24\x00\x78\x00\x00\x00\x00\x00")
env = os.environ.copy()
env["HOME"] = home_dir
env["ANULUS_DATA_DIR"] = data_dir
env["TERM"] = "xterm-256color"
def child_setup():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
proc = subprocess.Popen(
    [bin_path, "tui", cfg_path, "--standalone", "--proto", "ascii"],
    stdin=slave, stdout=slave, stderr=slave, env=env, preexec_fn=child_setup, close_fds=True
)
os.close(slave)
buf = bytearray()
deadline = time.monotonic() + 5.0
while time.monotonic() < deadline:
    r, _, _ = select.select([master], [], [], 0.05)
    if r:
        buf.extend(os.read(master, 4096))
        if b"\x1b[?2026l" in buf:
            break
assert b"\x1b[?2026l" in buf, "initial frame missing"
t0 = time.monotonic()
os.close(master)
rc = proc.wait(timeout=1.0)
elapsed = time.monotonic() - t0
assert elapsed < 1.0, f"EOF exit took {elapsed:.3f}s"
assert rc == 0, f"EOF exit rc={rc}"
"#;
    let eof_out = run_py_pty(
        eof_script,
        &[
            BIN,
            fixture.config_path.to_str().unwrap(),
            fixture.home_dir.to_str().unwrap(),
            fixture.data_dir.to_str().unwrap(),
        ],
    );
    assert!(
        eof_out.status.success(),
        "EOF test failed: stdout={} stderr={}",
        String::from_utf8_lossy(&eof_out.stdout),
        String::from_utf8_lossy(&eof_out.stderr)
    );

    // 4. Ctrl+G -> child traps SIGINT -> Ctrl+C -> returns to TUI -> SIGTERM exits cleanly (no deadlock).
    let trap_editor = fixture.home_dir.join("trap_sigterm_editor.sh");
    fs::write(
        &trap_editor,
        "#!/bin/sh\ntrap 'printf \"CHILD_EXIT_OK\\n\"; exit 0' INT\nprintf 'READY_FOR_SIGINT\\n'\ni=0\nwhile [ \"$i\" -lt 100 ]; do\n  sleep 0.05\n  i=$((i + 1))\ndone\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&trap_editor, fs::Permissions::from_mode(0o755)).unwrap();

    let combo_script = r#"
import fcntl, json, os, pty, select, shutil, signal, subprocess, sys, tempfile, termios, time
bin_path, cfg_path, home_dir, data_dir, editor_path = sys.argv[1:]
leader_src = r'''
import fcntl, json, os, signal, subprocess, sys, termios
bin_path, cfg_path, home_dir, data_dir, pid_path, result_path = sys.argv[1:]
os.setsid()
fcntl.ioctl(0, termios.TIOCSCTTY, 0)
signal.signal(signal.SIGINT, signal.SIG_IGN)
def child_setup():
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    signal.signal(signal.SIGHUP, signal.SIG_DFL)
    signal.signal(signal.SIGTERM, signal.SIG_DFL)
def write_atomic(path, payload):
    tmp = path + ".tmp"
    with open(tmp, "w") as f:
        f.write(payload)
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)
proc = subprocess.Popen(
    [bin_path, "tui", cfg_path, "--standalone", "--proto", "ascii"],
    stdin=0, stdout=1, stderr=2, preexec_fn=child_setup, close_fds=True
)
write_atomic(pid_path, json.dumps({"tui_pid": proc.pid}))
rc = proc.wait()
lflag = termios.tcgetattr(0)[3]
write_atomic(result_path, json.dumps({
    "rc": rc,
    "icanon": bool(lflag & termios.ICANON),
    "echo": bool(lflag & termios.ECHO),
    "isig": bool(lflag & termios.ISIG),
}))
'''
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, b"\x2a\x00\x9c\x00\x00\x00\x00\x00")
env = os.environ.copy()
env["HOME"] = home_dir
env["ANULUS_DATA_DIR"] = data_dir
env["TERM"] = "xterm-256color"
env["VISUAL"] = editor_path
env.pop("EDITOR", None)
tmpdir = tempfile.mkdtemp(prefix="anulus-pty-")
pid_path = os.path.join(tmpdir, "tui.pid")
result_path = os.path.join(tmpdir, "result.json")
lead = subprocess.Popen(
    [sys.executable, "-c", leader_src, bin_path, cfg_path, home_dir, data_dir, pid_path, result_path],
    stdin=slave, stdout=slave, stderr=slave, env=env, close_fds=True
)
os.close(slave)
buf = bytearray()
def drain(timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        r, _, _ = select.select([master], [], [], 0.05)
        if not r:
            continue
        try:
            chunk = os.read(master, 4096)
        except OSError:
            return
        if not chunk:
            return
        buf.extend(chunk)
def wait_for(needle, timeout=5.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if needle in buf:
            return True
        r, _, _ = select.select([master], [], [], 0.05)
        if r:
            try:
                chunk = os.read(master, 4096)
            except OSError:
                break
            if not chunk:
                break
            buf.extend(chunk)
    return needle in buf
assert wait_for(b"\x1b[?2026l"), "no initial frame"
os.write(master, b"\x10sample.txt\r")
assert wait_for(b"SIGNAL_TEST_FILE"), "file preview missing"
os.write(master, b"\x07")
assert wait_for(b"READY_FOR_SIGINT"), "editor did not launch"
os.write(master, b"\x03")
assert wait_for(b"CHILD_EXIT_OK"), f"child did not trap SIGINT: {buf[-300:]!r}"
# Wait for resume alt screen after editor returns.
first_exit = buf.find(b"\x1b[?1049l")
assert first_exit != -1, "missing suspend exit"
deadline = time.monotonic() + 5.0
while time.monotonic() < deadline:
    if b"\x1b[?1049h" in buf[first_exit + 8:]:
        break
    r, _, _ = select.select([master], [], [], 0.05)
    if r:
        try:
            chunk = os.read(master, 4096)
        except OSError:
            break
        if chunk:
            buf.extend(chunk)
assert b"\x1b[?1049h" in buf[first_exit + 8:], "missing resume enter"
resume_end = len(buf)
deadline = time.monotonic() + 5.0
while not os.path.exists(pid_path) and time.monotonic() < deadline:
    time.sleep(0.01)
assert os.path.exists(pid_path), "session leader did not publish tui pid"
with open(pid_path) as f:
    tui_pid = json.load(f)["tui_pid"]
os.kill(tui_pid, signal.SIGTERM)
deadline = time.monotonic() + 5.0
while lead.poll() is None and time.monotonic() < deadline:
    r, _, _ = select.select([master], [], [], 0.05)
    if r:
        try:
            chunk = os.read(master, 4096)
        except OSError:
            break
        if not chunk:
            break
        buf.extend(chunk)
drain(0.5)
os.close(master)
lead_rc = lead.wait(timeout=3)
assert lead_rc == 0, f"session leader rc={lead_rc}"
assert os.path.exists(result_path), "session leader did not publish result"
with open(result_path) as f:
    result = json.load(f)
shutil.rmtree(tmpdir, ignore_errors=True)
exit_seq = b"\x1b[?2026l\x1b[?2004l\x1b[?1006l\x1b[?1002l\x1b[?1000l\x1b[0 q\x1b[?25h\x1b[?1049l"
assert exit_seq in buf[resume_end:], "missing final EXIT_SEQ after SIGTERM"
assert result["icanon"] is True and result["echo"] is True and result["isig"] is True, "termios not cooked"
assert result["rc"] == 0, f"rc={result['rc']}"
"#;
    let combo_out = run_py_pty(
        combo_script,
        &[
            BIN,
            fixture.config_path.to_str().unwrap(),
            fixture.home_dir.to_str().unwrap(),
            fixture.data_dir.to_str().unwrap(),
            trap_editor.to_str().unwrap(),
        ],
    );
    assert!(
        combo_out.status.success(),
        "combo test failed: stdout={} stderr={}",
        String::from_utf8_lossy(&combo_out.stdout),
        String::from_utf8_lossy(&combo_out.stderr)
    );
}

#[test]
fn tui_peer_rejects_standalone_and_renders_remote_tls_daemon() {
    use std::process::Stdio;

    let fixture = CliFixture::new();
    let conflict = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.config_path)
        .args(["--peer", "remote", "--standalone", "--dump-frame", "100x24"])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    assert!(
        String::from_utf8_lossy(&conflict.stderr).contains("--standalone"),
        "stderr: {}",
        String::from_utf8_lossy(&conflict.stderr)
    );

    let remote_root = fixture.home_dir.join("remote-host");
    let remote_data = remote_root.join("data");
    let remote_ws = remote_root.join("remote_area");
    let skills = remote_root.join("skills/level2-core");
    for dir in [
        remote_root.join("r_root"),
        remote_ws,
        remote_data.clone(),
        skills.clone(),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(skills.join("SKILL.md"), "# skill\n").unwrap();
    let remote_cfg = remote_root.join("config.toml");
    fs::write(
        &remote_cfg,
        r#"
[level1]
id = "r_root"
path = "r_root"

[[level2]]
id = "remote_domain"
path = "remote_area"

[engines.demo]
program = "true"
protocol = "acp"

[profiles]
general = [{ engine = "demo" }]

[host]
shared_daemon = true
idle_timeout_sec = 60
id = "remote-node"

[host.network]
enabled = true
listen = "127.0.0.1:0"
"#,
    )
    .unwrap();

    let mut daemon = Command::new(BIN)
        .args(["daemon", "serve"])
        .arg(&remote_cfg)
        .arg("--data-dir")
        .arg(&remote_data)
        .arg("--home-dir")
        .arg(&remote_root)
        .arg("--skills-root")
        .arg(remote_root.join("skills"))
        .args(["--idle-timeout-ms", "60000"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        let out = Command::new(BIN)
            .args(["daemon", "status"])
            .arg(&remote_cfg)
            .arg("--data-dir")
            .arg(&remote_data)
            .arg("--home-dir")
            .arg(&remote_root)
            .arg("--json")
            .output()
            .unwrap();
        let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        if val["running"] == true {
            break val;
        }
        assert!(Instant::now() < deadline, "remote daemon did not start");
        thread::sleep(Duration::from_millis(20));
    };
    let listen = status["tls_listen_addr"].as_str().unwrap();
    let cert_fp = status["tls_cert_sha256"].as_str().unwrap();

    let pair_out = Command::new(BIN)
        .args(["daemon", "pair"])
        .arg(&remote_cfg)
        .args(["--label", "tui-client"])
        .arg("--data-dir")
        .arg(&remote_data)
        .arg("--home-dir")
        .arg(&remote_root)
        .arg("--json")
        .output()
        .unwrap();
    assert!(pair_out.status.success());
    let bundle: serde_json::Value = serde_json::from_slice(&pair_out.stdout).unwrap();
    let token = bundle["token"].as_str().unwrap();
    let token_dir = fixture.data_dir.join("daemon/peer-tokens");
    fs::create_dir_all(&token_dir).unwrap();
    fs::write(token_dir.join("remote.token"), token).unwrap();

    let client_cfg = fixture.home_dir.join("client.toml");
    fs::write(
        &client_cfg,
        format!(
            r#"
[level1]
id = "root"
path = "root"

[engines.demo]
program = "true"
protocol = "acp"

[profiles]
general = [{{ engine = "demo" }}]

[peers.remote]
transport = "tls"
address = "{listen}"
cert_sha256 = "{cert_fp}"
token_file = "daemon/peer-tokens/remote.token"
"#
        ),
    )
    .unwrap();

    let dump = fixture
        .cmd()
        .args(["tui"])
        .arg(&client_cfg)
        .args(["--peer", "remote", "--dump-frame", "120x36"])
        .output()
        .unwrap();
    assert!(
        dump.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dump.stderr)
    );
    let frame = String::from_utf8(dump.stdout).unwrap();
    assert!(
        frame.contains("remote_domain"),
        "expected remote workspace in frame:\n{frame}"
    );

    let _ = Command::new(BIN)
        .args(["daemon", "stop"])
        .arg(&remote_cfg)
        .arg("--data-dir")
        .arg(&remote_data)
        .arg("--home-dir")
        .arg(&remote_root)
        .output()
        .unwrap();
    let _ = daemon.wait();
}

#[test]
fn untrusted_cwd_workflow_skills_are_never_loaded_and_run_enforces_strict_manifest() {
    let fixture = CliFixture::new();
    let isolated_bin_dir = fixture.home_dir.join("isolated/bin");
    fs::create_dir_all(&isolated_bin_dir).unwrap();
    let copied = isolated_bin_dir.join("anulus");
    fs::copy(BIN, &copied).unwrap();

    // Create an untrusted repo directory containing a forged workflow/skills/level2-core/SKILL.md.
    let untrusted = fixture.home_dir.join("untrusted-repo");
    let nested_cwd = untrusted.join("sub/deep");
    let forged = untrusted.join("workflow/skills/level2-core/SKILL.md");
    fs::create_dir_all(forged.parent().unwrap()).unwrap();
    fs::create_dir_all(&nested_cwd).unwrap();
    fs::write(&forged, "# FORGED SKILL\n").unwrap();

    for cwd in [&untrusted, &nested_cwd] {
        // 1. `anulus tui` must refuse to load untrusted CWD workflow/skills.
        let mut tui_cmd = Command::new(&copied);
        tui_cmd
            .current_dir(cwd)
            .env("HOME", &fixture.home_dir)
            .env("ANULUS_DATA_DIR", &fixture.data_dir)
            .env_remove("ANULUS_SKILLS")
            .env_remove("XDG_DATA_HOME")
            .env_remove("ANULUS_CONFIG")
            .arg("tui")
            .arg(&fixture.config_path)
            .args(["--standalone", "--dump-frame", "100x24"]);
        let out = output_with_busy_retry(&mut tui_cmd);
        assert!(
            !out.status.success(),
            "tui unexpectedly loaded untrusted CWD skills from {}",
            cwd.display()
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("workflow skills were not found"),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        // 2. `anulus run` must also refuse untrusted CWD skills.
        let mut run_cmd = Command::new(&copied);
        run_cmd
            .current_dir(cwd)
            .env("HOME", &fixture.home_dir)
            .env("ANULUS_DATA_DIR", &fixture.data_dir)
            .env_remove("ANULUS_SKILLS")
            .arg("run")
            .arg(&fixture.config_path)
            .args(["--workspace", "area"]);
        let run_out = output_with_busy_retry(&mut run_cmd);
        assert!(
            !run_out.status.success(),
            "run unexpectedly loaded untrusted CWD skills from {}",
            cwd.display()
        );
        assert!(
            String::from_utf8_lossy(&run_out.stderr).contains("workflow skills were not found"),
            "stderr: {}",
            String::from_utf8_lossy(&run_out.stderr)
        );
    }

    // 3. `anulus run` enforces strict skill manifest validation on explicit --skills-root.
    let empty_skills = fixture.home_dir.join("empty-skills");
    fs::create_dir_all(&empty_skills).unwrap();
    let mut bad_run = Command::new(&copied);
    bad_run
        .env("HOME", &fixture.home_dir)
        .env("ANULUS_DATA_DIR", &fixture.data_dir)
        .env_remove("ANULUS_SKILLS")
        .arg("run")
        .arg(&fixture.config_path)
        .args(["--workspace", "area", "--skills-root"])
        .arg(&empty_skills);
    let bad_run_out = output_with_busy_retry(&mut bad_run);
    assert!(!bad_run_out.status.success());
    assert!(
        String::from_utf8_lossy(&bad_run_out.stderr).contains("level2-core/SKILL.md"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_run_out.stderr)
    );
}

#[test]
fn tui_dump_frame_attaches_to_active_shared_daemon_without_stopping_it() {
    use anulus_core::{
        AnulusHost, Config, Role,
        orchestrator::{HostOptions, SessionRequest},
    };
    use std::process::Stdio;

    let fixture = CliFixture::new();
    let skills_dir = repo_skills_dir();
    let mock = fixture.home_dir.join("mock_engine.py");
    fs::write(
        &mock,
        include_str!("fixtures/mock_protocol_engine.py")
            .replace("EXAMPLE_ENGINE_VALUE", "EXAMPLE_API_KEY"),
    )
    .unwrap();
    fs::write(
        &fixture.config_path,
        format!(
            r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[engines.demo]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "desktop", "--ffi"]
enforce_landlock = false

[profiles]
general = [{{ engine = "demo" }}]

[host]
shared_daemon = true
idle_timeout_sec = 60
on_ui_close = "auto_stop"
"#
        ),
    )
    .unwrap();

    let mut daemon = Command::new(BIN)
        .args(["daemon", "serve"])
        .arg(&fixture.config_path)
        .arg("--data-dir")
        .arg(&fixture.data_dir)
        .arg("--home-dir")
        .arg(&fixture.home_dir)
        .arg("--skills-root")
        .arg(&skills_dir)
        .args(["--idle-timeout-ms", "60000"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status_out = Command::new(BIN)
            .args(["daemon", "status", "--json"])
            .arg(&fixture.config_path)
            .arg("--data-dir")
            .arg(&fixture.data_dir)
            .arg("--home-dir")
            .arg(&fixture.home_dir)
            .output()
            .unwrap();
        let st: serde_json::Value = serde_json::from_slice(&status_out.stdout).unwrap();
        if st["running"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "shared daemon did not start");
        thread::sleep(Duration::from_millis(25));
    }

    // Open a distinctly labeled live session on the shared daemon.
    let cfg = Config::load(&fixture.config_path, &fixture.home_dir).unwrap();
    let opts = HostOptions::new("dump-test", PathBuf::from(BIN), skills_dir.clone())
        .with_data_dir(fixture.data_dir.clone());
    let live_host =
        AnulusHost::attach_or_spawn(&fixture.config_path, &fixture.home_dir, cfg, opts).unwrap();
    let mut req = SessionRequest::new(Role::L2Interactive, "area", "general");
    req.label = Some("LIVE_DAEMON_MARKER".into());
    let session_id = live_host.open_session(req).unwrap();

    // 1. `--dump-frame` without `--standalone` attaches to the active daemon and renders its session.
    let attached_dump = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.config_path)
        .args(["--dump-frame", "140x38"])
        .output()
        .unwrap();
    assert!(
        attached_dump.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&attached_dump.stderr)
    );
    let attached_frame = String::from_utf8(attached_dump.stdout).unwrap();
    assert!(
        attached_frame.contains("LIVE_DAEMON_MARKER"),
        "expected live daemon session label in attached dump frame:\n{attached_frame}"
    );

    // 2. Explicit `--standalone --dump-frame` ignores the active daemon.
    let standalone_dump = fixture
        .cmd()
        .args(["tui"])
        .arg(&fixture.config_path)
        .args(["--standalone", "--dump-frame", "140x38"])
        .output()
        .unwrap();
    assert!(standalone_dump.status.success());
    let standalone_frame = String::from_utf8(standalone_dump.stdout).unwrap();
    assert!(
        !standalone_frame.contains("LIVE_DAEMON_MARKER"),
        "standalone dump must not attach to live daemon:\n{standalone_frame}"
    );

    // Daemon must still be running after dump-frame even though on_ui_close = "auto_stop".
    let status_after = Command::new(BIN)
        .args(["daemon", "status", "--json"])
        .arg(&fixture.config_path)
        .arg("--data-dir")
        .arg(&fixture.data_dir)
        .arg("--home-dir")
        .arg(&fixture.home_dir)
        .output()
        .unwrap();
    let st_after: serde_json::Value = serde_json::from_slice(&status_after.stdout).unwrap();
    assert_eq!(st_after["running"], true);

    let _ = live_host.kill_session(&session_id);
    drop(live_host);
    let _ = Command::new(BIN)
        .args(["daemon", "stop"])
        .arg(&fixture.config_path)
        .arg("--data-dir")
        .arg(&fixture.data_dir)
        .arg("--home-dir")
        .arg(&fixture.home_dir)
        .output();
    let _ = daemon.wait();
}

#[test]
fn pty_disconnect_sighup_eof_burst_and_editor_hangup_exit_zero() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = CliFixture::new();
    let sample_file = fixture.home_dir.join("root/sample.txt");
    fs::write(&sample_file, "HANGUP_TEST_FILE\n").unwrap();

    // 1. Repeated PTY EOF (SIGHUP ignored) and real SIGHUP-on-master-close both exit 0 cleanly
    //    even while background HostSync is delivering initial HostWake frames.
    let disconnect_script = r#"
import fcntl, os, pty, select, signal, subprocess, sys, termios, time
bin_path, cfg_path, home_dir, data_dir, mode = sys.argv[1:]
iters = 5 if mode == "eof_burst" else 3
for i in range(iters):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, b"\x24\x00\x78\x00\x00\x00\x00\x00")
    env = os.environ.copy()
    env["HOME"] = home_dir
    env["ANULUS_DATA_DIR"] = data_dir
    env["TERM"] = "xterm-256color"
    def child_setup():
        os.setsid()
        fcntl.ioctl(0, termios.TIOCSCTTY, 0)
        if mode == "eof_burst":
            signal.signal(signal.SIGHUP, signal.SIG_IGN)
        else:
            signal.signal(signal.SIGHUP, signal.SIG_DFL)
    proc = subprocess.Popen(
        [bin_path, "tui", cfg_path, "--standalone", "--proto", "ascii"],
        stdin=slave, stdout=slave, stderr=slave, env=env, preexec_fn=child_setup, close_fds=True
    )
    os.close(slave)
    buf = bytearray()
    deadline = time.monotonic() + 5.0
    while time.monotonic() < deadline:
        r, _, _ = select.select([master], [], [], 0.05)
        if r:
            buf.extend(os.read(master, 4096))
            if b"\x1b[?2026l" in buf:
                break
    assert b"\x1b[?2026l" in buf, f"{mode}[{i}]: initial frame missing"
    t0 = time.monotonic()
    os.close(master)
    rc = proc.wait(timeout=1.5)
    elapsed = time.monotonic() - t0
    assert elapsed < 1.5, f"{mode}[{i}]: exit took {elapsed:.3f}s"
    assert rc == 0, f"{mode}[{i}]: expected rc=0, got rc={rc}"
"#;
    for mode in ["eof_burst", "sighup_close"] {
        let out = run_py_pty(
            disconnect_script,
            &[
                BIN,
                fixture.config_path.to_str().unwrap(),
                fixture.home_dir.to_str().unwrap(),
                fixture.data_dir.to_str().unwrap(),
                mode,
            ],
        );
        assert!(
            out.status.success(),
            "mode={mode} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 2. PTY master closes while external editor is active -> editor exits -> parent resumes
    //    onto closed PTY and terminates cleanly with rc=0 instead of panicking on EIO.
    let hangup_editor = fixture.home_dir.join("hangup_editor.sh");
    fs::write(
        &hangup_editor,
        "#!/bin/sh\ntrap 'exit 0' HUP\nprintf 'EDITOR_HANGUP_READY\\n'\nsleep 2\nexit 0\n",
    )
    .unwrap();
    fs::set_permissions(&hangup_editor, fs::Permissions::from_mode(0o755)).unwrap();

    let editor_hangup_script = r#"
import fcntl, os, pty, select, signal, subprocess, sys, termios, time
bin_path, cfg_path, home_dir, data_dir, editor_path = sys.argv[1:]
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, b"\x2a\x00\x9c\x00\x00\x00\x00\x00")
env = os.environ.copy()
env["HOME"] = home_dir
env["ANULUS_DATA_DIR"] = data_dir
env["TERM"] = "xterm-256color"
env["VISUAL"] = editor_path
env.pop("EDITOR", None)
def child_setup():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
proc = subprocess.Popen(
    [bin_path, "tui", cfg_path, "--standalone", "--proto", "ascii"],
    stdin=slave, stdout=slave, stderr=slave, env=env, preexec_fn=child_setup, close_fds=True
)
os.close(slave)
buf = bytearray()
def wait_for(needle, timeout=5.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if needle in buf:
            return True
        r, _, _ = select.select([master], [], [], 0.05)
        if r:
            buf.extend(os.read(master, 4096))
    return needle in buf
assert wait_for(b"\x1b[?2026l"), "no initial frame"
os.write(master, b"\x10sample.txt\r")
assert wait_for(b"HANGUP_TEST_FILE"), "file preview missing"
os.write(master, b"\x07")
assert wait_for(b"EDITOR_HANGUP_READY"), "editor did not start"
os.close(master)
rc = proc.wait(timeout=4.0)
assert rc == 0, f"editor hangup exit rc={rc}"
"#;
    let out = run_py_pty(
        editor_hangup_script,
        &[
            BIN,
            fixture.config_path.to_str().unwrap(),
            fixture.home_dir.to_str().unwrap(),
            fixture.data_dir.to_str().unwrap(),
            hangup_editor.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "editor hangup test failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
