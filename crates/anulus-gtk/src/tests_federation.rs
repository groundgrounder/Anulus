use crate::{
    Options,
    i18n::{Key, Locale, LocaleGuard, text},
    location::Location,
    tests::run_on_test_gtk,
    worker::{self, Choices, PeerEntry},
};
use anulus_core::{
    AnulusHost, Config, Role,
    daemon::{
        DaemonServeOptions, MAX_REMOTE_FILE_BYTES, pair_client, query_status, serve_daemon,
        stop_daemon,
    },
    orchestrator::{HostOptions, SessionRequest},
};
use gtk4::{glib, prelude::*};
use libadwaita::{self as adw, prelude::*};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

fn pump_until(label: &str, timeout: Duration, mut ready: impl FnMut() -> bool) {
    let context = glib::MainContext::default();
    let deadline = Instant::now() + timeout;
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        context.iteration(false);
        thread::sleep(Duration::from_millis(5));
    }
}

fn collect_labels(root: &gtk4::Widget, out: &mut Vec<String>) {
    if let Ok(label) = root.clone().downcast::<gtk4::Label>() {
        out.push(label.text().to_string());
    }
    let mut child = root.first_child();
    while let Some(next) = child {
        collect_labels(&next, out);
        child = next.next_sibling();
    }
}

fn collect_buttons(root: &gtk4::Widget, out: &mut Vec<gtk4::Button>) {
    if let Ok(btn) = root.clone().downcast::<gtk4::Button>() {
        out.push(btn);
    }
    let mut child = root.first_child();
    while let Some(next) = child {
        collect_buttons(&next, out);
        child = next.next_sibling();
    }
}

fn collect_menu_actions(model: &gtk4::gio::MenuModel, out: &mut Vec<String>) {
    for i in 0..model.n_items() {
        if let Some(action) = model
            .item_attribute_value(i, "action", None)
            .and_then(|v| v.str().map(str::to_owned))
        {
            out.push(action);
        }
        if let Some(section) = model.item_link(i, "section") {
            collect_menu_actions(&section, out);
        }
        if let Some(submenu) = model.item_link(i, "submenu") {
            collect_menu_actions(&submenu, out);
        }
    }
}

fn has_menu_action(popover: &gtk4::PopoverMenu, prefix: &str, action_name: &str) -> bool {
    let Some(model) = popover.menu_model() else {
        return false;
    };
    let mut actions = Vec::new();
    collect_menu_actions(&model, &mut actions);
    let expected = format!("{prefix}.{action_name}");
    actions.iter().any(|action| action == &expected)
}

struct LoopbackTlsDaemon {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    config_path: PathBuf,
    data_dir: PathBuf,
    skills_dir: PathBuf,
    domain_dir: PathBuf,
    listen_addr: String,
    cert_sha256: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LoopbackTlsDaemon {
    fn start(host_id: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let l1_dir = root.join("l1");
        let domain_dir = root.join("domain");
        let repo_dir = root.join("repo");
        let data_dir = root.join("data");
        let skills_dir = root.join("skills");
        let cred_dir = root.join("creds");
        for dir in [
            &l1_dir,
            &domain_dir,
            &repo_dir,
            &data_dir,
            &skills_dir,
            &cred_dir,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        let mock = root.join("mock_protocol_engine.py");
        fs::write(
            &mock,
            include_str!("../../anulus-cli/tests/fixtures/mock_protocol_engine.py")
                .replace("EXAMPLE_ENGINE_VALUE", "EXAMPLE_API_KEY"),
        )
        .unwrap();
        let config_path = root.join("config.toml");
        let config_toml = format!(
            r#"
[level1]
id = "root"
path = "l1"

[[level2]]
id = "domain"
path = "domain"

[[level3]]
id = "repo"
path = "repo"
level2 = "domain"

[engines.example]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "interactive", "--cred-dir", {cred_dir:?}]
enforce_landlock = false

[profiles]
general = [{{ engine = "example" }}]

[host]
shared_daemon = true
idle_timeout_sec = 30
on_ui_close = "detach"
id = "{host_id}"

[host.network]
enabled = true
listen = "127.0.0.1:0"
"#
        );
        fs::write(&config_path, config_toml).unwrap();
        let config = Config::load(&config_path, &root).unwrap();
        let options =
            HostOptions::new(host_id, PathBuf::from("/usr/bin/false"), skills_dir.clone())
                .with_data_dir(data_dir.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let cfg_path_thread = config_path.clone();
        let root_thread = root.clone();
        let handle = thread::spawn(move || {
            let _ = serve_daemon(
                DaemonServeOptions {
                    config_path: cfg_path_thread,
                    home_dir: root_thread,
                    config,
                    options,
                    idle_timeout: Duration::from_secs(60),
                },
                || stop_flag.load(Ordering::Acquire),
            );
        });
        let deadline = Instant::now() + Duration::from_secs(8);
        let status = loop {
            if let Ok(status) = query_status(&config_path, &data_dir)
                && status.running
            {
                break status;
            }
            assert!(Instant::now() < deadline, "loopback daemon did not start");
            thread::sleep(Duration::from_millis(15));
        };
        let listen_addr = status.tls_listen_addr.expect("TLS listen address");
        let cert_sha256 = status.tls_cert_sha256.expect("TLS cert sha256");
        Self {
            _tmp: tmp,
            root,
            config_path,
            data_dir,
            skills_dir,
            domain_dir,
            listen_addr,
            cert_sha256,
            stop,
            handle: Some(handle),
        }
    }

    fn pair(&self, label: &str) -> String {
        let config = Config::load(&self.config_path, &self.root).unwrap();
        let bundle = pair_client(&self.config_path, &config, &self.data_dir, "node", label)
            .expect("pair loopback client");
        bundle.token
    }

    fn attach_local_shared(&self) -> Arc<AnulusHost> {
        let config = Config::load(&self.config_path, &self.root).unwrap();
        let options = HostOptions::new(
            "local-shared",
            PathBuf::from("/usr/bin/false"),
            self.skills_dir.clone(),
        )
        .with_data_dir(self.data_dir.clone());
        Arc::new(
            AnulusHost::attach_or_spawn(&self.config_path, &self.root, config, options)
                .expect("attach local shared daemon"),
        )
    }
}

impl Drop for LoopbackTlsDaemon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = stop_daemon(&self.config_path, &self.data_dir, Duration::from_secs(5));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn write_local_config(
    root: &Path,
    data_dir: &Path,
    peer: Option<(&str, &str, &str, &str)>,
    tls_enabled: bool,
) -> PathBuf {
    let l1_dir = root.join("l1");
    let domain_dir = root.join("domain");
    fs::create_dir_all(&l1_dir).unwrap();
    fs::create_dir_all(&domain_dir).unwrap();
    fs::create_dir_all(data_dir).unwrap();
    let config_path = root.join("config.toml");
    let peer_section = if let Some((peer_id, listen, cert_sha256, token)) = peer {
        let token_dir = data_dir.join("daemon/peer-tokens");
        fs::create_dir_all(&token_dir).unwrap();
        let token_path = token_dir.join(format!("{peer_id}.token"));
        fs::write(&token_path, token).unwrap();
        fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();
        format!(
            r#"
[peers.{peer_id}]
transport = "tls"
address = "{listen}"
cert_sha256 = "{cert_sha256}"
token_file = "daemon/peer-tokens/{peer_id}.token"
"#
        )
    } else {
        String::new()
    };
    let config_toml = format!(
        r#"
[level1]
id = "root"
path = "l1"

[[level2]]
id = "domain"
path = "domain"

[engines.example]
program = "true"
protocol = "acp"

[profiles]
general = [{{ engine = "example" }}]

[host]
shared_daemon = false
id = "local-ui"

[host.network]
enabled = {tls_enabled}
listen = "127.0.0.1:0"
{peer_section}
"#
    );
    fs::write(&config_path, config_toml).unwrap();
    config_path
}

fn new_test_app(suffix: &str) -> adw::Application {
    let app = adw::Application::builder()
        .application_id(format!("io.github.groundgrounder.Anulus.TestFed{suffix}"))
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gtk4::gio::Cancellable::NONE).unwrap();
    app
}

#[test]
fn federation_host_switcher_visibility_follows_peer_config() {
    run_on_test_gtk(|| {
        let _locale = LocaleGuard::enter(Locale::ZhHans);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let data_dir = home.join("data");
        let config_path = write_local_config(&home, &data_dir, None, false);
        let app = new_test_app("Switcher");
        let window = crate::window::Window::new(
            &app,
            Options {
                config: config_path,
                home,
                color: adw::ColorScheme::Default,
            },
        );
        window.widget.present();
        window.test_pause_auto_refresh();
        pump_until("local start finishes", Duration::from_secs(5), || {
            !window.test_host_switcher_visible()
                && window.test_middle_subtitle().is_empty()
                && window.test_overview().is_some()
        });
        assert!(!window.test_host_switcher_visible());

        let choices = Choices {
            profiles: vec!["general".to_owned()],
            engines: vec!["example".to_owned()],
            configured_peers: vec![
                PeerEntry {
                    peer_id: "alpha".to_owned(),
                    transport: "ssh".to_owned(),
                    target: "alpha.local".to_owned(),
                },
                PeerEntry {
                    peer_id: "beta".to_owned(),
                    transport: "tls".to_owned(),
                    target: "127.0.0.1:7432".to_owned(),
                },
            ],
            is_remote_peer: false,
            remote_peer_id: None,
        };
        window.test_apply_choices_federation(&choices);
        assert!(window.test_host_switcher_visible());
        assert_eq!(window.test_host_switcher_label(), text(Key::HostLocalLabel));
        assert_eq!(
            window.test_host_switcher_menu_labels(),
            vec![
                text(Key::HostLocalLabel).to_owned(),
                "alpha".to_owned(),
                "beta".to_owned()
            ]
        );

        let cleared = Choices {
            configured_peers: Vec::new(),
            ..choices
        };
        window.test_apply_choices_federation(&cleared);
        assert!(!window.test_host_switcher_visible());

        window.widget.close();
        window.test_shutdown(&app);
    });
}

#[test]
fn federation_loopback_tls_remote_browse_preview_and_settings_isolation() {
    run_on_test_gtk(|| {
        let _locale = LocaleGuard::enter(Locale::ZhHans);
        let remote = LoopbackTlsDaemon::start("remote-node");
        let token = remote.pair("gtk-test");

        // Populate remote session workspace files.
        let docs_dir = remote.domain_dir.join("docs");
        let src_dir = remote.domain_dir.join("src");
        fs::create_dir_all(&docs_dir).unwrap();
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(docs_dir.join("guide.md"), "# Remote Guide\n\nHello peer.\n").unwrap();
        fs::write(src_dir.join("main.rs"), "fn main() { let x = 42; }\n").unwrap();
        fs::write(remote.domain_dir.join("blob.bin"), b"\x00\xff\x01\x02").unwrap();
        let mut big_content = String::with_capacity(MAX_REMOTE_FILE_BYTES + 256);
        while big_content.len() < MAX_REMOTE_FILE_BYTES + 256 {
            big_content
                .push_str("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\n");
        }
        fs::write(remote.domain_dir.join("big.txt"), big_content.as_bytes()).unwrap();

        // Open a live session on the remote daemon directly via its shared socket.
        let local_shared = remote.attach_local_shared();
        assert!(local_shared.is_remote());
        assert!(!local_shared.is_remote_peer());
        let remote_session_id = local_shared
            .open_session(SessionRequest::new(
                Role::L2Interactive,
                "domain",
                "general",
            ))
            .expect("open session on remote daemon");

        // Local client configuration pointing to loopback TLS remote peer.
        let local_tmp = tempfile::tempdir().unwrap();
        let local_home = local_tmp.path().canonicalize().unwrap();
        let local_data = std::env::var_os("XDG_DATA_HOME")
            .map(|p| PathBuf::from(p).join("anulus"))
            .unwrap_or_else(|| local_home.join("data"));
        let local_config = write_local_config(
            &local_home,
            &local_data,
            Some((
                "remote_peer",
                &remote.listen_addr,
                &remote.cert_sha256,
                &token,
            )),
            false,
        );

        let app = new_test_app("Remote");
        let window = crate::window::Window::new(
            &app,
            Options {
                config: local_config.clone(),
                home: local_home.clone(),
                color: adw::ColorScheme::Default,
            },
        );
        window.widget.present();
        pump_until("local window ready", Duration::from_secs(5), || {
            assert!(
                window.widget.visible_dialog().is_none(),
                "unexpected dialog on local window start"
            );
            window.test_host_switcher_visible() && window.test_overview().is_some()
        });
        assert_eq!(
            window.test_host_switcher_menu_labels(),
            vec![
                text(Key::HostLocalLabel).to_owned(),
                "remote_peer".to_owned()
            ]
        );

        // Switch to remote TLS peer.
        window.switch_host(Some("remote_peer".to_owned()));
        pump_until("remote peer attached", Duration::from_secs(8), || {
            if let Some(dialog) = window.widget.visible_dialog() {
                let body = dialog
                    .downcast::<adw::AlertDialog>()
                    .map(|d| format!("{} :: {}", d.heading().unwrap_or_default(), d.body()))
                    .unwrap_or_default();
                panic!("switch_host failed with dialog: {body}");
            }
            window.is_remote_peer()
                && window.remote_peer_id().as_deref() == Some("remote_peer")
                && window.test_overview().is_some_and(|ov| {
                    ov.sessions
                        .iter()
                        .any(|s| s.session_id == remote_session_id)
                })
        });
        assert_eq!(window.test_host_switcher_label(), "remote_peer");
        assert!(window.test_middle_subtitle().contains("@remote_peer"));
        assert!(window.test_editor().test_is_remote_mode());

        // Browsing workspace with no active session shows empty remote prompt without reading local disk.
        let dummy_ws = anulus_core::WorkspaceOverview {
            id: "domain".to_owned(),
            path: PathBuf::from("/nonexistent/local/path"),
            role: Role::L2Interactive,
            parent: None,
        };
        window.browse_workspace(&dummy_ws);
        let mut empty_labels = Vec::new();
        collect_labels(
            window.test_editor().test_listing().upcast_ref(),
            &mut empty_labels,
        );
        assert!(
            empty_labels
                .iter()
                .any(|l| l == text(Key::RemoteNoSessionEmpty)),
            "expected remote no-session prompt, got {empty_labels:?}"
        );

        // Open settings in remote peer mode: pairing group MUST be hidden and external banner skipped.
        crate::settings::open(&window);
        pump_until("remote settings opened", Duration::from_secs(5), || {
            window.test_settings_controller().is_some()
        });
        let remote_ctrl = window.test_settings_controller().unwrap();
        assert!(!remote_ctrl.pairing_group_visible());
        assert!(!remote_ctrl.external_banner_visible());
        // Mutating local config.toml while in remote mode must NOT trigger external conflict banner.
        let prev_toml = fs::read_to_string(&local_config).unwrap();
        fs::write(&local_config, format!("{prev_toml}\n# external tweak\n")).unwrap();
        remote_ctrl.check_external_change();
        assert!(!remote_ctrl.external_banner_visible());
        fs::write(&local_config, prev_toml).unwrap();
        window.close_settings_dialog();
        pump_until("remote settings closed", Duration::from_secs(5), || {
            window.test_settings_controller().is_none()
        });

        // Select remote session -> right pane enters remote read-only tree mode.
        window.select(&remote_session_id);
        let editor = window.test_editor().clone();
        pump_until("remote directory loaded", Duration::from_secs(8), || {
            let mut labels = Vec::new();
            collect_labels(editor.test_listing().upcast_ref(), &mut labels);
            labels.iter().any(|l| l == "docs")
                && labels.iter().any(|l| l == "src")
                && labels.iter().any(|l| l == "blob.bin")
                && labels.iter().any(|l| l == "big.txt")
        });
        assert!(window.test_middle_subtitle().contains("@remote_peer"));

        // Verify remote context menu omits local-only actions.
        editor.test_open_remote_context_menu("docs/guide.md".to_owned(), false);
        let ctx_pop = editor.test_context_popover().expect("remote context menu");
        assert!(has_menu_action(&ctx_pop, "file-ctx", "copy-relative-path"));
        assert!(has_menu_action(&ctx_pop, "file-ctx", "insert-path"));
        assert!(!has_menu_action(&ctx_pop, "file-ctx", "open-externally"));
        assert!(!has_menu_action(&ctx_pop, "file-ctx", "reveal-in-files"));
        editor.dismiss_context_popover();

        // Unmappable local path must not open local disk.
        editor.open(Location {
            path: PathBuf::from("/etc/passwd"),
            line: None,
            col: None,
        });
        assert_eq!(editor.test_remote_rel_path(), None);

        // Preview Markdown file remotely.
        editor.open_remote("docs/guide.md".to_owned(), None, None);
        pump_until("remote markdown opened", Duration::from_secs(8), || {
            editor.test_remote_rel_path().as_deref() == Some("docs/guide.md")
                && editor.test_mode_stack_name().as_deref() == Some("preview")
        });
        assert!(!editor.test_mode_toggle_visible());
        assert!(!editor.test_save_visible());
        assert!(!editor.test_reveal_visible());
        assert!(!editor.test_external_visible());
        assert!(editor.test_list_button_visible());
        assert!(editor.test_is_read_only());
        assert!(!editor.test_remote_truncated_visible());
        assert_eq!(editor.test_header_title(), "guide.md");
        assert!(editor.test_header_subtitle().contains("@remote_peer"));
        // toggle_mode() and save() must be no-ops in remote mode.
        editor.toggle_mode();
        assert_eq!(editor.test_mode_stack_name().as_deref(), Some("preview"));

        // Preview code file remotely.
        editor.open_remote("src/main.rs".to_owned(), None, None);
        pump_until("remote source opened", Duration::from_secs(8), || {
            editor.test_remote_rel_path().as_deref() == Some("src/main.rs")
                && editor.test_mode_stack_name().as_deref() == Some("source")
        });
        assert!(editor.test_value().contains("fn main()"));
        assert!(editor.test_is_read_only());
        assert!(!editor.test_mode_toggle_visible());
        assert!(!editor.test_save_visible());
        assert!(!editor.test_reveal_visible());
        assert!(!editor.test_external_visible());
        assert!(editor.test_list_button_visible());

        // Preview binary file remotely (no external/reveal buttons).
        editor.open_remote("blob.bin".to_owned(), None, None);
        pump_until("remote binary opened", Duration::from_secs(8), || {
            editor.test_remote_rel_path().as_deref() == Some("blob.bin")
                && editor.test_mode_stack_name().as_deref() == Some("nontext")
        });
        assert!(!editor.test_external_visible());
        assert!(!editor.test_reveal_visible());
        assert!(editor.test_list_button_visible());

        // Preview > 2 MB truncated file remotely.
        editor.open_remote("big.txt".to_owned(), None, None);
        pump_until("remote truncated opened", Duration::from_secs(8), || {
            editor.test_remote_rel_path().as_deref() == Some("big.txt")
                && editor.test_remote_truncated_visible()
        });
        assert_eq!(editor.test_value().len(), MAX_REMOTE_FILE_BYTES);
        assert!(editor.test_is_read_only());

        // Switch back to local host: remote daemon session must stay alive and local mode is restored.
        window.switch_host(None);
        pump_until("switched back to local", Duration::from_secs(8), || {
            !window.is_remote_peer()
                && window.remote_peer_id().is_none()
                && !editor.test_is_remote_mode()
        });
        assert_eq!(window.test_host_switcher_label(), text(Key::HostLocalLabel));

        // Local read/edit/save capability is fully restored after switching back from a remote peer.
        let local_ws_tmp = tempfile::tempdir().unwrap();
        let local_root = local_ws_tmp.path().canonicalize().unwrap();
        let local_doc = local_root.join("local_after_switch.md");
        fs::write(&local_doc, "# Local After Switch\n\ninitial body\n").unwrap();
        editor.initialize_root(local_root.clone());
        editor.open(Location {
            path: local_doc.clone(),
            line: None,
            col: None,
        });
        pump_until("local file loaded", Duration::from_secs(5), || {
            editor.test_document_path().as_deref() == Some(local_doc.as_path())
                && editor.test_view_mode() == crate::editor::ViewMode::Preview
        });
        assert!(!editor.test_is_remote_mode());
        assert!(!editor.test_is_read_only());
        assert!(editor.test_mode_toggle_visible());
        assert!(editor.test_reveal_visible());
        if editor.test_view_mode() != crate::editor::ViewMode::Source {
            editor.toggle_mode();
        }
        pump_until("local source mode", Duration::from_secs(5), || {
            editor.test_view_mode() == crate::editor::ViewMode::Source
        });
        let edited_local = "# Local After Switch\n\nedited after switching back\n";
        editor.test_set_buffer_text(edited_local);
        let local_saved = Arc::new(AtomicBool::new(false));
        let local_saved_cb = local_saved.clone();
        editor.save_with_callback(move |ok| {
            assert!(ok, "local save failed");
            local_saved_cb.store(true, Ordering::Release);
        });
        pump_until("local file saved", Duration::from_secs(5), || {
            local_saved.load(Ordering::Acquire)
        });
        assert_eq!(fs::read_to_string(&local_doc).unwrap(), edited_local);
        assert!(!editor.is_dirty());

        let remote_ov = local_shared.overview_status().unwrap();
        assert!(
            remote_ov
                .sessions
                .iter()
                .any(|s| s.session_id == remote_session_id),
            "switching host must not kill remote session"
        );

        let _ = local_shared.kill_session(&remote_session_id);
        drop(local_shared);
        window.widget.close();
        window.test_shutdown(&app);
    });
}

fn run_pairing_lifecycle(window: &Rc<crate::window::Window>, data_dir: &Path) {
    // Open settings dialog and exercise pairing lifecycle.
    crate::settings::open(window);
    pump_until("settings opened", Duration::from_secs(5), || {
        window.test_settings_controller().is_some()
    });
    let ctrl = window.test_settings_controller().unwrap();
    assert!(ctrl.pairing_group_visible());

    // 1. Empty name validation error.
    ctrl.set_pairing_label("   ");
    ctrl.click_pairing_create();
    assert!(ctrl.pairing_error_visible());
    assert_eq!(ctrl.pairing_error_text(), text(Key::PairingLabelRequired));
    assert!(!ctrl.pairing_bundle_visible());

    // 2. Generate pairing credentials.
    ctrl.set_pairing_label("phone-one");
    ctrl.click_pairing_create();
    pump_until("pairing bundle generated", Duration::from_secs(5), || {
        ctrl.pairing_bundle_visible() && ctrl.pairing_bundle_token().is_some()
    });
    let token = ctrl.pairing_bundle_token().unwrap();
    let client_id = ctrl.pairing_bundle_client_id().unwrap();
    assert!(!token.is_empty());

    // Debug representation of PairingBundleView must redact plaintext token.
    let bundle_view = worker::PairingBundleView {
        host_id: "h".to_owned(),
        listen: "127.0.0.1:7432".to_owned(),
        cert_sha256: "abc".to_owned(),
        client_id: client_id.clone(),
        label: "phone-one".to_owned(),
        token: token.clone(),
    };
    let debug_str = format!("{bundle_view:?}");
    assert!(!debug_str.contains(&token));
    assert!(debug_str.contains("[redacted]"));

    // clients.json on disk must NOT contain the plaintext token.
    let clients_json = fs::read_to_string(data_dir.join("daemon/clients.json")).unwrap();
    assert!(!clients_json.contains(&token));
    assert!(clients_json.contains(&client_id));

    // 3. Revoke active client -> hides revoke button & clears one-time bundle.
    ctrl.trigger_revoke_client(client_id.clone());
    pump_until("client revoked", Duration::from_secs(5), || {
        ctrl.pairing_clients_snapshot()
            .iter()
            .any(|c| c.client_id == client_id && c.revoked)
    });
    assert!(!ctrl.pairing_bundle_visible());
    assert!(ctrl.pairing_bundle_token().is_none());
    let mut buttons = Vec::new();
    collect_buttons(ctrl.pairing_clients_list().upcast_ref(), &mut buttons);
    assert!(
        !buttons
            .iter()
            .any(|b| b.label().as_deref() == Some(text(Key::PairingRevokeBtn))),
        "revoked client row must hide revoke button"
    );

    // 4. Generate another client and verify closing dialog clears in-memory token.
    ctrl.set_pairing_label("tablet-two");
    ctrl.click_pairing_create();
    pump_until(
        "second pairing bundle generated",
        Duration::from_secs(5),
        || ctrl.pairing_bundle_visible() && ctrl.pairing_bundle_token().is_some(),
    );
    window.close_settings_dialog();
    pump_until("settings closed", Duration::from_secs(5), || {
        window.test_settings_controller().is_none()
    });
    assert!(ctrl.pairing_bundle_token().is_none());
}

#[test]
fn federation_pairing_lifecycle_local_and_shared_daemon() {
    run_on_test_gtk(|| {
        let _locale = LocaleGuard::enter(Locale::ZhHans);
        let shared = LoopbackTlsDaemon::start("shared-local");
        let shared_host = shared.attach_local_shared();
        assert!(shared_host.is_remote());
        assert!(!shared_host.is_remote_peer());

        // Phase A: standalone in-process local host (!is_remote() && !is_remote_peer()).
        let standalone_tmp = tempfile::tempdir().unwrap();
        let standalone_home = standalone_tmp.path().canonicalize().unwrap();
        let standalone_data_dir = standalone_home.join("data");
        let standalone_config =
            write_local_config(&standalone_home, &standalone_data_dir, None, false);
        let app = new_test_app("Pairing");
        let window = crate::window::Window::new(
            &app,
            Options {
                config: standalone_config,
                home: standalone_home.clone(),
                color: adw::ColorScheme::Default,
            },
        );
        window.widget.present();
        pump_until("initial window started", Duration::from_secs(5), || {
            window.test_overview().is_some()
        });
        let standalone_context = Arc::new(AtomicBool::new(false));
        let standalone_context_cb = standalone_context.clone();
        let standalone_home_ctx = standalone_home.clone();
        let standalone_data_ctx = standalone_data_dir.clone();
        let standalone_probe = Arc::new(AtomicBool::new(false));
        let standalone_probe_cb = standalone_probe.clone();
        window.worker.call(
            move |state| {
                let host = state
                    .host
                    .as_deref()
                    .expect("initial window must have an in-process host");
                assert!(!host.is_remote());
                assert!(!host.is_remote_peer());
                standalone_probe_cb.store(true, Ordering::Release);
                state.set_test_federation_context(
                    standalone_home_ctx,
                    Some(standalone_data_ctx),
                    "standalone-local".to_owned(),
                    Vec::new(),
                );
            },
            move |()| standalone_context_cb.store(true, Ordering::Release),
        );
        pump_until("standalone context bound", Duration::from_secs(5), || {
            standalone_context.load(Ordering::Acquire)
        });
        assert!(
            standalone_probe.load(Ordering::Acquire),
            "standalone host flags were not verified"
        );
        run_pairing_lifecycle(&window, &standalone_data_dir);

        // Phase B: local shared daemon host (is_remote() && !is_remote_peer()).
        let cfg_path = shared.config_path.clone();
        let home = shared.root.clone();
        let data_dir = shared.data_dir.clone();
        let shared_clone = shared_host.clone();
        let injected = Arc::new(AtomicBool::new(false));
        let injected_cb = injected.clone();
        window.worker.call(
            move |state| {
                state.host = Some(shared_clone);
                state.config_path = cfg_path;
                state.set_test_federation_context(
                    home,
                    Some(data_dir),
                    "shared-local".to_owned(),
                    Vec::new(),
                );
            },
            move |()| injected_cb.store(true, Ordering::Release),
        );
        pump_until("shared host injected", Duration::from_secs(5), || {
            injected.load(Ordering::Acquire)
        });
        run_pairing_lifecycle(&window, &shared.data_dir);

        drop(shared_host);
        window.widget.close();
        window.test_shutdown(&app);
    });
}
