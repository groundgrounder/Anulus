use super::*;
use serde_json::Value;
use std::path::Path;
use syn::parse::Parser;
use syn::visit::{self, Visit};

const ISOLATION: &str = "GTK tests require private Xvfb. Run tools/test-linux.sh.";

fn isolated(
    wayland: bool,
    display: bool,
    marker: bool,
    backend: Option<&str>,
) -> Result<bool, &'static str> {
    if wayland || (display && (!marker || backend != Some("x11"))) {
        return Err(ISOLATION);
    }
    Ok(display)
}

fn run_on_test_gtk(test_fn: impl FnOnce() + Send + 'static) {
    match isolated(
        std::env::var_os("WAYLAND_DISPLAY").is_some(),
        std::env::var_os("DISPLAY").is_some(),
        std::env::var("ANULUS_GTK_ISOLATED_TEST").as_deref() == Ok("1"),
        std::env::var("GDK_BACKEND").ok().as_deref(),
    ) {
        Ok(true) => {}
        Ok(false) => {
            eprintln!("{}", ISOLATION);
            return;
        }
        Err(message) => panic!("{message}"),
    }

    type GtkJob = Box<dyn FnOnce() + Send>;
    static GTK_TX: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Sender<GtkJob>>> =
        std::sync::OnceLock::new();

    let tx = GTK_TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<GtkJob>();
        std::thread::spawn(move || {
            libadwaita::init().expect("initialize private X11 GTK session");
            while let Ok(job) = rx.recv() {
                job();
                let ctx = glib::MainContext::default();
                while ctx.pending() {
                    ctx.iteration(false);
                }
            }
        });
        std::sync::Mutex::new(tx)
    });

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    tx.lock()
        .unwrap()
        .send(Box::new(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test_fn));
            let _ = done_tx.send(outcome);
        }))
        .expect("send GTK test job");
    if let Err(payload) = done_rx.recv().expect("receive GTK test result") {
        std::panic::resume_unwind(payload);
    }
}

#[test]
fn isolation_rejects_real_wayland_and_unmarked_x11_before_initializing() {
    assert!(isolated(true, true, false, None).is_err());
    assert!(isolated(true, true, true, Some("x11")).is_err());
    assert!(isolated(false, true, false, Some("x11")).is_err());
    assert!(isolated(false, true, true, Some("wayland")).is_err());
    assert_eq!(isolated(false, false, false, None), Ok(false));
    assert_eq!(isolated(false, true, true, Some("x11")), Ok(true));
}

fn glossary() -> Value {
    serde_json::from_str(include_str!("../../../tools/copy-glossary.json")).unwrap()
}

fn contains_any(value: &str, terms: &Value) -> bool {
    terms
        .as_array()
        .unwrap()
        .iter()
        .any(|term| value.contains(term.as_str().unwrap()))
}

fn copy_rules(glossary: &Value, key: &str, value: &str) -> [bool; 4] {
    let exceptions = glossary["key_allowlists"].get(key).is_some();
    let diagnostic = glossary["diagnostic_scope_prefixes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|prefix| key.starts_with(prefix.as_str().unwrap()));
    let terms = exceptions
        || !contains_any(value, &glossary["forbidden"])
            && !glossary["preferred"]
                .as_object()
                .unwrap()
                .values()
                .any(|synonyms| contains_any(value, synonyms))
            && (diagnostic || !contains_any(value, &glossary["diagnostic_terms"]));
    let named_label = glossary["single_point_key_suffixes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|suffix| key.ends_with(suffix.as_str().unwrap()));
    let label = named_label || (value.chars().count() <= 16 && !value.ends_with('。'));
    let point = !label
        || glossary["single_point_allowlist"].get(key).is_some()
        || !contains_any(value, &glossary["single_point_label_patterns"]);
    let han = |ch: char| ('\u{3400}'..='\u{9fff}').contains(&ch);
    let chars: Vec<_> = value.chars().collect();
    let spaces = !chars.windows(2).any(|pair| {
        han(pair[0]) && pair[1].is_ascii_alphanumeric()
            || han(pair[1]) && pair[0].is_ascii_alphanumeric()
    }) && !chars.windows(4).any(|group| {
        group[1..3] == [' ', ' ']
            && (han(group[0]) && group[3].is_ascii_alphanumeric()
                || han(group[3]) && group[0].is_ascii_alphanumeric())
    });
    let short_phrase = value.chars().count() <= 16
        && !value
            .strip_suffix('。')
            .unwrap_or(value)
            .contains(['。', '？', '！']);
    let punct = !value.contains(['“', '”', '磅'])
        && !["……", "...", "KiB", "MiB", "ＫＢ", "ＭＢ"]
            .iter()
            .any(|part| value.contains(part))
        && (!(named_label || short_phrase) || !value.ends_with('。'))
        && spaces;
    let direction = !contains_any(value, &glossary["forbidden_directions"])
        && (!key.ends_with("Menu") || !value.contains("Ctrl+") && !value.contains("Alt+"));
    [terms, point, punct, direction]
}

#[test]
fn copy_lint_checks_terms_labels_punctuation_and_layout_with_negative_cases() {
    let glossary = glossary();
    for section in ["single_point_allowlist", "key_allowlists"] {
        for (key, reason) in glossary[section].as_object().unwrap() {
            assert!(
                reason
                    .as_str()
                    .is_some_and(|reason| !reason.trim().is_empty())
            );
            assert!(i18n::RESOURCES.iter().any(|(_, actual, _)| key == actual));
        }
    }
    for (_, key, value) in i18n::RESOURCES {
        assert_eq!(
            copy_rules(&glossary, key, value),
            [true; 4],
            "{key}: {value}"
        );
    }
    for (rule, key, value) in [
        (0, "Label", "一键保存"),
        (0, "Label", "工作空间"),
        (0, "Info", "GTK4"),
        (1, "Label", "设置与统计"),
        (2, "Message", "读取2 KiB..."),
        (2, "Message", "“文件”"),
        (2, "Label", "保存。"),
        (2, "FileEmpty", "此文件夹为空。"),
        (2, "NoStats", "暂无记录。"),
        (2, "Message", "模型  GPT"),
        (3, "Message", "请从右上角选择文件。"),
        (3, "Menu", "保存（Ctrl+S）"),
    ] {
        assert!(!copy_rules(&glossary, key, value)[rule], "{value}");
    }
    assert!(copy_rules(&glossary, "DiagVersion", "GTK4")[0]);
}

#[derive(Default)]
struct UiLiterals {
    keys: std::collections::BTreeSet<String>,
    violations: Vec<String>,
}

impl UiLiterals {
    fn inspect(&mut self, expression: &syn::Expr) {
        match expression {
            syn::Expr::Lit(lit) => {
                if let syn::Lit::Str(value) = &lit.lit {
                    let value = value.value();
                    if value.chars().any(char::is_alphabetic) {
                        self.violations.push(value);
                    }
                }
            }
            syn::Expr::Call(call) => {
                let local = matches!(call.func.as_ref(), syn::Expr::Path(path)
                    if path.path.segments.last().is_some_and(|segment| segment.ident == "text"));
                if !local {
                    for arg in &call.args {
                        self.inspect(arg);
                    }
                }
            }
            syn::Expr::Reference(reference) => self.inspect(&reference.expr),
            _ => {}
        }
    }
}

impl<'ast> Visit<'ast> for UiLiterals {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if !node.attrs.iter().any(|attribute| {
            attribute.path().is_ident("cfg")
                && attribute
                    .parse_args::<syn::Ident>()
                    .is_ok_and(|ident| ident == "test")
        }) {
            visit::visit_item_mod(self, node);
        }
    }

    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        let segments = node.path.segments.iter().collect::<Vec<_>>();
        if segments.len() == 2 && segments[0].ident == "Key" {
            self.keys.insert(segments.last().unwrap().ident.to_string());
        }
        visit::visit_expr_path(self, node);
    }

    fn visit_lit_str(&mut self, lit: &'ast syn::LitStr) {
        if lit
            .value()
            .chars()
            .any(|ch| ('\u{3400}'..='\u{9fff}').contains(&ch))
        {
            self.violations.push(lit.value());
        }
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if matches!(
            node.method.to_string().as_str(),
            "set_text"
                | "set_label"
                | "title"
                | "set_title"
                | "set_body"
                | "set_tooltip_text"
                | "set_subtitle"
                | "subtitle"
                | "initial_name"
                | "set_description"
                | "add_response"
        ) {
            for arg in node
                .args
                .iter()
                .skip(usize::from(node.method == "add_response"))
            {
                self.inspect(arg);
            }
        }
        visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = node.func.as_ref() {
            let end = path
                .path
                .segments
                .iter()
                .rev()
                .take(2)
                .map(|part| part.ident.to_string())
                .collect::<Vec<_>>();
            let pair = end.iter().map(String::as_str).collect::<Vec<_>>();
            if matches!(
                pair.as_slice(),
                ["with_label", _]
                    | [
                        "new",
                        "Label" | "AlertDialog" | "Toast" | "Expander" | "StringList"
                    ]
            ) {
                for arg in &node.args {
                    self.inspect(arg);
                }
            }
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        // Most UI macros take comma-separated ordinary Rust expressions.
        if let Ok(expressions) =
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated
                .parse2(node.tokens.clone())
        {
            for expression in expressions {
                self.visit_expr(&expression);
            }
            return;
        }
        // GTK clone! adds capture attributes before its closure.
        if node
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "clone")
        {
            let tokens: Vec<_> = node.tokens.clone().into_iter().collect();
            for (index, token) in tokens.iter().enumerate() {
                if token.to_string() == "move"
                    && let Ok(expression) =
                        syn::parse2::<syn::Expr>(tokens[index..].iter().cloned().collect())
                {
                    self.visit_expr(&expression);
                    return;
                }
            }
        }
    }
}

fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|suffix| suffix == "rs")
            && path.file_name().is_none_or(|file| file != "tests.rs")
        {
            out.push(path);
        }
    }
}

#[test]
fn copy_lint_checks_resources_and_source_with_negative_cases() {
    let mut visitor = UiLiterals::default();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&dir, &mut files);
    assert!(
        files
            .iter()
            .any(|path| path.components().any(|c| c.as_os_str() == "markdown")),
        "copy lint must cover src/markdown/**"
    );
    assert!(
        files
            .iter()
            .any(|path| path.components().any(|c| c.as_os_str() == "chat")),
        "copy lint must cover src/chat/**"
    );
    for path in files {
        visitor.visit_file(&syn::parse_file(&std::fs::read_to_string(path).unwrap()).unwrap());
    }
    assert!(visitor.violations.is_empty(), "{:?}", visitor.violations);
    let expected = i18n::RESOURCES
        .iter()
        .map(|(_, name, _)| (*name).to_string())
        .collect();
    assert_eq!(visitor.keys, expected);
    let mut fixture = UiLiterals::default();
    fixture.visit_file(
        &syn::parse_file(
            r#"fn demo() {
        label.set_text("Hello");
        let _output = "散落文案";
        let _known = text(Key::Existing);
    }"#,
        )
        .unwrap(),
    );
    assert_eq!(fixture.violations, ["Hello", "散落文案"]);
    assert!(fixture.keys.contains("Existing"));
    assert!(!fixture.keys.contains("Missing"));
}

#[derive(Default)]
struct IconCollector {
    icons: std::collections::BTreeSet<String>,
}

impl<'ast> Visit<'ast> for IconCollector {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if !node.attrs.iter().any(|attribute| {
            attribute.path().is_ident("cfg")
                && attribute
                    .parse_args::<syn::Ident>()
                    .is_ok_and(|ident| ident == "test")
        }) {
            visit::visit_item_mod(self, node);
        }
    }

    fn visit_lit_str(&mut self, lit: &'ast syn::LitStr) {
        let value = lit.value();
        if value.ends_with("-symbolic")
            && value
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        {
            self.icons.insert(value);
        }
    }
}

fn find_icon_in_dirs(icon_name: &str, roots: &[std::path::PathBuf]) -> bool {
    let target = format!("{icon_name}.svg");
    fn walk(dir: &Path, target: &str) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if walk(&path, target) {
                    return true;
                }
            } else if path.file_name().and_then(|n| n.to_str()) == Some(target) {
                return true;
            }
        }
        false
    }
    roots.iter().any(|root| walk(&root.join("icons"), &target))
}

#[test]
fn icon_names_exist_in_adwaita_theme() {
    let mut collector = IconCollector::default();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&dir, &mut files);
    for path in files {
        collector.visit_file(&syn::parse_file(&std::fs::read_to_string(path).unwrap()).unwrap());
    }
    assert!(!collector.icons.is_empty());

    let mut roots = Vec::new();
    for var in ["ANULUS_TEST_DATA_DIRS", "XDG_DATA_DIRS"] {
        if let Some(val) = std::env::var_os(var) {
            for part in std::env::split_paths(&val) {
                if part.join("icons").is_dir() {
                    roots.push(part);
                }
            }
        }
    }
    assert!(
        !roots.is_empty(),
        "no icon theme directories found in ANULUS_TEST_DATA_DIRS / XDG_DATA_DIRS"
    );
    let missing: Vec<_> = collector
        .icons
        .into_iter()
        .filter(|icon| !find_icon_in_dirs(icon, &roots))
        .collect();
    assert!(
        missing.is_empty(),
        "missing Adwaita symbolic icons: {missing:?}"
    );
}

#[test]
fn paths_syntax_and_external_editing() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (input, file, line, col) in [
        ("src/main.rs:18:2", "src/main.rs", Some(18), Some(2)),
        ("~/demo.py:8", "demo.py", Some(8), None),
        (
            "file:///tmp/file%20name.py#L4",
            "/tmp/file name.py",
            Some(4),
            None,
        ),
        (
            "file://localhost/tmp/plain.txt:3",
            "/tmp/plain.txt",
            Some(3),
            None,
        ),
    ] {
        let result = location::location(input, root, root).unwrap();
        assert_eq!(result.path, root.join(file));
        assert_eq!((result.line, result.col), (line, col));
    }
    assert!(location::location("https://example.test/secret", root, root).is_none());
    assert!(location::location("file://host/tmp/demo", root, root).is_none());
    let path = root.join("a b'c.rs");
    let argv = shell_words::split(&location::quoted_files([path.as_path()])).unwrap();
    assert_eq!(argv, [path.to_str().unwrap()]);
    assert!(location::quoted_files([Path::new("unsafe\rname")]).is_empty());

    // Auto-detected workspace paths ignore URLs, numbers, ratios, and version strings.
    let sample = "查看 src/main.rs:12 与 01-preview.md，版本 v0.2.0 进度 1/2 比例 3.14 以及 https://example.test/foo.rs 与 l3_report=/tmp/report.md。";
    let detected: Vec<_> = location::find_paths(sample, Some(root))
        .into_iter()
        .map(|item| item.raw)
        .collect();
    assert_eq!(
        detected,
        vec!["src/main.rs:12", "01-preview.md", "/tmp/report.md"]
    );
    for (file, value) in [
        ("a.rs", "fn build() {}"),
        ("a.yaml", "name: true"),
        ("a.toml", "[plan]"),
        ("a.json", "{\"valid\": true}"),
        ("a.md", "# note"),
        ("a.py", "def run():"),
        ("a.ts", "export const value = 42"),
        ("a.sh", "# comment"),
    ] {
        assert!(!syntax::spans(Path::new(file), value).is_empty(), "{file}");
    }
    let rust_lifetimes =
        "impl<'a> Demo<'a> {\n    fn show<'b>(&'a self, text: &'b str) -> char { 'x' }\n}\n";
    let rust_spans = syntax::spans(Path::new("life.rs"), rust_lifetimes);
    let strings: Vec<_> = rust_spans
        .iter()
        .filter(|(token, _, _)| *token == syntax::Token::String)
        .map(|(_, start, end)| rust_lifetimes[*start..*end].to_owned())
        .collect();
    assert_eq!(strings, vec!["'x'"]);
    assert!(
        rust_spans
            .iter()
            .any(|(token, start, end)| *token == syntax::Token::Keyword
                && &rust_lifetimes[*start..*end] == "fn")
    );
    let escaped_chars = "let a = '\\n'; let b = '\\u{41}'; let c: &'static str = \"ok\";\n";
    let escaped_strings: Vec<_> = syntax::spans(Path::new("chars.rs"), escaped_chars)
        .into_iter()
        .filter(|(token, _, _)| *token == syntax::Token::String)
        .map(|(_, start, end)| escaped_chars[start..end].to_owned())
        .collect();
    assert_eq!(escaped_strings, vec!["'\\n'", "'\\u{41}'", "\"ok\""]);

    assert_eq!(sidebar::batch_caption(1, 2), "并行批次 1/2");
    assert!(!sidebar::batch_caption(1, 2).contains("  "));

    let session_base = anulus_core::SessionOverview {
        session_id: "sess_1".into(),
        label: Some("  前端审校  ".into()),
        role: anulus_core::Role::L2Interactive,
        workspace: "area".into(),
        cwd: root.to_path_buf(),
        engine: "custom-cli".into(),
        model: Some("model-v1".into()),
        requested_model: None,
        job_id: None,
        task_id: None,
        governance_workspace: None,
        parent_session_id: None,
        parent_job_id: None,
        handoff_origin: None,
        batch_id: None,
        waiting_reply: false,
        protocol: anulus_core::ProtocolSessionOverview {
            protocol: anulus_core::ProtocolKind::Acp,
            state: anulus_core::agent::SessionState::Ready,
            pending_approvals: Vec::new(),
            pending_inbox_count: 0,
            queued_user_turns: Vec::new(),
            permission_mode: anulus_core::agent::PermissionMode::Interactive,
            permission_locked: false,
            can_switch_permission_live: true,
            controls: anulus_core::agent::SessionControls::default(),
            active_turn: None,
            capabilities: None,
            engine_session_id: None,
            exit: None,
        },
    };
    assert_eq!(
        sidebar::session_display_name(&session_base, false),
        "前端审校"
    );
    assert_eq!(window::empty_header_title(), ("Anulus", ""));
    assert_eq!(
        window::header_title(&session_base),
        (
            "前端审校".to_owned(),
            "area · 二级工作区 · custom-cli · model-v1".to_owned()
        )
    );
    assert!(!window::can_sign_off(&session_base));

    let mut unlabeled = session_base.clone();
    unlabeled.label = Some("   ".into());
    assert_eq!(
        sidebar::session_display_name(&unlabeled, false),
        "custom-cli"
    );
    assert_eq!(
        window::header_title(&unlabeled),
        (
            "custom-cli".to_owned(),
            "area · 二级工作区 · custom-cli · model-v1".to_owned()
        )
    );
    let mut no_model = unlabeled.clone();
    no_model.model = None;
    no_model.requested_model = None;
    assert_eq!(
        window::header_title(&no_model),
        (
            "custom-cli".to_owned(),
            "area · 二级工作区 · custom-cli".to_owned()
        )
    );

    let mut l3_task = unlabeled.clone();
    l3_task.role = anulus_core::Role::L3;
    l3_task.task_id = Some("TASK-1".into());
    assert!(window::can_sign_off(&l3_task));

    let mut verify_task = unlabeled.clone();
    verify_task.role = anulus_core::Role::Verify;
    verify_task.task_id = Some("TASK-1".into());
    assert!(window::can_sign_off(&verify_task));
    assert_eq!(
        window::header_title(&verify_task),
        (
            "独立验收 · TASK-1".to_owned(),
            "area · 独立验收 · custom-cli · model-v1".to_owned()
        )
    );

    let mut handoff = unlabeled;
    handoff.role = anulus_core::Role::L2Handoff;
    handoff.workspace = "target".into();
    handoff.task_id = Some("HO-1234abcd".into());
    handoff.handoff_origin = Some("origin".into());
    assert_eq!(i18n::role(anulus_core::Role::L2Handoff), "跨区受理");
    assert_eq!(
        sidebar::session_display_name(&handoff, false),
        "跨区受理 · origin"
    );
    assert_eq!(
        sidebar::session_display_name(&handoff, true),
        "跨区受理 · target"
    );
    assert_eq!(
        window::header_title(&handoff),
        (
            "跨区受理 · origin".to_owned(),
            "target · 跨区受理 · custom-cli · model-v1".to_owned()
        )
    );
    assert!(!window::can_sign_off(&handoff));

    assert_eq!(views::format_grouped(0u64), "0");
    assert_eq!(views::format_grouped(7u64), "7");
    assert_eq!(views::format_grouped(999u64), "999");
    assert_eq!(views::format_grouped(1_000u64), "1,000");
    assert_eq!(views::format_grouped(106_459u64), "106,459");
    assert_eq!(views::format_grouped(1_000_000u128), "1,000,000");
    assert_eq!(views::format_grouped(12_345_678_901u128), "12,345,678,901");

    let ws_root = Path::new("/ws/area");
    assert_eq!(
        editor::header_titles(None, None, false),
        ("文件".to_owned(), String::new())
    );
    assert_eq!(
        editor::header_titles(Some(ws_root), None, false),
        ("area".to_owned(), String::new())
    );
    assert_eq!(
        editor::header_titles(Some(ws_root), Some(Path::new("/ws/area/src.rs")), false),
        ("src.rs".to_owned(), "area".to_owned())
    );
    assert_eq!(
        editor::header_titles(Some(ws_root), Some(Path::new("/ws/area/src.rs")), true),
        ("• src.rs".to_owned(), "area".to_owned())
    );
    assert_eq!(
        editor::header_titles(
            Some(ws_root),
            Some(Path::new("/ws/area/src/ui/window.rs")),
            false
        ),
        ("window.rs".to_owned(), "src/ui".to_owned())
    );
    assert_eq!(
        editor::header_titles(
            Some(ws_root),
            Some(Path::new("/ws/area/src/ui/window.rs")),
            true
        ),
        ("• window.rs".to_owned(), "src/ui".to_owned())
    );
    assert_eq!(
        editor::header_titles(Some(ws_root), Some(Path::new("/other/dir/note.md")), true),
        ("• note.md".to_owned(), "/other/dir".to_owned())
    );
    assert_eq!(
        editor::file_icon_name(Path::new("src"), true),
        "folder-symbolic"
    );
    assert_eq!(
        editor::file_icon_name(Path::new("src/main.rs"), false),
        "document-properties-symbolic"
    );
    assert_eq!(
        editor::file_icon_name(Path::new("config.toml"), false),
        "document-properties-symbolic"
    );
    assert_eq!(
        editor::file_icon_name(Path::new("README.md"), false),
        "text-x-generic-symbolic"
    );

    let real_file = root.join("demo.rs");
    fs::write(&real_file, "fn main() {}\n").unwrap();
    let dotted = root.join("./demo.rs");
    let link = root.join("demo-link.rs");
    std::os::unix::fs::symlink(&real_file, &link).unwrap();
    assert_eq!(
        editor::normalize_path(&dotted),
        editor::normalize_path(&real_file)
    );
    assert_eq!(
        editor::normalize_path(&link),
        editor::normalize_path(&real_file)
    );
    assert_eq!(
        editor::normalize_path(&root.join("missing/./sub/../file.rs")),
        root.join("missing/file.rs")
    );
    fs::write(&path, "initial").unwrap();
    assert_eq!(
        editor::write_if_current(&path, "old", "edit").unwrap(),
        Some("initial".into())
    );
    assert_eq!(
        editor::write_if_current(&path, "initial", "edit").unwrap(),
        None
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "edit");
    assert!(!editor::launch_external(None, &path).unwrap());
    let output = root.join("args");
    let command = [
        "sh".into(),
        "-c".into(),
        "printf '%s' \"$2\" > \"$1\"".into(),
        "editor".into(),
        output.display().to_string(),
    ];
    assert!(editor::launch_external(Some(&command), &path).unwrap());
    wait_until(|| fs::read_to_string(&output).ok().as_deref() == path.to_str());
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while !ready() {
        assert!(std::time::Instant::now() < deadline, "fixture timed out");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn xvfb_chat_composer_centering_ime_guard_cancel_and_file_drop() {
    run_on_test_gtk(|| {
        install_test_css_once();
        let submitted = Rc::new(RefCell::new(Vec::<String>::new()));
        let cancelled = Rc::new(std::cell::Cell::new(0usize));
        let composer = chat::composer::ChatComposer::new(
            Rc::new({
                let submitted = submitted.clone();
                move |text| submitted.borrow_mut().push(text)
            }),
            Rc::new({
                let cancelled = cancelled.clone();
                move || cancelled.set(cancelled.get() + 1)
            }),
        );

        let win = gtk4::Window::builder()
            .default_width(680)
            .default_height(220)
            .child(&composer.widget)
            .build();
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            composer.card.width() > 300 && composer.card.height() > 28
        });
        pump_gtk_for(std::time::Duration::from_millis(60));

        // Single-line composer card must stay compact (no 40px scrollbar slider inflation) and vertically centered.
        let card_h = composer.card.height();
        assert!(
            (34..=56).contains(&card_h),
            "single-line composer card height out of compact range: {card_h}px"
        );
        let input_bounds = composer
            .input_scroll
            .compute_bounds(&composer.card)
            .expect("input bounds");
        let btn_bounds = composer
            .send_stop_btn
            .compute_bounds(&composer.card)
            .expect("send button bounds");
        let input_mid = input_bounds.y() + input_bounds.height() * 0.5;
        let btn_mid = btn_bounds.y() + btn_bounds.height() * 0.5;
        assert!(
            (input_mid - btn_mid).abs() <= 3.5,
            "composer input ({input_mid:.1}) and action button ({btn_mid:.1}) are not vertically centered"
        );

        // Placeholder hides on IME preedit and non-empty text.
        assert!(composer.placeholder_label.is_visible());
        composer.set_ime_preediting_for_test(true);
        assert!(!composer.placeholder_label.is_visible());
        composer.set_ime_preediting_for_test(false);
        assert!(composer.placeholder_label.is_visible());

        // FileList drag-drop quotes paths with spaces and quotes safely.
        let files =
            gtk4::gdk::FileList::from_array(&[gio::File::for_path("/tmp/sample ' file.rs")]);
        assert!(composer.insert_files(&files));
        assert_eq!(
            shell_words::split(&composer.text()).unwrap(),
            ["/tmp/sample ' file.rs"]
        );
        assert!(!composer.placeholder_label.is_visible());

        // Clicking send submits and clears buffer.
        composer.send_stop_btn.emit_clicked();
        assert_eq!(submitted.borrow().len(), 1);
        assert!(composer.text().is_empty());

        // Busy state swaps to media-playback-stop-symbolic and clicks trigger cancel, not submit.
        composer.set_busy(true);
        assert!(composer.is_busy());
        assert_eq!(
            composer.send_stop_btn.icon_name().as_deref(),
            Some("media-playback-stop-symbolic")
        );
        composer.send_stop_btn.emit_clicked();
        assert_eq!(cancelled.get(), 1);
        assert_eq!(submitted.borrow().len(), 1);

        composer.set_busy(false);
        assert_eq!(
            composer.send_stop_btn.icon_name().as_deref(),
            Some("go-up-symbolic")
        );
        win.close();
    });
}

#[test]
fn xvfb_chat_approval_row_trace_group_and_streaming_markdown_convergence() {
    use anulus_core::agent::{
        ApprovalDecision, ApprovalDisposition, ApprovalId, ApprovalOption, ApprovalOptionKind,
        ApprovalRequest, ItemId, StructuredContent, ToolUpdate, TurnId, TurnStatus, TurnUsage,
        UsageScope,
    };

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let decisions = Rc::new(RefCell::new(Vec::<(ApprovalId, ApprovalDecision)>::new()));
        let opened = Rc::new(RefCell::new(Vec::<location::Location>::new()));

        // 1. ApprovalRow with AllowAlways offers 3 buttons, guards double-click, and collapses on resolve.
        let req_always = ApprovalRequest {
            id: ApprovalId(7),
            turn: TurnId(1),
            item: None,
            title: Some("git status --short".into()),
            options: vec![
                ApprovalOption {
                    kind: ApprovalOptionKind::AllowOnce,
                    label: "Allow".into(),
                },
                ApprovalOption {
                    kind: ApprovalOptionKind::AllowAlways,
                    label: "Always".into(),
                },
                ApprovalOption {
                    kind: ApprovalOptionKind::RejectOnce,
                    label: "Deny".into(),
                },
            ],
        };
        let row = chat::cards::ApprovalRow::new(
            &req_always,
            Rc::new({
                let decisions = decisions.clone();
                move |id, dec| decisions.borrow_mut().push((id, dec))
            }),
        );
        assert_eq!(row.buttons().len(), 3);
        row.buttons()[0].emit_clicked();
        row.buttons()[0].emit_clicked();
        row.buttons()[1].emit_clicked();
        assert_eq!(
            decisions.borrow().as_slice(),
            [(ApprovalId(7), ApprovalDecision::AllowOnce)]
        );
        assert!(row.buttons().iter().all(|b| !b.is_sensitive()));
        row.resolve(ApprovalDisposition::Allowed);
        assert!(row.is_resolved());
        assert!(!row.actions_visible());
        assert!(row.label_text().contains("已允许"));
        assert!(row.label_text().contains("git status --short"));

        // 2. ApprovalRow without AllowAlways renders only AllowOnce + Deny (2 buttons).
        let req_basic = ApprovalRequest {
            id: ApprovalId(8),
            turn: TurnId(1),
            item: None,
            title: Some("echo test".into()),
            options: vec![
                ApprovalOption {
                    kind: ApprovalOptionKind::AllowOnce,
                    label: "Allow".into(),
                },
                ApprovalOption {
                    kind: ApprovalOptionKind::RejectOnce,
                    label: "Deny".into(),
                },
            ],
        };
        let basic_row = chat::cards::ApprovalRow::new(&req_basic, Rc::new(|_, _| {}));
        assert_eq!(basic_row.buttons().len(), 2);

        // 3. AssistantTurnCard streaming -> MarkdownSurface (Compact) convergence + TraceGroup collapse.
        let style_mgr = libadwaita::StyleManager::default();
        for (dark, scheme) in [
            (false, libadwaita::ColorScheme::ForceLight),
            (true, libadwaita::ColorScheme::ForceDark),
        ] {
            style_mgr.set_color_scheme(scheme);
            let card = chat::cards::AssistantTurnCard::new(
                dir.path().to_path_buf(),
                dir.path().to_path_buf(),
                dark,
                540.0,
                Rc::new({
                    let opened = opened.clone();
                    move |loc| opened.borrow_mut().push(loc)
                }),
                Rc::new(|_, _| {}),
            );
            let scroller = window::scroll(&card.widget);
            let win = gtk4::Window::builder()
                .default_width(600)
                .default_height(680)
                .child(&scroller)
                .build();
            win.present();

            card.append_thought(ItemId(1), "检查架构文档");
            card.upsert_tool(&ToolUpdate {
                turn: TurnId(1),
                item: ItemId(2),
                kind: Some("command".into()),
                title: Some("cargo test".into()),
                status: Some("completed".into()),
                structured_content: vec![StructuredContent("\"ok\"".into())],
            });
            let trace = card.trace_group().expect("trace group created");
            assert_eq!(trace.step_count(), 2);
            assert!(trace.is_expanded());

            card.add_approval(&req_basic);
            assert!(card.approval_row(ApprovalId(8)).is_some());
            assert!(card.resolve_approval(ApprovalId(8), ApprovalDisposition::Denied));
            assert!(card.approval_row(ApprovalId(8)).unwrap().is_resolved());

            card.append_text("## 结论\n\n");
            card.append_text("请查看 src/main.rs:12。\n\n```rust\nfn ok() {}\n```\n\n```mermaid\nflowchart LR\n  A[起] --> B[止]\n```\n");
            assert!(card.stream_label().is_visible());
            assert!(card.surface().is_none());

            card.finalize(
                TurnStatus::Completed,
                Some("confirmed-model"),
                Some(&TurnUsage {
                    input: Some(120),
                    output: Some(45),
                    cache_read: None,
                    cache_write: None,
                    reasoning: None,
                    total: Some(165),
                    cost: None,
                    scope: UsageScope::Turn,
                }),
            );
            assert!(!trace.is_expanded());
            assert_eq!(trace.summary_text(), "已完成 2 步");

            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                card.surface().is_some_and(|s| s.widget.height() > 100)
            });
            let surface = card.surface().expect("compact markdown surface mounted");
            assert_eq!(surface.widget.margin_start(), 0);
            assert_eq!(surface.widget.margin_end(), 0);
            assert_eq!(surface.code_cards().len(), 1);
            assert!(
                surface.code_cards()[0].widget.height() >= 72,
                "assistant single-line CodeBlockCard collapsed: {}px",
                surface.code_cards()[0].widget.height()
            );
            assert_eq!(surface.diagrams().len(), 1);
            assert!(!surface.diagrams()[0].is_fallback());
            assert!(
                surface.widget.height() < 900,
                "assistant Compact MarkdownSurface bloated: {}px",
                surface.widget.height()
            );

            // Auto-detected plain path `src/main.rs:12` inside Markdown paragraph activates callback.
            let para_label = surface.rich_views()[0].labels()[1];
            para_label.emit_by_name::<bool>("activate-link", &[&"src/main.rs:12"]);
            card.teardown();
            win.close();
        }
        style_mgr.set_color_scheme(libadwaita::ColorScheme::Default);
        assert!(
            opened
                .borrow()
                .iter()
                .any(|loc| loc.path == dir.path().join("src/main.rs") && loc.line == Some(12))
        );
    });
}

#[test]
fn xvfb_chat_session_view_replays_events_and_gates_cold_resume() {
    use anulus_core::{
        HostSessionEvent, TurnOrigin,
        agent::{
            Adapter, AgentEvent, Capabilities, EngineSessionId, ExitOutcome, ModelProvenance,
            SessionIdentity, TurnId, TurnStatus,
        },
    };

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let worker = worker::Worker::new();

        for (can_load, expect_resume_visible) in [(true, true), (false, false)] {
            let view = chat::ChatSessionView::new(
                &worker,
                "sess-unit".into(),
                dir.path().to_path_buf(),
                dir.path().to_path_buf(),
                Rc::new(|_| {}),
                Rc::new(|_| {}),
            );
            view.apply_event(HostSessionEvent::Agent(AgentEvent::Ready {
                identity: SessionIdentity {
                    adapter: Adapter::Acp,
                    engine_session_id: EngineSessionId("ext-42".into()),
                    model: ModelProvenance::default(),
                },
                capabilities: Capabilities {
                    load_session: can_load,
                    ..Capabilities::default()
                },
            }));
            view.apply_event(HostSessionEvent::TurnSubmitted {
                turn: TurnId(1),
                text: "你好".into(),
                origin: TurnOrigin::User,
            });
            assert!(view.composer().is_busy());
            view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnFinished {
                turn: TurnId(1),
                status: TurnStatus::Completed,
                usage: None,
                resolved_model: None,
            }));
            assert!(!view.composer().is_busy());
            view.apply_event(HostSessionEvent::Agent(AgentEvent::Exited(ExitOutcome {
                code: Some(0),
                signal: None,
                requested: false,
                group_reaped: true,
            })));
            assert!(view.exited_bar_visible());
            assert_eq!(view.resume_button_visible(), expect_resume_visible);
            assert!(view.turn_card(TurnId(1)).is_some());
            view.teardown();
        }
    });
}

const RICH_MARKDOWN_FIXTURE: &str = "\
---
title: 设计评审
owner: anulus
tags:
  - preview
  - mermaid
---

# 一级标题

## 二级标题

### 三级标题

#### 四级标题

##### 五级标题

###### 六级标题

普通段落包含 **加粗**、*斜体*、~~删除线~~、`inline_code`，以及原样保留的公式 $E = mc^2$ 与 $$a^2 + b^2 = c^2$$。

请查看 [外部文档](https://example.test/docs) 与 [本地源码](src/main.rs:12:4)。

- [x] 已完成任务
- [ ] 待完成任务
  - 嵌套无序子项
1. 第一步
2. 第二步

> [!NOTE]
> 这是说明提示框。

> [!TIP] 小贴士
> 支持自定义标题。

> [!IMPORTANT]
> 重要提醒内容。

> [!WARNING]
> 注意事项内容。

> [!CAUTION]
> 高风险警示内容。

```rust
fn compute(x: i32) -> i32 {
    x + 42
}
```

| 名称 | 状态 | 进度 |
| :--- | :---: | ---: |
| 解析器 | **就绪** | `100%` |
| [链接项](notes.md#L5) | 进行中 | 80% |

```mermaid
flowchart LR
    A[开始] --> B[渲染]
```

```mermaid
flowchart TD
    Broken -->
```

```python
def streaming_preview():
    return \"unclosed\"";

#[test]
fn markdown_prepare_is_pure_in_memory_and_covers_all_gfm_blocks() {
    fn assert_send<T: Send>() {}
    assert_send::<markdown::PreparedMarkdown>();

    let dir = tempfile::tempdir().unwrap();
    let engine = markdown::shared_diagram_engine();
    let prepared = markdown::prepare_markdown(
        RICH_MARKDOWN_FIXTURE,
        false,
        markdown::RenderOptions {
            style: markdown::RenderStyle::Document,
            dark: false,
            content_width: 520.0,
            base_dir: Some(dir.path().to_path_buf()),
        },
        engine.as_ref(),
    );
    // Pure in-memory preparation must never write temporary files into the workspace directory.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

    assert_eq!(
        prepared.document.frontmatter,
        vec![
            ("title".to_owned(), "设计评审".to_owned()),
            ("owner".to_owned(), "anulus".to_owned()),
            ("tags".to_owned(), "preview, mermaid".to_owned()),
        ]
    );

    let mut heading_levels = std::collections::BTreeSet::new();
    let mut callout_kinds = Vec::new();
    let mut saw_math_literal = false;
    let mut saw_tasks = (false, false);
    let mut saw_table = false;
    let mut saw_unclosed_code = false;
    let mut diagram_count = 0usize;

    for block in &prepared.document.blocks {
        match block {
            markdown::parser::ParsedBlock::RichText(rich) => {
                for para in &rich.paragraphs {
                    if let Some(level) = para.heading_level {
                        heading_levels.insert(level);
                    }
                }
                if rich.text.contains("$E = mc^2$") && rich.text.contains("$$a^2 + b^2 = c^2$$") {
                    saw_math_literal = true;
                }
                if rich.text.contains("☑ 已完成任务") {
                    saw_tasks.0 = true;
                }
                if rich.text.contains("☐ 待完成任务") {
                    saw_tasks.1 = true;
                }
            }
            markdown::parser::ParsedBlock::Callout(callout) => {
                callout_kinds.push(callout.kind);
            }
            markdown::parser::ParsedBlock::Code(code) => {
                if !code.closed && code.language.as_deref() == Some("python") {
                    saw_unclosed_code = true;
                }
            }
            markdown::parser::ParsedBlock::Table(table) => {
                saw_table = true;
                assert_eq!(
                    table.alignments,
                    vec![
                        markdown::parser::TableAlignment::Left,
                        markdown::parser::TableAlignment::Center,
                        markdown::parser::TableAlignment::Right,
                    ]
                );
                assert_eq!(table.headers.len(), 3);
                assert_eq!(table.rows.len(), 2);
            }
            markdown::parser::ParsedBlock::Diagram(_) => {
                diagram_count += 1;
            }
            markdown::parser::ParsedBlock::Rule => {}
        }
    }

    assert_eq!(heading_levels, (1..=6).collect());
    assert_eq!(
        callout_kinds,
        vec![
            markdown::theme::CalloutKind::Note,
            markdown::theme::CalloutKind::Tip,
            markdown::theme::CalloutKind::Important,
            markdown::theme::CalloutKind::Warning,
            markdown::theme::CalloutKind::Caution,
        ]
    );
    assert!(saw_math_literal, "math delimiters must remain literal text");
    assert_eq!(saw_tasks, (true, true));
    assert!(saw_table);
    assert!(saw_unclosed_code);
    assert_eq!(diagram_count, 2);
    assert_eq!(prepared.diagram_results.len(), 2);
    assert!(prepared.diagram_results[0].is_ok());
    assert!(prepared.diagram_results[1].is_err());

    // Streaming unclosed mermaid fence safely degrades to code block rather than crashing or flashing errors.
    let streaming_mermaid =
        markdown::parser::parse_document("```mermaid\nflowchart TD\n  A -->", false);
    assert!(matches!(
        streaming_mermaid.blocks.as_slice(),
        [markdown::parser::ParsedBlock::Code(code)] if !code.closed && code.language.as_deref() == Some("mermaid")
    ));

    // Link resolution & expanded syntax languages.
    assert_eq!(
        markdown::resolve_link_target("https://example.test/docs", Some(dir.path())),
        Some(markdown::LinkTarget::ExternalUri(
            "https://example.test/docs".into()
        ))
    );
    assert_eq!(
        markdown::resolve_link_target("src/main.rs:12:4", Some(dir.path())),
        Some(markdown::LinkTarget::LocalPath {
            path: dir.path().join("src/main.rs"),
            line: Some(12),
            col: Some(4),
        })
    );
    assert_eq!(
        markdown::resolve_link_target("notes.md#L5", Some(dir.path())),
        Some(markdown::LinkTarget::LocalPath {
            path: dir.path().join("notes.md"),
            line: Some(5),
            col: None,
        })
    );
    for (lang, snippet) in [
        ("sql", "SELECT id FROM tasks WHERE active = 1;"),
        ("cpp", "int main() { return 0; }"),
        ("go", "func main() { var x = 1 }"),
        ("html", "<div class=\"ok\">hi</div>"),
        ("css", "color: #fff;"),
        ("nix", "let x = true; in x"),
        ("mermaid", "flowchart TD\n  %% note\n  A --> B"),
    ] {
        assert!(
            !syntax::spans_for_language(Some(lang), snippet).is_empty(),
            "syntax spans missing for {lang}"
        );
    }

    // Editor routing rules.
    assert_eq!(
        editor::preview_kind(Path::new("README.md")),
        Some(editor::PreviewKind::Markdown)
    );
    assert_eq!(
        editor::preview_kind(Path::new("guide.markdown")),
        Some(editor::PreviewKind::Markdown)
    );
    assert_eq!(
        editor::preview_kind(Path::new("arch.mmd")),
        Some(editor::PreviewKind::Mermaid)
    );
    assert_eq!(
        editor::preview_kind(Path::new("flow.mermaid")),
        Some(editor::PreviewKind::Mermaid)
    );
    assert_eq!(editor::preview_kind(Path::new("main.rs")), None);
    assert_eq!(
        editor::initial_view_mode(Path::new("README.md"), None),
        editor::ViewMode::Preview
    );
    assert_eq!(
        editor::initial_view_mode(Path::new("README.md"), Some(10)),
        editor::ViewMode::Source
    );
    assert_eq!(
        editor::initial_view_mode(Path::new("arch.mmd"), None),
        editor::ViewMode::Preview
    );
    assert_eq!(
        editor::initial_view_mode(Path::new("main.rs"), None),
        editor::ViewMode::Source
    );
}

#[test]
fn xvfb_markdown_surface_mounts_document_and_compact_and_callbacks() {
    run_on_test_gtk(|| {
        let dir = tempfile::tempdir().unwrap();
        let engine = markdown::shared_diagram_engine();

        let opened_paths = Rc::new(RefCell::new(Vec::new()));
        let opened_uris = Rc::new(RefCell::new(Vec::new()));
        let callbacks = markdown::MarkdownCallbacks {
            on_open_path: Some(Rc::new({
                let opened_paths = opened_paths.clone();
                move |path, line, col| opened_paths.borrow_mut().push((path, line, col))
            })),
            on_open_uri: Some(Rc::new({
                let opened_uris = opened_uris.clone();
                move |uri| opened_uris.borrow_mut().push(uri)
            })),
        };

        for style in [
            markdown::RenderStyle::Document,
            markdown::RenderStyle::Compact,
        ] {
            let prepared = markdown::prepare_markdown(
                RICH_MARKDOWN_FIXTURE,
                false,
                markdown::RenderOptions {
                    style,
                    dark: false,
                    content_width: 480.0,
                    base_dir: Some(dir.path().to_path_buf()),
                },
                engine.as_ref(),
            );
            let surface = markdown::mount_prepared(prepared, engine.clone(), callbacks.clone());
            if style == markdown::RenderStyle::Compact {
                assert_eq!(surface.widget.margin_start(), 0);
                assert_eq!(surface.widget.margin_end(), 0);
                assert!(!surface.rich_views().is_empty());
                for view in surface.rich_views() {
                    assert_eq!(view.left_margin(), 0);
                    assert_eq!(view.right_margin(), 0);
                    assert_eq!(view.widget.margin_start(), 0);
                    assert_eq!(view.widget.margin_end(), 0);
                    for label in view.labels() {
                        assert!(label.is_selectable());
                        assert!(label.wraps());
                        assert_eq!(label.margin_end(), 0);
                    }
                }
            }
            assert!(!surface.rich_views().is_empty());
            for view in surface.rich_views() {
                for label in view.labels() {
                    assert!(label.uses_markup());
                    assert!(
                        !label.text().is_empty(),
                        "label markup failed to parse into visible text: {}",
                        label.label()
                    );
                }
            }
            assert_eq!(surface.code_cards().len(), 2);
            assert_eq!(surface.tables().len(), 1);
            assert_eq!(surface.diagrams().len(), 2);
            assert!(!surface.diagrams()[0].is_fallback());
            assert!(surface.diagrams()[0].canvas().has_scene());
            assert!(surface.diagrams()[1].is_fallback());

            if style == markdown::RenderStyle::Document
                && let Some(header) = surface.code_cards()[0].widget.first_child()
                && let Some(copy_btn) = header
                    .last_child()
                    .and_then(|widget| widget.downcast::<gtk4::Button>().ok())
            {
                copy_btn.emit_clicked();
                assert_eq!(
                    copy_btn.icon_name().as_deref(),
                    Some("object-select-symbolic")
                );
            }

            let scroller = window::scroll(&surface.widget);
            let win = gtk4::Window::builder()
                .default_width(560)
                .default_height(640)
                .child(&scroller)
                .build();
            win.present();
            surface.apply_theme(true);
            let context = glib::MainContext::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
            while std::time::Instant::now() < deadline {
                while context.pending() {
                    context.iteration(false);
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            surface.apply_theme(false);
            win.close();
        }

        markdown::dispatch_link("https://example.test/docs", Some(dir.path()), &callbacks);
        markdown::dispatch_link("src/main.rs:9:2", Some(dir.path()), &callbacks);
        assert_eq!(
            opened_uris.borrow().as_slice(),
            ["https://example.test/docs"]
        );
        assert_eq!(
            opened_paths.borrow().as_slice(),
            [(dir.path().join("src/main.rs"), Some(9), Some(2))]
        );
    });
}

#[test]
fn xvfb_editor_preview_lifecycle_dirty_preservation_and_external_sync() {
    run_on_test_gtk(|| {
        let dir = tempfile::tempdir().unwrap();
        let md_path = dir.path().join("guide.md");
        let mmd_path = dir.path().join("flow.mmd");
        std::fs::write(
            &md_path,
            "# 标题\n\n第一段\n\n```mermaid\nflowchart LR\n  A[起] --> B[止]\n```\n",
        )
        .unwrap();
        std::fs::write(
            &mmd_path,
            "sequenceDiagram\n  A->>B: ping\n  B-->>A: pong\n",
        )
        .unwrap();

        let worker = worker::Worker::new();
        let win = gtk4::Window::builder()
            .default_width(640)
            .default_height(520)
            .build();
        let right_toggle = gtk4::ToggleButton::new();
        let editor = editor::Editor::new(&worker, &win, &right_toggle);
        win.set_child(Some(&editor.widget));
        win.present();
        let context = glib::MainContext::default();
        let pump = || {
            while context.pending() {
                context.iteration(false);
            }
        };

        editor.open(location::Location {
            path: md_path.clone(),
            line: None,
            col: None,
        });
        wait_until(|| {
            pump();
            editor.test_view_mode() == editor::ViewMode::Preview && editor.test_surface().is_some()
        });
        assert!(editor.test_mode_toggle_visible());
        assert!(!editor.test_is_dirty());

        // Switch to source, edit, switch back to preview: dirty indicator preserved & live buffer rendered.
        editor.toggle_mode();
        assert_eq!(editor.test_view_mode(), editor::ViewMode::Source);
        editor.test_set_buffer_text("# 修改后的标题\n\n未落盘内容\n");
        pump();
        assert!(editor.test_is_dirty());
        assert!(editor.test_header_title().starts_with("• "));

        editor.toggle_mode();
        wait_until(|| {
            pump();
            editor.test_view_mode() == editor::ViewMode::Preview
                && editor.test_surface().is_some_and(|surface| {
                    surface
                        .rich_views()
                        .iter()
                        .any(|view| view.plain_text().contains("未落盘内容"))
                })
        });
        assert!(editor.test_is_dirty());
        assert!(editor.test_header_title().starts_with("• "));

        // External modification while dirty shows conflict banner in preview mode without discarding.
        editor.test_file_changed("# 外部修改\n".to_owned());
        assert!(editor.test_banner_visible());
        assert_eq!(editor.test_view_mode(), editor::ViewMode::Preview);

        // Re-opening same markdown file with :line jumps straight to source mode.
        editor.open(location::Location {
            path: md_path.clone(),
            line: Some(2),
            col: None,
        });
        assert_eq!(editor.test_view_mode(), editor::ViewMode::Source);

        // Clean external sync on standalone .mmd preserves Preview mode.
        let right_toggle2 = gtk4::ToggleButton::new();
        let editor2 = editor::Editor::new(&worker, &win, &right_toggle2);
        win.set_child(Some(&editor2.widget));
        editor2.open(location::Location {
            path: mmd_path.clone(),
            line: None,
            col: None,
        });
        wait_until(|| {
            pump();
            editor2.test_view_mode() == editor::ViewMode::Preview
                && editor2.test_surface().is_some_and(|surface| {
                    surface
                        .diagrams()
                        .first()
                        .is_some_and(|card| !card.is_fallback() && card.canvas().has_scene())
                })
        });
        editor2.test_file_changed("flowchart TD\n  X[更新] --> Y[完成]\n".to_owned());
        wait_until(|| {
            pump();
            editor2.test_view_mode() == editor::ViewMode::Preview
                && editor2.test_surface().is_some()
        });
        assert!(!editor2.test_banner_visible());
        win.close();
    });
}

const PREVIEW_DOC_FIXTURE: &str = "\
---
title: 预览引擎概览
owner: Anulus
---

# 预览引擎概览

- [x] 22 类原生 Mermaid 矢量渲染
- [ ] 下一棒接入中栏对话气泡

> [!TIP] 渲染说明
> 纯内存矢量绘制，支持深浅色切换与相对路径跳转。

```rust
fn render(dark: bool) -> &'static str {
    if dark { \"dark\" } else { \"light\" }
}
```

| 组件 | 对齐 | 状态 |
| :--- | :---: | ---: |
| 表格 | 居中 | 100% |
| 图表 | 矢量 | 就绪 |

```mermaid
flowchart LR
    A[源码] --> B[解析] --> C[渲染]
```

```mermaid
sequenceDiagram
    participant U as 用户
    participant E as 引擎
    U->>E: 请求预览
    E-->>U: 返回场景
```
";

fn install_test_css_once() {
    static CSS_INSTALLED: std::sync::Once = std::sync::Once::new();
    CSS_INSTALLED.call_once(|| {
        let css = gtk4::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        if let Some(display) = gtk4::gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &css,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
}

fn pump_gtk_for(duration: std::time::Duration) {
    let context = glib::MainContext::default();
    let deadline = std::time::Instant::now() + duration;
    while std::time::Instant::now() < deadline {
        while context.pending() {
            context.iteration(false);
        }
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    while context.pending() {
        context.iteration(false);
    }
}

fn assert_dirty_preview_layout_compact(
    surface: &markdown::MarkdownSurface,
    expected_style: markdown::RenderStyle,
    label: &str,
) -> (i32, i32, i32) {
    let rich_views = surface.rich_views();
    assert!(
        rich_views.len() >= 3,
        "{label}: expected at least 3 rich views (H1, multi-line prose, callout body), got {}",
        rich_views.len()
    );

    let h1_view = &rich_views[0];
    assert_eq!(h1_view.plain_text().trim(), "LIVE_EDIT_HEADING");
    let h1_w = h1_view.widget.width();
    let h1_h = h1_view.widget.height();
    let (_, h1_nat_h, _, _) = h1_view
        .widget
        .measure(gtk4::Orientation::Vertical, h1_w.max(300));
    let (_, h1_pref) = h1_view.widget.preferred_size();
    assert!(
        h1_w > 240,
        "{label}: H1 block should have realistic allocated width, got {h1_w}"
    );
    assert!(
        h1_h > 0 && h1_h < 100,
        "{label}: single-line H1 rich block height bloated: allocated={h1_h}px (width={h1_w}px, nat={h1_nat_h}px, pref={}px)",
        h1_pref.height()
    );
    assert!(
        h1_nat_h > 0 && h1_nat_h < 100,
        "{label}: single-line H1 measured height-for-width bloated: {h1_nat_h}px"
    );

    let multi_view = &rich_views[1];
    assert!(multi_view.plain_text().contains("预览引擎概览"));
    let multi_w = multi_view.widget.width();
    let multi_h = multi_view.widget.height();
    let (_, multi_nat_h, _, _) = multi_view
        .widget
        .measure(gtk4::Orientation::Vertical, multi_w.max(300));
    assert!(
        multi_h > 0 && multi_h < 260,
        "{label}: short multi-line rich block height bloated: allocated={multi_h}px (width={multi_w}px, nat={multi_nat_h}px)"
    );
    assert!(
        multi_nat_h > 0 && multi_nat_h < 260,
        "{label}: short multi-line measured height-for-width bloated: {multi_nat_h}px"
    );

    let callout_body = &rich_views[2];
    let callout_body_h = callout_body.widget.height();
    assert!(
        callout_body_h > 0 && callout_body_h < 120,
        "{label}: callout body height bloated: {callout_body_h}px"
    );

    if expected_style == markdown::RenderStyle::Compact {
        assert_eq!(surface.widget.margin_start(), 0);
        assert_eq!(surface.widget.margin_end(), 0);
        assert_eq!(h1_view.left_margin(), 0);
        assert_eq!(h1_view.right_margin(), 0);
        assert_eq!(multi_view.left_margin(), 0);
        assert_eq!(multi_view.right_margin(), 0);
        assert_eq!(h1_view.labels()[0].margin_start(), 0);
        assert_eq!(h1_view.labels()[0].margin_end(), 0);
    }

    // Verify adjacent top-level blocks in surface have no abnormal vertical gaps.
    let mut prev_bottom: Option<f32> = None;
    let mut child = surface.widget.first_child();
    let mut block_tops = Vec::new();
    while let Some(widget) = child {
        if let Some(bounds) = widget.compute_bounds(&surface.widget) {
            if let Some(prev) = prev_bottom {
                let gap = bounds.y() - prev;
                assert!(
                    (-1.0..32.0).contains(&gap),
                    "{label}: abnormal vertical gap between adjacent blocks: {gap:.1}px (prev_bottom={prev:.1}, next_top={:.1})",
                    bounds.y()
                );
            }
            block_tops.push(bounds.y());
            prev_bottom = Some(bounds.y() + bounds.height());
        }
        child = widget.next_sibling();
    }
    assert!(
        block_tops.len() >= 4,
        "{label}: expected at least 4 positioned top-level blocks, got {}",
        block_tops.len()
    );
    // Block 3 is the TIP Callout card; it must stay near the top rather than pushed off-screen.
    assert!(
        block_tops[3] < 360.0,
        "{label}: callout block pushed down abnormally to y={:.1}px",
        block_tops[3]
    );

    let total_h = surface.widget.height();
    assert!(
        total_h > 400 && total_h < 1400,
        "{label}: total surface height out of compact range: {total_h}px"
    );
    (h1_h, multi_h, total_h)
}

#[test]
fn xvfb_markdown_dynamic_mount_height_regression_light_and_dark() {
    run_on_test_gtk(|| {
        install_test_css_once();
        let engine = markdown::shared_diagram_engine();
        let edited = format!("# LIVE_EDIT_HEADING\n{PREVIEW_DOC_FIXTURE}");
        let style_mgr = libadwaita::StyleManager::default();

        for style in [
            markdown::RenderStyle::Document,
            markdown::RenderStyle::Compact,
        ] {
            let mut recorded_totals = Vec::new();
            for (dark, scheme) in [
                (false, libadwaita::ColorScheme::ForceLight),
                (true, libadwaita::ColorScheme::ForceDark),
            ] {
                style_mgr.set_color_scheme(scheme);
                let host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                host.add_css_class("markdown-preview-host");
                host.set_hexpand(true);
                host.set_vexpand(true);
                let scroller = window::scroll(&host);
                let win = gtk4::Window::builder()
                    .default_width(486)
                    .default_height(800)
                    .child(&scroller)
                    .build();

                // Initial mount before window present.
                let initial_prepared = markdown::prepare_markdown(
                    PREVIEW_DOC_FIXTURE,
                    false,
                    markdown::RenderOptions {
                        style,
                        dark,
                        content_width: 486.0,
                        base_dir: None,
                    },
                    engine.as_ref(),
                );
                let initial_surface = markdown::mount_prepared(
                    initial_prepared,
                    engine.clone(),
                    markdown::MarkdownCallbacks::default(),
                );
                host.append(&initial_surface.widget);
                win.present();
                wait_until(|| {
                    pump_gtk_for(std::time::Duration::from_millis(20));
                    initial_surface.widget.width() > 300 && initial_surface.widget.height() > 200
                });

                // Dynamically swap into the already-mapped host multiple times to catch any async layout race.
                let mut last_surface = None;
                for swap in 0..3 {
                    let prepared = markdown::prepare_markdown(
                        &edited,
                        false,
                        markdown::RenderOptions {
                            style,
                            dark,
                            content_width: 486.0,
                            base_dir: None,
                        },
                        engine.as_ref(),
                    );
                    let surface = markdown::mount_prepared(
                        prepared,
                        engine.clone(),
                        markdown::MarkdownCallbacks::default(),
                    );
                    window::clear(&host);
                    host.append(&surface.widget);
                    host.queue_resize();
                    wait_until(|| {
                        pump_gtk_for(std::time::Duration::from_millis(20));
                        surface.widget.width() > 300
                            && surface
                                .rich_views()
                                .first()
                                .is_some_and(|v| v.widget.height() > 0)
                    });
                    pump_gtk_for(std::time::Duration::from_millis(80));
                    let tag = format!("{style:?}/dark={dark}/swap={swap}");
                    let (_h1, _multi, total) =
                        assert_dirty_preview_layout_compact(&surface, style, &tag);
                    if swap == 2 {
                        recorded_totals.push(total);
                    }
                    last_surface = Some(surface);
                }

                // Verify live link activation callback on mounted RichTextView label.
                if let Some(surface) = last_surface {
                    let opened_uris = Rc::new(RefCell::new(Vec::new()));
                    let opened_paths = Rc::new(RefCell::new(Vec::new()));
                    let cb = markdown::MarkdownCallbacks {
                        on_open_uri: Some(Rc::new({
                            let opened_uris = opened_uris.clone();
                            move |uri| opened_uris.borrow_mut().push(uri)
                        })),
                        on_open_path: Some(Rc::new({
                            let opened_paths = opened_paths.clone();
                            move |path, line, col| opened_paths.borrow_mut().push((path, line, col))
                        })),
                    };
                    let link_doc = markdown::prepare_markdown(
                        "查看 [外链](https://example.test/q?a=1&b=2) 与 [源码](src/main.rs:8)。\n\n> 引用段落\n",
                        false,
                        markdown::RenderOptions {
                            style,
                            dark,
                            content_width: 486.0,
                            base_dir: Some(Path::new("/tmp/ws").to_path_buf()),
                        },
                        None,
                    );
                    let link_surface = markdown::mount_prepared(link_doc, None, cb);
                    let first_label = link_surface.rich_views()[0].labels()[0];
                    first_label.emit_by_name::<bool>(
                        "activate-link",
                        &[&"https://example.test/q?a=1&b=2"],
                    );
                    first_label.emit_by_name::<bool>("activate-link", &[&"src/main.rs:8"]);
                    assert_eq!(
                        opened_uris.borrow().as_slice(),
                        ["https://example.test/q?a=1&b=2"]
                    );
                    assert_eq!(
                        opened_paths.borrow().as_slice(),
                        [(
                            Path::new("/tmp/ws/src/main.rs").to_path_buf(),
                            Some(8),
                            None
                        )]
                    );
                    drop(surface);
                }
                win.close();
            }
            assert_eq!(recorded_totals.len(), 2);
            assert!(
                (recorded_totals[0] - recorded_totals[1]).abs() <= 8,
                "{style:?}: light ({}) and dark ({}) total heights diverged",
                recorded_totals[0],
                recorded_totals[1]
            );
        }

        // Full Editor Preview -> Source (# LIVE_EDIT_HEADING\n) -> Preview height regression in Light & Dark.
        let dir = tempfile::tempdir().unwrap();
        let md_path = dir.path().join("01-preview.md");
        std::fs::write(&md_path, PREVIEW_DOC_FIXTURE).unwrap();
        let mut editor_totals = Vec::new();

        for (dark, scheme) in [
            (false, libadwaita::ColorScheme::ForceLight),
            (true, libadwaita::ColorScheme::ForceDark),
        ] {
            style_mgr.set_color_scheme(scheme);
            let worker = worker::Worker::new();
            let win = gtk4::Window::builder()
                .default_width(486)
                .default_height(800)
                .build();
            let right_toggle = gtk4::ToggleButton::new();
            let editor = editor::Editor::new(&worker, &win, &right_toggle);
            win.set_child(Some(&editor.widget));
            win.present();

            editor.open(location::Location {
                path: md_path.clone(),
                line: None,
                col: None,
            });
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                editor.test_view_mode() == editor::ViewMode::Preview
                    && editor
                        .test_surface()
                        .is_some_and(|s| s.widget.width() > 300 && s.widget.height() > 200)
            });

            // Switch to Source, prepend `# LIVE_EDIT_HEADING\n`, then toggle back to Preview.
            editor.toggle_mode();
            assert_eq!(editor.test_view_mode(), editor::ViewMode::Source);
            editor.test_set_buffer_text(&edited);
            pump_gtk_for(std::time::Duration::from_millis(40));
            assert!(editor.test_is_dirty());
            assert!(editor.test_header_title().starts_with("• "));

            editor.toggle_mode();
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                editor.test_view_mode() == editor::ViewMode::Preview
                    && editor.test_surface().is_some_and(|surface| {
                        surface.rich_views().first().is_some_and(|v| {
                            v.plain_text().contains("LIVE_EDIT_HEADING") && v.widget.height() > 0
                        })
                    })
            });
            pump_gtk_for(std::time::Duration::from_millis(180));
            let surface = editor
                .test_surface()
                .expect("remounted dirty preview surface");
            let (_h1, _multi, total) = assert_dirty_preview_layout_compact(
                &surface,
                markdown::RenderStyle::Document,
                &format!("Editor/dark={dark}"),
            );
            editor_totals.push(total);
            assert!(editor.test_is_dirty());
            assert!(editor.test_header_title().starts_with("• "));
            win.close();
        }
        assert_eq!(editor_totals.len(), 2);
        assert!(
            (editor_totals[0] - editor_totals[1]).abs() <= 8,
            "Editor light ({}) and dark ({}) dirty preview heights diverged",
            editor_totals[0],
            editor_totals[1]
        );
        style_mgr.set_color_scheme(libadwaita::ColorScheme::Default);
    });
}

#[test]
fn xvfb_code_block_card_dynamic_mount_height_and_theme_regression() {
    use anulus_core::{
        HostSessionEvent, TurnOrigin,
        agent::{
            Adapter, AgentEvent, Capabilities, EngineSessionId, ItemId, ModelProvenance,
            SessionIdentity, TurnId, TurnStatus,
        },
    };

    const CODE_CARDS_FIXTURE: &str = "\
## 代码块高度校验

```rust
fn main() { println!(\"hello\"); }
```

```rust
// 多行泛型与转义校验
fn combine<'a>(left: &'a str, right: &'a str) -> bool {
    left.len() < right.len() && !left.is_empty()
}
```
";

    run_on_test_gtk(|| {
        install_test_css_once();
        let engine = markdown::shared_diagram_engine();
        let style_mgr = libadwaita::StyleManager::default();
        let light_kw = markdown::theme::MarkdownPalette::for_theme(false).syntax_keyword;
        let dark_kw = markdown::theme::MarkdownPalette::for_theme(true).syntax_keyword;

        // 1. Dynamic mount into already-mapped window across Light/Dark and Document/Compact.
        for style in [
            markdown::RenderStyle::Document,
            markdown::RenderStyle::Compact,
        ] {
            for (dark, scheme) in [
                (false, libadwaita::ColorScheme::ForceLight),
                (true, libadwaita::ColorScheme::ForceDark),
            ] {
                style_mgr.set_color_scheme(scheme);
                let host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                host.add_css_class("markdown-preview-host");
                host.set_hexpand(true);
                host.set_vexpand(true);
                let scroller = window::scroll(&host);
                let win = gtk4::Window::builder()
                    .default_width(600)
                    .default_height(720)
                    .child(&scroller)
                    .build();
                win.present();
                wait_until(|| {
                    pump_gtk_for(std::time::Duration::from_millis(16));
                    win.width() > 300
                });

                for attempt in 0..2 {
                    let prepared = markdown::prepare_markdown(
                        CODE_CARDS_FIXTURE,
                        false,
                        markdown::RenderOptions {
                            style,
                            dark,
                            content_width: 560.0,
                            base_dir: None,
                        },
                        engine.as_ref(),
                    );
                    let surface = markdown::mount_prepared(
                        prepared,
                        engine.clone(),
                        markdown::MarkdownCallbacks::default(),
                    );
                    window::clear(&host);
                    host.append(&surface.widget);
                    host.queue_resize();
                    wait_until(|| {
                        pump_gtk_for(std::time::Duration::from_millis(20));
                        surface.widget.width() > 300
                            && surface.code_cards().len() == 2
                            && surface.code_cards()[0].widget.height() > 0
                    });
                    pump_gtk_for(std::time::Duration::from_millis(80));

                    let single = &surface.code_cards()[0];
                    let multi = &surface.code_cards()[1];
                    let single_label = single.code_label();
                    let multi_label = multi.code_label();

                    for label in [single_label, multi_label] {
                        assert!(label.uses_markup());
                        assert!(label.is_selectable());
                        assert!(!label.wraps());
                        assert_eq!(label.xalign(), 0.0);
                        assert_eq!(label.yalign(), 0.0);
                        assert!(label.hexpands());
                        assert!(!label.vexpands());
                    }
                    assert_eq!(single_label.text(), "fn main() { println!(\"hello\"); }");
                    assert!(
                        multi_label
                            .text()
                            .contains("left.len() < right.len() && !left.is_empty()")
                    );

                    let expected_kw = if dark { dark_kw } else { light_kw };
                    assert!(
                        single_label.label().contains(expected_kw),
                        "{style:?}/dark={dark}/attempt={attempt}: missing syntax color {expected_kw}"
                    );

                    let single_h = single.widget.height();
                    let single_body_h = single_label.height();
                    let single_body_box_h = single_label
                        .compute_bounds(&single.widget)
                        .expect("single code label bounds")
                        .height();
                    let multi_h = multi.widget.height();
                    let multi_body_h = multi_label.height();
                    let multi_body_box_h = multi_label
                        .compute_bounds(&multi.widget)
                        .expect("multi code label bounds")
                        .height();
                    assert!(
                        single_h >= 72,
                        "{style:?}/dark={dark}/attempt={attempt}: single-line CodeBlockCard collapsed to {single_h}px (content={single_body_h}px, box={single_body_box_h:.1}px)"
                    );
                    assert!(
                        single_body_h >= 16 && single_body_box_h >= 34.0,
                        "{style:?}/dark={dark}/attempt={attempt}: single-line CodeBlockCard body collapsed (content={single_body_h}px, box={single_body_box_h:.1}px)"
                    );
                    assert!(
                        multi_h >= 115,
                        "{style:?}/dark={dark}/attempt={attempt}: 4-line CodeBlockCard collapsed to {multi_h}px (content={multi_body_h}px, box={multi_body_box_h:.1}px)"
                    );
                    assert!(
                        multi_h >= single_h + 36
                            && multi_body_h >= single_body_h + 36
                            && multi_body_box_h >= single_body_box_h + 36.0,
                        "{style:?}/dark={dark}/attempt={attempt}: 4-line CodeBlockCard ({multi_h}px/content {multi_body_h}px/box {multi_body_box_h:.1}px) did not grow over single-line ({single_h}px/content {single_body_h}px/box {single_body_box_h:.1}px)"
                    );

                    // Hot theme switch updates Pango syntax palette without collapsing card height.
                    surface.apply_theme(!dark);
                    pump_gtk_for(std::time::Duration::from_millis(40));
                    let toggled_kw = if dark { light_kw } else { dark_kw };
                    assert!(
                        single_label.label().contains(toggled_kw),
                        "{style:?}/dark={dark}: apply_theme did not refresh syntax color to {toggled_kw}"
                    );
                    assert!(single.widget.height() >= 72);
                    assert!(multi.widget.height() >= 115);
                }
                win.close();
            }
        }

        // 2. ChatSessionView async convergence mount into already-mapped window (Light & Dark).
        let dir = tempfile::tempdir().unwrap();
        let worker = worker::Worker::new();
        for (dark, scheme) in [
            (false, libadwaita::ColorScheme::ForceLight),
            (true, libadwaita::ColorScheme::ForceDark),
        ] {
            style_mgr.set_color_scheme(scheme);
            let view = chat::ChatSessionView::new(
                &worker,
                format!("sess-code-height-{dark}"),
                dir.path().to_path_buf(),
                dir.path().to_path_buf(),
                Rc::new(|_| {}),
                Rc::new(|_| {}),
            );
            let win = gtk4::Window::builder()
                .default_width(664)
                .default_height(800)
                .child(&view.widget)
                .build();
            win.present();
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(16));
                view.widget.width() > 400
            });

            view.apply_event(HostSessionEvent::Agent(AgentEvent::Ready {
                identity: SessionIdentity {
                    adapter: Adapter::Acp,
                    engine_session_id: EngineSessionId("ext-code-height".into()),
                    model: ModelProvenance::default(),
                },
                capabilities: Capabilities::default(),
            }));
            view.apply_event(HostSessionEvent::TurnSubmitted {
                turn: TurnId(1),
                text: "DEMO_RICH".into(),
                origin: TurnOrigin::User,
            });
            view.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
                turn: TurnId(1),
                item: ItemId(1),
                text: CODE_CARDS_FIXTURE.into(),
            }));
            view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnFinished {
                turn: TurnId(1),
                status: TurnStatus::Completed,
                usage: None,
                resolved_model: None,
            }));

            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                view.turn_card(TurnId(1))
                    .and_then(|card| card.surface())
                    .is_some_and(|surface| {
                        surface.code_cards().len() == 2
                            && surface.code_cards()[0].widget.height() > 0
                    })
            });
            pump_gtk_for(std::time::Duration::from_millis(120));

            let surface = view
                .turn_card(TurnId(1))
                .expect("turn card")
                .surface()
                .expect("mounted markdown surface");
            let single = &surface.code_cards()[0];
            let multi = &surface.code_cards()[1];
            let single_h = single.widget.height();
            let single_body_h = single.code_label().height();
            let single_body_box_h = single
                .code_label()
                .compute_bounds(&single.widget)
                .expect("chat single code label bounds")
                .height();
            let multi_h = multi.widget.height();
            let multi_body_h = multi.code_label().height();
            let multi_body_box_h = multi
                .code_label()
                .compute_bounds(&multi.widget)
                .expect("chat multi code label bounds")
                .height();
            assert!(
                single_h >= 72 && single_body_h >= 16 && single_body_box_h >= 34.0,
                "ChatSessionView/dark={dark}: single-line CodeBlockCard collapsed ({single_h}px / content {single_body_h}px / box {single_body_box_h:.1}px)"
            );
            assert!(
                multi_h >= 115
                    && multi_h >= single_h + 36
                    && multi_body_h >= single_body_h + 36
                    && multi_body_box_h >= single_body_box_h + 36.0,
                "ChatSessionView/dark={dark}: 4-line CodeBlockCard ({multi_h}px / content {multi_body_h}px / box {multi_body_box_h:.1}px) did not grow over single-line ({single_h}px / content {single_body_h}px / box {single_body_box_h:.1}px)"
            );

            view.teardown();
            win.close();
        }
        style_mgr.set_color_scheme(libadwaita::ColorScheme::Default);
    });
}
