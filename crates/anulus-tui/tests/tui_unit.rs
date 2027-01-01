use anulus_core::{
    HostOverview, HostSessionEvent, Role, SessionOverview, TuiGraphicsProtocol, TuiLanguage,
    TurnOrigin,
    agent::{
        AgentEvent, ApprovalId, ApprovalOption, ApprovalOptionKind, ApprovalRequest, ItemId,
        PermissionMode, PlanEntry, PlanEntryStatus, SessionControls, SessionState, TurnId,
        UserInputField, UserInputFieldKind, UserInputId, UserInputOption, UserInputRequest,
    },
    orchestrator::{ProtocolSessionOverview, QueuedUserTurn, WorkspaceOverview},
};
use anulus_tui::{
    app::state::{AppState, CompactPane, FieldDraft, SubmitAttempt, UserInputFormState},
    i18n::resolve_language,
    theme::{PRESET_NAMES, ansi, catppuccin_mocha, contrast_ratio, load_theme, preset_by_name},
    tty::{
        ENTER_SEQ, EXIT_SEQ, FrameWriter, SYNC_BEGIN, SYNC_END, TerminalMode, render_buffer_plain,
    },
    ui::{self, layout::Breakpoint},
};
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};
use std::{collections::BTreeMap, fs, path::PathBuf};

const FORBIDDEN_BOX_CHARS: &[char] = &['│', '┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼'];

fn assert_no_box_chars(text: &str, label: &str) {
    for ch in FORBIDDEN_BOX_CHARS {
        assert!(
            !text.contains(*ch),
            "{label} contained forbidden box-drawing char {ch:?}:\n{text}"
        );
    }
}

fn sample_session(id: &str, ws: &str, role: Role, parent: Option<&str>) -> SessionOverview {
    SessionOverview {
        session_id: id.into(),
        label: Some(format!("Session {id}")),
        title: Some(format!("Work on {id}")),
        brief_version: None,
        role,
        workspace: ws.into(),
        cwd: PathBuf::from("."),
        engine: "demo".into(),
        model: Some("demo-model".into()),
        requested_model: None,
        job_id: None,
        task_id: None,
        governance_workspace: None,
        parent_session_id: parent.map(str::to_owned),
        parent_job_id: None,
        handoff_origin: None,
        batch_id: None,
        waiting_reply: false,
        protocol: ProtocolSessionOverview {
            protocol: anulus_core::ProtocolKind::Acp,
            state: SessionState::Running,
            pending_approvals: Vec::new(),
            pending_inbox_count: 0,
            queued_user_turns: vec![QueuedUserTurn {
                id: 1,
                text: "Follow-up task".into(),
            }],
            permission_mode: PermissionMode::Interactive,
            access_mode: anulus_core::AccessMode::Write,
            permission_locked: false,
            can_switch_permission_live: true,
            controls: SessionControls::default(),
            active_turn: Some(1),
            capabilities: None,
            engine_session_id: None,
            exit: None,
        },
    }
}

#[test]
fn all_ten_presets_meet_wcag_aa_contrast_and_ansi_has_no_rgb() {
    assert_eq!(PRESET_NAMES.len(), 10);
    for name in PRESET_NAMES {
        let theme = preset_by_name(name).unwrap_or_else(|| panic!("missing preset {name}"));
        assert!(!theme.is_ansi);
        for (fg_name, fg) in [
            ("fg", theme.fg),
            ("fg_secondary", theme.fg_secondary),
            ("muted", theme.muted),
            ("accent", theme.accent),
            ("heading", theme.heading),
            ("link", theme.link),
            ("warn", theme.warn),
            ("ok", theme.ok),
            ("err", theme.err),
            ("syn_kw", theme.syn_kw),
            ("syn_str", theme.syn_str),
            ("syn_num", theme.syn_num),
        ] {
            for (bg_name, bg) in [("base", theme.base), ("mantle", theme.mantle)] {
                let ratio = contrast_ratio(fg, bg).expect("rgb contrast");
                assert!(
                    ratio >= 4.5,
                    "preset {name}: {fg_name} vs {bg_name} contrast {ratio:.2} < 4.5"
                );
            }
        }
        for (pair_name, fg, bg) in [
            ("accent_on_fill/accent", theme.accent_on_fill, theme.accent),
            ("fg/accent_wash", theme.fg, theme.accent_wash),
            ("fg/chip_bg", theme.fg, theme.chip_bg),
            ("link/chip_bg", theme.link, theme.chip_bg),
            ("fg/warn_wash", theme.fg, theme.warn_wash),
            ("fg/ok_wash", theme.fg, theme.ok_wash),
            ("fg/err_wash", theme.fg, theme.err_wash),
            ("err/err_wash", theme.err, theme.err_wash),
        ] {
            let ratio = contrast_ratio(fg, bg).expect("rgb contrast");
            assert!(
                ratio >= 4.5,
                "preset {name}: {pair_name} contrast {ratio:.2} < 4.5"
            );
        }
    }

    let ansi_theme = ansi();
    assert!(ansi_theme.is_ansi);
    for color in [
        ansi_theme.crust,
        ansi_theme.mantle,
        ansi_theme.base,
        ansi_theme.surface,
        ansi_theme.row_active,
        ansi_theme.chip_bg,
        ansi_theme.fg,
        ansi_theme.fg_secondary,
        ansi_theme.muted,
        ansi_theme.accent,
        ansi_theme.accent_on_fill,
        ansi_theme.accent_wash,
        ansi_theme.heading,
        ansi_theme.link,
        ansi_theme.warn,
        ansi_theme.warn_wash,
        ansi_theme.ok,
        ansi_theme.ok_wash,
        ansi_theme.err,
        ansi_theme.err_wash,
    ] {
        assert!(
            !matches!(color, Color::Rgb(_, _, _)),
            "ansi palette must not contain RGB color {color:?}"
        );
    }
}

#[test]
fn custom_theme_loader_supports_inherits_and_corrupt_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let themes_dir = dir.path().join("themes");
    fs::create_dir_all(&themes_dir).unwrap();
    fs::write(
        themes_dir.join("solar.toml"),
        r##"
inherits = "tokyonight_night"
[palette]
bg = "#11121a"
accent = "#ffaa00"
"##,
    )
    .unwrap();
    let loaded = load_theme("solar", Some(dir.path()));
    assert!(loaded.warning.is_none());
    assert_eq!(loaded.theme.base, Color::Rgb(0x11, 0x12, 0x1a));
    assert_eq!(loaded.theme.accent, Color::Rgb(0xff, 0xaa, 0x00));

    let explicit_path = dir.path().join("explicit.toml");
    fs::write(&explicit_path, "[palette]\nwarning = \"#cc8800\"\n").unwrap();
    let loaded_explicit = load_theme(&explicit_path.to_string_lossy(), None);
    assert!(loaded_explicit.warning.is_none());
    assert_eq!(loaded_explicit.theme.warn, Color::Rgb(0xcc, 0x88, 0x00));

    let bad_path = dir.path().join("broken.toml");
    fs::write(&bad_path, "[palette\nbroken =").unwrap();
    let fallback = load_theme(&bad_path.to_string_lossy(), None);
    assert!(fallback.warning.is_some());
    assert_eq!(fallback.theme, catppuccin_mocha());

    let missing = load_theme("nonexistent_theme", Some(dir.path()));
    assert!(missing.warning.is_some());
    assert_eq!(missing.theme, catppuccin_mocha());

    let bad_color = dir.path().join("bad_color.toml");
    fs::write(&bad_color, "[palette]\naccent = \"not-hex\"\n").unwrap();
    let bad_res = load_theme(&bad_color.to_string_lossy(), None);
    assert!(bad_res.warning.is_some());
    assert_eq!(bad_res.theme, catppuccin_mocha());
}

#[test]
fn language_resolution_ignores_locale_environment() {
    assert_eq!(resolve_language(None, TuiLanguage::En), TuiLanguage::En);
    assert_eq!(resolve_language(None, TuiLanguage::Zh), TuiLanguage::Zh);
    assert_eq!(
        resolve_language(Some(TuiLanguage::Zh), TuiLanguage::En),
        TuiLanguage::Zh
    );
    assert_eq!(
        resolve_language(Some(TuiLanguage::En), TuiLanguage::Zh),
        TuiLanguage::En
    );
}

#[test]
fn terminal_sequences_and_frame_writer_obey_dec_2026_zero_idle_and_no_color() {
    assert!(ENTER_SEQ.contains("\x1b[?1049h"));
    assert!(ENTER_SEQ.contains("\x1b[?1000h"));
    assert!(!ENTER_SEQ.contains("\x1b[?1002h"));
    assert!(ENTER_SEQ.contains("\x1b[?1006h"));
    assert!(ENTER_SEQ.contains("\x1b[?2004h"));
    assert!(!ENTER_SEQ.contains("\x1b[?1003h"));

    assert!(EXIT_SEQ.contains("\x1b[?2026l"));
    assert!(EXIT_SEQ.contains("\x1b[?2004l"));
    assert!(EXIT_SEQ.contains("\x1b[?1006l"));
    assert!(EXIT_SEQ.contains("\x1b[?1002l"));
    assert!(EXIT_SEQ.contains("\x1b[?1000l"));
    assert!(EXIT_SEQ.contains("\x1b[0 q"));
    assert!(EXIT_SEQ.contains("\x1b[?25h"));
    assert!(EXIT_SEQ.contains("\x1b[?1049l"));

    let mut out = Vec::new();
    let mut writer = FrameWriter::new(&mut out, TerminalMode::new(false, false));

    let mut buf = Buffer::empty(Rect::new(0, 0, 20, 4));
    buf[(0, 0)].set_symbol("A").set_style(
        Style::default()
            .fg(Color::Rgb(10, 20, 30))
            .add_modifier(Modifier::BOLD),
    );
    buf[(2, 0)]
        .set_symbol("中")
        .set_style(Style::default().fg(Color::Rgb(200, 100, 50)));
    buf[(3, 0)]
        .set_symbol("")
        .set_diff_option(ratatui_core::buffer::CellDiffOption::Skip);

    let first_bytes = writer.present(&buf, Some((4, 0))).unwrap();
    assert!(first_bytes > 0);
    let first_str = String::from_utf8(writer.into_inner().to_vec()).unwrap();
    assert_eq!(
        first_str
            .matches(std::str::from_utf8(SYNC_BEGIN).unwrap())
            .count(),
        1
    );
    assert_eq!(
        first_str
            .matches(std::str::from_utf8(SYNC_END).unwrap())
            .count(),
        1
    );
    assert!(first_str.contains("38;2;10;20;30"));

    // Identical redraw must emit strictly 0 bytes.
    let mut out2 = Vec::new();
    let mut writer = FrameWriter::new(&mut out2, TerminalMode::new(false, false));
    assert!(writer.present(&buf, Some((4, 0))).unwrap() > 0);
    assert_eq!(writer.present(&buf, Some((4, 0))).unwrap(), 0);

    // Dirty single cell emits one sync pair with just the update.
    let mut next = buf.clone();
    next[(1, 0)].set_symbol("B");
    let mark = writer.present(&next, Some((4, 0))).unwrap();
    assert!(mark > 0);
    let produced = String::from_utf8(writer.into_inner().to_vec()).unwrap();
    assert_eq!(
        produced
            .matches(std::str::from_utf8(SYNC_BEGIN).unwrap())
            .count(),
        2
    );
    assert_eq!(
        produced
            .matches(std::str::from_utf8(SYNC_END).unwrap())
            .count(),
        2
    );

    // NO_COLOR strips all RGB/ANSI colors while preserving attributes.
    let mut mono_out = Vec::new();
    let mut mono = FrameWriter::new(&mut mono_out, TerminalMode::new(true, false));
    assert!(mono.present(&buf, Some((0, 0))).unwrap() > 0);
    let mono_str = String::from_utf8(mono_out).unwrap();
    assert!(!mono_str.contains("38;2;"));
    assert!(!mono_str.contains("48;2;"));
    assert!(!mono_str.contains("38;5;"));
    assert!(!mono_str.contains("48;5;"));
    assert!(mono_str.contains(";1m"));

    // TERM=dumb omits DEC 2026 and RGB sequences.
    let mut dumb_out = Vec::new();
    let mut dumb = FrameWriter::new(&mut dumb_out, TerminalMode::new(false, true));
    assert!(dumb.present(&buf, None).unwrap() > 0);
    let dumb_str = String::from_utf8(dumb_out).unwrap();
    assert!(!dumb_str.contains("\x1b[?2026h"));
    assert!(!dumb_str.contains("38;2;"));
    assert!(dumb_str.contains("A 中"));
}

#[test]
fn three_breakpoints_render_frameless_without_box_chars() {
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Ascii,
        true,
        Some("main".into()),
        None,
    );
    state.apply_overview(HostOverview {
        workspaces: vec![
            WorkspaceOverview {
                id: "main".into(),
                path: PathBuf::from("."),
                role: Role::L1,
                parent: None,
            },
            WorkspaceOverview {
                id: "app".into(),
                path: PathBuf::from("."),
                role: Role::L2Interactive,
                parent: None,
            },
            WorkspaceOverview {
                id: "worker".into(),
                path: PathBuf::from("."),
                role: Role::L3,
                parent: Some("app".into()),
            },
        ],
        tasks: Vec::new(),
        sessions: vec![
            sample_session("s1", "main", Role::L1, None),
            sample_session("s2", "worker", Role::L3, Some("s1")),
        ],
        pending_dispatches: Vec::new(),
        batches: Vec::new(),
        locks: Vec::new(),
        undelivered_receipts: Vec::new(),
        diagnostics: BTreeMap::new(),
    });
    state.select_session("s1".into());
    let transcript = state.transcripts.get_mut("s1").unwrap();
    transcript.apply_event(HostSessionEvent::TurnSubmitted {
        turn: TurnId(1),
        text: "Review status".into(),
        origin: TurnOrigin::User,
    });
    transcript.apply_event(HostSessionEvent::Agent(AgentEvent::ThoughtDelta {
        turn: TurnId(1),
        item: ItemId(1),
        text: "Checking workspace".into(),
    }));
    transcript.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
        turn: TurnId(1),
        item: ItemId(2),
        text: "# Summary\n\n| Key | Value |\n| --- | --- |\n| State | Ready |\n\n```patch\n@@ -1 +1 @@\n-old\n+new\n```\n".into(),
    }));
    transcript.apply_event(HostSessionEvent::Agent(AgentEvent::PlanUpdated {
        turn: TurnId(1),
        explanation: None,
        entries: vec![PlanEntry {
            content: "Verify layout".into(),
            status: PlanEntryStatus::InProgress,
        }],
    }));
    transcript.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalRequested(
        ApprovalRequest {
            id: ApprovalId(9),
            turn: TurnId(1),
            item: None,
            title: Some("Run cargo check".into()),
            options: vec![ApprovalOption {
                kind: ApprovalOptionKind::AllowOnce,
                label: "Allow once".into(),
            }],
        },
    )));
    state
        .composer
        .handle_paste("line 1\nline 2\nline 3\nline 4\nline 5");

    for (cols, rows, expected_bp) in [
        (156, 42, Breakpoint::Wide),
        (112, 38, Breakpoint::Dual),
        (84, 34, Breakpoint::Compact),
    ] {
        assert_eq!(Breakpoint::for_width(cols), expected_bp);
        let mut buf = Buffer::empty(Rect::new(0, 0, cols, rows));
        let (_hits, _cursor) = ui::render(&state, &mut buf);
        let plain = render_buffer_plain(&buf);
        assert_no_box_chars(&plain, &format!("{cols}x{rows}"));
        assert!(plain.contains("View Changes") || expected_bp == Breakpoint::Compact);
        assert!(plain.contains("[Pasted 5 lines"));
        if expected_bp == Breakpoint::Wide {
            assert!(plain.contains("Workspaces"));
            assert!(plain.contains("Inspector"));
        }
        if expected_bp == Breakpoint::Compact {
            assert!(plain.contains("Workspaces 1"));
            assert!(plain.contains("Session 2"));
            assert!(plain.contains("Files 3"));
            assert!(!plain.contains("Alt+1"));
            assert!(!plain.contains("Alt+2"));
            assert!(!plain.contains("Alt+3"));
        }
    }

    state.compact_pane = CompactPane::Workspaces;
    let mut compact_buf = Buffer::empty(Rect::new(0, 0, 84, 34));
    ui::render(&state, &mut compact_buf);
    let compact_plain = render_buffer_plain(&compact_buf);
    assert!(compact_plain.contains("Workspaces"));
    assert_no_box_chars(&compact_plain, "compact workspaces");
}

#[test]
fn paste_folding_optional_input_confirm_and_three_level_fallback() {
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Auto,
        false,
        None,
        None,
    );

    // < 4 lines stays inline; >= 4 lines folds and expands verbatim on submit.
    assert!(!state.composer.handle_paste("a\nb\nc"));
    assert_eq!(state.composer.text, "a\nb\nc");
    state.composer.clear();
    assert!(state.composer.handle_paste("1\r\n2\r\n3\r\n4\r\n5"));
    assert_eq!(state.composer.pasted_blocks.len(), 1);
    assert_eq!(state.composer.pasted_blocks[0].line_count, 5);
    assert!(!state.composer.is_empty());
    state.composer.insert_str("tail");
    assert_eq!(state.composer.take_payload(), "1\n2\n3\n4\n5\ntail");

    // Multi-question optional confirmation + secret masking.
    let mut form = UserInputFormState::new(UserInputRequest {
        id: UserInputId(1),
        turn: TurnId(1),
        item: None,
        title: Some("Configure".into()),
        fields: vec![
            UserInputField {
                id: "mode".into(),
                header: None,
                label: "Mode".into(),
                description: None,
                kind: UserInputFieldKind::SingleSelect,
                required: true,
                allow_other: false,
                is_secret: false,
                options: vec![UserInputOption {
                    value: "fast".into(),
                    label: "Fast".into(),
                    description: None,
                }],
                default_values: Vec::new(),
                default_bool: None,
                min_items: None,
                max_items: None,
            },
            UserInputField {
                id: "token".into(),
                header: None,
                label: "Optional token".into(),
                description: None,
                kind: UserInputFieldKind::Text,
                required: false,
                allow_other: false,
                is_secret: true,
                options: Vec::new(),
                default_values: Vec::new(),
                default_bool: None,
                min_items: None,
                max_items: None,
            },
        ],
    });
    if let FieldDraft::SingleSelect { selected, .. } = &mut form.drafts[0] {
        *selected = Some(0);
    }
    assert!(matches!(
        form.try_submit(TuiLanguage::En),
        SubmitAttempt::NeedsOptionalConfirm
    ));
    assert!(form.confirm_blank_optional);

    // Editing clears confirmation flag.
    form.clear_confirm();
    assert!(!form.confirm_blank_optional);
    assert!(matches!(
        form.try_submit(TuiLanguage::En),
        SubmitAttempt::NeedsOptionalConfirm
    ));
    match form.try_submit(TuiLanguage::En) {
        SubmitAttempt::Ready(answers) => {
            assert_eq!(answers.len(), 1);
            assert_eq!(answers[0].field_id, "mode");
            assert_eq!(answers[0].values, vec!["fast"]);
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    // Secret field value is masked in rendered buffer.
    if let FieldDraft::Text { value } = &mut form.drafts[1] {
        *value = "super-secret-value".into();
    }
    state.apply_overview(HostOverview {
        workspaces: vec![WorkspaceOverview {
            id: "root".into(),
            path: PathBuf::from("."),
            role: Role::L1,
            parent: None,
        }],
        tasks: Vec::new(),
        sessions: vec![
            sample_session("parent", "root", Role::L1, None),
            sample_session("sibling", "root", Role::L1, None),
            sample_session("child", "root", Role::L3, Some("parent")),
        ],
        pending_dispatches: Vec::new(),
        batches: Vec::new(),
        locks: Vec::new(),
        undelivered_receipts: Vec::new(),
        diagnostics: BTreeMap::new(),
    });
    state.select_session("child".into());
    state
        .transcripts
        .get_mut("child")
        .unwrap()
        .pending_user_inputs
        .insert(UserInputId(1), form);
    let mut secret_buf = Buffer::empty(Rect::new(0, 0, 120, 36));
    ui::render(&state, &mut secret_buf);
    let secret_plain = render_buffer_plain(&secret_buf);
    assert!(secret_plain.contains("••••••"));
    assert!(!secret_plain.contains("super-secret-value"));

    // Level 1 fallback: child exits cleanly -> jumps to surviving parent.
    let mut ov = state.overview.clone();
    ov.sessions.retain(|s| s.session_id != "child");
    state.apply_overview(ov);
    assert_eq!(state.active_session_id.as_deref(), Some("parent"));

    // Level 2 fallback: parent exits cleanly -> jumps to surviving sibling in same workspace.
    let mut ov2 = state.overview.clone();
    ov2.sessions.retain(|s| s.session_id != "parent");
    state.apply_overview(ov2);
    assert_eq!(state.active_session_id.as_deref(), Some("sibling"));

    // Level 3 fallback: last session exits cleanly -> welcome empty state.
    let mut ov3 = state.overview.clone();
    ov3.sessions.clear();
    state.apply_overview(ov3);
    assert_eq!(state.active_session_id, None);
}

#[test]
fn kitty_keyboard_capability_guard_sequences_and_dumb_flag() {
    use anulus_tui::tty::{
        ENTER_SEQ_NO_MOUSE, KITTY_KB_POP_SEQ, KITTY_KB_PUSH_SEQ, TerminalGuard, build_enter_seq,
        build_exit_seq, guard_active, supports_kitty_keyboard_with_env,
    };

    assert!(supports_kitty_keyboard_with_env(|k| {
        (k == "GHOSTTY_RESOURCES_DIR").then(|| "/usr/share/ghostty".into())
    }));
    assert!(supports_kitty_keyboard_with_env(|k| {
        (k == "KITTY_WINDOW_ID").then(|| "1".into())
    }));
    for tp in [
        "ghostty",
        "kitty",
        "WezTerm",
        "alacritty",
        "foot",
        "iTerm.app",
        "rio",
    ] {
        assert!(
            supports_kitty_keyboard_with_env(|k| (k == "TERM_PROGRAM").then(|| tp.into())),
            "expected Kitty keyboard support for TERM_PROGRAM={tp}"
        );
    }
    assert!(!supports_kitty_keyboard_with_env(|k| match k {
        "GHOSTTY_RESOURCES_DIR" => Some("/usr/share/ghostty".into()),
        "TMUX" => Some("/tmp/tmux,1,0".into()),
        _ => None,
    }));
    for term in ["dumb", "linux"] {
        assert!(!supports_kitty_keyboard_with_env(|k| match k {
            "KITTY_WINDOW_ID" => Some("1".into()),
            "TERM" => Some(term.into()),
            _ => None,
        }));
    }
    assert!(!supports_kitty_keyboard_with_env(|_| None));

    let kitty_enter = build_enter_seq(true, true);
    assert!(kitty_enter.contains(KITTY_KB_PUSH_SEQ));
    assert!(kitty_enter.contains("\x1b[?1000h\x1b[?1006h"));
    assert!(!kitty_enter.contains("\x1b[?1002h"));
    assert!(build_exit_seq(true).contains(KITTY_KB_POP_SEQ));

    let no_mouse_enter = build_enter_seq(false, false);
    assert_eq!(no_mouse_enter, ENTER_SEQ_NO_MOUSE);
    assert!(!no_mouse_enter.contains("\x1b[?1000h"));
    assert!(!no_mouse_enter.contains(KITTY_KB_PUSH_SEQ));
    assert!(!build_exit_seq(false).contains(KITTY_KB_POP_SEQ));

    let mut dumb_guard = TerminalGuard::enter_with_options(true, true, true).unwrap();
    assert!(!guard_active(), "TERM=dumb must not set GUARD_ACTIVE");
    assert!(!dumb_guard.kitty_keyboard_enabled());
    dumb_guard.set_mouse_enabled(false).unwrap();
    assert!(!dumb_guard.is_mouse_enabled());
    dumb_guard.restore().unwrap();
    assert!(!guard_active());
}

#[test]
fn osc52_clipboard_encoding_tmux_dcs_truncation_and_linux_candidates() {
    use anulus_tui::tty::clipboard::{MAX_OSC52_BYTES, encode_osc52, linux_clipboard_candidates};

    let (plain, truncated) = encode_osc52("hello", false);
    assert!(!truncated);
    assert!(plain.starts_with("\x1b]52;c;"));
    assert!(plain.ends_with('\x07'));
    assert!(plain.contains("aGVsbG8="));

    let (tmux_seq, truncated) = encode_osc52("hello", true);
    assert!(!truncated);
    assert!(tmux_seq.starts_with("\x1bPtmux;\x1b\x1b]52;c;"));
    assert!(tmux_seq.ends_with("\x07\x1b\\"));

    let oversize = "中".repeat(MAX_OSC52_BYTES);
    let (capped, was_truncated) = encode_osc52(&oversize, false);
    assert!(was_truncated);
    assert!(capped.starts_with("\x1b]52;c;"));
    assert!(capped.ends_with('\x07'));
    let b64 = capped
        .strip_prefix("\x1b]52;c;")
        .unwrap()
        .strip_suffix('\x07')
        .unwrap();
    assert!(b64.len() <= (MAX_OSC52_BYTES / 3 + 1) * 4);

    let wayland_only = linux_clipboard_candidates(Some("wayland-0"), None);
    assert_eq!(wayland_only.len(), 1);
    assert_eq!(wayland_only[0].0, "wl-copy");
    let x11_only = linux_clipboard_candidates(None, Some(":0"));
    assert_eq!(
        x11_only.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
        vec!["xclip", "xsel"]
    );
}

#[test]
fn put_text_expands_tabs_and_preserves_grapheme_clusters() {
    let mut buf = Buffer::empty(Rect::new(0, 0, 24, 2));
    let style = Style::default();
    let end = ui::layout::put_text(&mut buf, 0, 0, 24, "a\tb\te\u{0301}👨‍👩‍👧‍👦", style);
    // "a"(1) + tab->col4(3 spaces) + "b"(1->col5) + tab->col8(3 spaces) + "é"(1) + family(2) = 11
    assert_eq!(end, 11);
    assert_eq!(buf[(0, 0)].symbol(), "a");
    assert_eq!(buf[(1, 0)].symbol(), " ");
    assert_eq!(buf[(3, 0)].symbol(), " ");
    assert_eq!(buf[(4, 0)].symbol(), "b");
    assert_eq!(buf[(8, 0)].symbol(), "e\u{0301}");
    assert_eq!(buf[(9, 0)].symbol(), "👨‍👩‍👧‍👦");
    assert_eq!(
        buf[(10, 0)].diff_option,
        ratatui_core::buffer::CellDiffOption::Skip
    );
    assert_eq!(ui::layout::display_width("a\tb\te\u{0301}👨‍👩‍👧‍👦"), 11);
}

#[test]
fn helix_theme_parsing_discovery_symlink_relative_and_ansi_mermaid() {
    use anulus_tui::{
        diagram::{
            DEFAULT_CELL_PX, DiagramCache, fallback::render_ascii_diagram, kitty::ImageRegistry,
        },
        theme::{discover_theme_options, load_theme_with_config_path, parse_theme_toml},
    };
    use std::collections::HashSet;

    let tmp = tempfile::tempdir().unwrap();
    let real_dir = tmp.path().join("real");
    let link_dir = tmp.path().join("link");
    fs::create_dir_all(real_dir.join("themes")).unwrap();
    fs::create_dir_all(&link_dir).unwrap();
    let real_cfg = real_dir.join("config.toml");
    fs::write(&real_cfg, "").unwrap();
    let link_cfg = link_dir.join("config.toml");
    std::os::unix::fs::symlink(&real_cfg, &link_cfg).unwrap();
    fs::write(
        real_dir.join("themes/noctalia.toml"),
        r##"
inherits = "catppuccin_mocha"
[palette]
bg = "#ffffff"
fg = "#111111"
accent = "#0044aa"
"##,
    )
    .unwrap();

    // Discovers noctalia from symlink target parent, and omits missing `custom`.
    let options = discover_theme_options(Some(&link_dir), Some(&link_cfg));
    assert!(options.contains(&"noctalia".to_owned()), "{options:?}");
    assert!(!options.contains(&"custom".to_owned()), "{options:?}");

    // Relative path `themes/noctalia.toml` resolves relative to config_dir / symlink target.
    let rel = load_theme_with_config_path("themes/noctalia.toml", Some(&link_dir), Some(&link_cfg));
    assert!(rel.warning.is_none(), "{:?}", rel.warning);
    assert_eq!(rel.theme.base, Color::Rgb(0xff, 0xff, 0xff));
    assert!(!rel.theme.is_dark);
    // Derived colors recomputed to WCAG AA >= 4.5.
    assert!(contrast_ratio(rel.theme.accent_on_fill, rel.theme.accent).unwrap() >= 4.5);
    assert!(contrast_ratio(rel.theme.fg, rel.theme.accent_wash).unwrap() >= 4.5);
    assert!(contrast_ratio(rel.theme.fg, rel.theme.chip_bg).unwrap() >= 4.5);
    assert!(contrast_ratio(rel.theme.fg, rel.theme.warn_wash).unwrap() >= 4.5);
    assert!(contrast_ratio(rel.theme.fg, rel.theme.ok_wash).unwrap() >= 4.5);
    assert!(contrast_ratio(rel.theme.fg, rel.theme.err_wash).unwrap() >= 4.5);
    assert!(contrast_ratio(rel.theme.fg_secondary, rel.theme.base).unwrap() >= 4.5);

    // Helix `[ui.*]`, `[markup.*]`, `[diagnostic.*]`, and unknown-key aggregation.
    let helix = parse_theme_toml(
        "helix_test",
        r##"
[palette]
paper = "#fafafa"
ink = "#112233"
[ui.background]
bg = "paper"
[ui.text]
fg = "ink"
[ui.selection]
bg = "#ddeeff"
[markup.heading]
fg = "#6622aa"
[diagnostic.error]
fg = "#aa1122"
[bogus.section]
fg = "#000000"
"##,
    );
    assert_eq!(helix.theme.base, Color::Rgb(0xfa, 0xfa, 0xfa));
    assert_eq!(helix.theme.fg, Color::Rgb(0x11, 0x22, 0x33));
    assert_eq!(helix.theme.row_active, Color::Rgb(0xdd, 0xee, 0xff));
    assert_eq!(helix.theme.heading, Color::Rgb(0x66, 0x22, 0xaa));
    assert_eq!(helix.theme.err, Color::Rgb(0xaa, 0x11, 0x22));
    assert!(
        helix
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("bogus.section"))
    );

    // ANSI theme refuses opaque dark-rectangle rasterization.
    let cache = DiagramCache::new();
    assert!(
        cache
            .render_graphics("flowchart LR\nA-->B", 40, DEFAULT_CELL_PX, &ansi())
            .is_none()
    );

    // ImageRegistry protects same-frame images from LRU eviction.
    let mut reg = ImageRegistry::new(2);
    reg.begin_frame();
    let id1 = reg.ensure_uploaded(1, 4, 2, b"a");
    let id2 = reg.ensure_uploaded(2, 4, 2, b"b");
    let id3 = reg.ensure_uploaded(3, 4, 2, b"c");
    assert_eq!(reg.len(), 3);
    let visible: HashSet<u32> = [id1, id3].into_iter().collect();
    reg.end_frame(&visible);
    assert_eq!(reg.len(), 2);
    let apc = String::from_utf8_lossy(&reg.take_pending_apc()).to_string();
    assert!(apc.contains(&format!("a=d,d=I,i={id2},")));
    assert!(!apc.contains(&format!("a=d,d=I,i={id1},")));

    // ASCII fallback keeps isolated graph node and marks >40 line truncation.
    let graph_with_iso = "flowchart LR\nA[Start] --> B[End]\nISO[Lonely]";
    let rendered = render_ascii_diagram(graph_with_iso).unwrap().join("\n");
    assert!(rendered.contains("Lonely"), "{rendered}");
    let mut long_graph = String::from("flowchart TD\n");
    for i in 0..45 {
        long_graph.push_str(&format!("  A{i} --> B{i}\n"));
    }
    let long_lines = render_ascii_diagram(&long_graph).unwrap();
    assert_eq!(
        long_lines.len(),
        40,
        "got {} lines:\n{}",
        long_lines.len(),
        long_lines.join("\n")
    );
    assert!(long_lines.last().unwrap().contains("… (+"));
}

#[test]
fn three_breakpoint_narrow_frames_hotzones_and_statusline_cleanliness() {
    let mut state = AppState::new(
        TuiLanguage::En,
        catppuccin_mocha(),
        TuiGraphicsProtocol::Auto,
        false,
        None,
        None,
    );
    let mut exited = sample_session("exit-1", "root", Role::L1, None);
    exited.protocol.state = SessionState::Exited;
    state.apply_overview(HostOverview {
        workspaces: vec![WorkspaceOverview {
            id: "root".into(),
            path: PathBuf::from("."),
            role: Role::L1,
            parent: None,
        }],
        tasks: Vec::new(),
        sessions: vec![exited],
        pending_dispatches: Vec::new(),
        batches: Vec::new(),
        locks: Vec::new(),
        undelivered_receipts: Vec::new(),
        diagnostics: BTreeMap::new(),
    });

    // 100x30 Dual English sidebar shows `+ New` even when focused.
    state.focus = anulus_tui::app::state::Focus::Sidebar;
    let mut b100 = Buffer::empty(Rect::new(0, 0, 100, 30));
    ui::render(&state, &mut b100);
    let p100 = render_buffer_plain(&b100);
    assert!(p100.contains("+ New"), "100x30 EN missing + New:\n{p100}");

    // 120x36 and 160x44 exited session buttons are complete without truncation.
    for (w, h) in [(120u16, 36u16), (160, 44)] {
        let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
        ui::render(&state, &mut buf);
        let plain = render_buffer_plain(&buf);
        assert!(plain.contains("Retry Connection"), "{w}x{h}:\n{plain}");
        assert!(plain.contains("Remove from List"), "{w}x{h}:\n{plain}");
    }

    // 40x14 Compact English top nav shows all 3 panes and statusline has no dangling `·`.
    state.viewport_cols = 40;
    state.viewport_rows = 14;
    state.compact_pane = CompactPane::Session;
    let mut b40 = Buffer::empty(Rect::new(0, 0, 40, 14));
    ui::render(&state, &mut b40);
    let p40 = render_buffer_plain(&b40);
    let first_line = p40.lines().next().unwrap_or("");
    assert!(first_line.contains("Workspaces"), "{first_line}");
    assert!(first_line.contains("Session"), "{first_line}");
    assert!(first_line.contains("Files"), "{first_line}");
    let status_line = p40.lines().last().unwrap_or("").trim_end();
    assert!(
        !status_line.ends_with('·'),
        "statusline ended with dangling separator: '{status_line}'"
    );

    // 40x14 Settings shows all 4 tabs and scrolls selected row 4 into view.
    state.overlay = Some(anulus_tui::app::state::OverlayState::Settings(
        anulus_tui::app::state::SettingsState {
            tab: anulus_tui::app::state::SettingsTab::Appearance,
            selected: 4,
            scroll: 0,
            tui_draft: anulus_core::TuiConfig::default(),
            host_draft: anulus_core::HostDaemonConfig::default(),
            theme_options: vec!["catppuccin_mocha".into()],
            tools: Vec::new(),
            profiles: BTreeMap::new(),
            profile_descriptions: BTreeMap::new(),
            routing_profile_idx: 0,
            routing_candidate_idx: 0,
            routing_scroll: 0,
            custom_theme_editor: None,
        },
    ));
    let mut sb40 = Buffer::empty(Rect::new(0, 0, 40, 14));
    ui::render(&state, &mut sb40);
    let sp40 = render_buffer_plain(&sb40);
    for lbl in ["Look", "Host", "Tools", "Route"] {
        assert!(sp40.contains(lbl), "missing tab {lbl} at 40x14:\n{sp40}");
    }
    assert!(
        sp40.contains("Edit Custom Theme"),
        "selected row 4 must scroll into view at 40x14:\n{sp40}"
    );

    // 40x14 Stats keeps all 4 time windows and all 3 export buttons visible.
    state.overlay = Some(anulus_tui::app::state::OverlayState::Stats(Box::default()));
    let mut st40 = Buffer::empty(Rect::new(0, 0, 40, 14));
    ui::render(&state, &mut st40);
    let stp40 = render_buffer_plain(&st40);
    for tok in ["7d", "15d", "30d", "All", "MD", "CSV", "JSON"] {
        assert!(stp40.contains(tok), "missing {tok} at 40x14:\n{stp40}");
    }

    // HitMap::pane_at uses reverse priority matching hit_test.
    let mut map = ui::layout::HitMap::default();
    map.push(
        Rect::new(0, 0, 20, 10),
        ui::layout::HitAction::FocusComposer,
    );
    map.push(Rect::new(5, 2, 10, 5), ui::layout::HitAction::FocusFiles);
    assert_eq!(map.pane_at(6, 3), Some(ui::layout::HitPane::Files));
}
