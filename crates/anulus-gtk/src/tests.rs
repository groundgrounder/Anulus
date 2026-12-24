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

static DEFAULT_MAIN_CONTEXT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_default_main_context() -> std::sync::MutexGuard<'static, ()> {
    DEFAULT_MAIN_CONTEXT_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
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
            {
                let _init_guard = lock_default_main_context();
                libadwaita::init().expect("initialize private X11 GTK session");
            }
            while let Ok(job) = rx.recv() {
                let _ctx_guard = lock_default_main_context();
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

fn contains_ascii_word(value: &str, term: &str) -> bool {
    if term.is_empty() || value.is_empty() {
        return false;
    }
    let bytes = value.as_bytes();
    let needle = term.as_bytes();
    let is_word_byte = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'/' | b'-');
    let mut start = 0;
    while let Some(rel) = value[start..].find(term) {
        let idx = start + rel;
        let end = idx + needle.len();
        let left_ok = idx == 0 || !is_word_byte(bytes[idx - 1]);
        let right_ok = end == bytes.len() || !is_word_byte(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn copy_rules_en(glossary: &Value, key: &str, value: &str) -> [bool; 4] {
    let exceptions = glossary["key_allowlists"].get(key).is_some();
    let diagnostic = glossary["diagnostic_scope_prefixes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|prefix| key.starts_with(prefix.as_str().unwrap()));
    let has_cjk = value
        .chars()
        .any(|ch| ('\u{3400}'..='\u{9fff}').contains(&ch));
    let ascii_forbidden = glossary["forbidden"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .filter(|term| term.is_ascii())
        .any(|term| contains_ascii_word(value, term));
    let ascii_diag = glossary["diagnostic_terms"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .any(|term| contains_ascii_word(value, term));
    let terms = !value.trim().is_empty()
        && !has_cjk
        && (exceptions || (!ascii_forbidden && (diagnostic || !ascii_diag)));
    let units = !["KiB", "MiB", "GiB", "TiB"]
        .iter()
        .any(|unit| contains_ascii_word(value, unit));
    let punct = !value.contains("...");
    let menu = !key.ends_with("Menu")
        || !["Ctrl+", "Alt+", "Cmd+", "Shift+"]
            .iter()
            .any(|hint| value.contains(hint));
    [terms, units, punct, menu]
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
            assert!(
                i18n::RESOURCES
                    .iter()
                    .any(|(_, actual, _, _)| key == actual)
            );
        }
    }
    for (_, key, zh, en) in i18n::RESOURCES {
        assert_eq!(copy_rules(&glossary, key, zh), [true; 4], "zh {key}: {zh}");
        assert_eq!(
            copy_rules_en(&glossary, key, en),
            [true; 4],
            "en {key}: {en}"
        );
    }
    // Chinese negative cases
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
        assert!(
            !copy_rules(&glossary, key, value)[rule],
            "zh negative: {value}"
        );
    }
    assert!(copy_rules(&glossary, "DiagVersion", "GTK4")[0]);

    // English negative cases
    for (rule, key, value) in [
        (0, "Label", ""),
        (0, "Label", "Settings 设置"),
        (0, "Label", "Open in IDE"),
        (0, "Label", "Inspect diff output"),
        (0, "Info", "Built with GTK4"),
        (1, "Message", "Limit 128 KiB per message"),
        (1, "Message", "Max 2 MiB file"),
        (2, "Message", "Loading..."),
        (3, "SaveMenu", "Save (Ctrl+S)"),
    ] {
        assert!(
            !copy_rules_en(&glossary, key, value)[rule],
            "en negative: {key}={value}"
        );
    }
    // English positive cases (diagnostic escape-hatch & word-boundary safety)
    assert_eq!(copy_rules_en(&glossary, "DiagVersion", "GTK4"), [true; 4]);
    assert_eq!(
        copy_rules_en(&glossary, "Label", "Different identifier and guide… (2 MB)"),
        [true; 4]
    );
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
    assert!(
        files
            .iter()
            .any(|path| path.components().any(|c| c.as_os_str() == "settings")),
        "copy lint must cover src/settings/**"
    );
    for path in files {
        visitor.visit_file(&syn::parse_file(&std::fs::read_to_string(path).unwrap()).unwrap());
    }
    assert!(visitor.violations.is_empty(), "{:?}", visitor.violations);
    let expected = i18n::RESOURCES
        .iter()
        .map(|(_, name, _, _)| (*name).to_string())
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

    assert_eq!(
        sidebar::batch_title("DEMO", false),
        format!("{} · DEMO", text(Key::BatchParallelLabel))
    );
    assert_eq!(
        sidebar::batch_title("DEMO", true),
        format!("{} · DEMO", text(Key::VerifyLabel))
    );
    assert!(!sidebar::batch_title("DEMO", false).contains("  "));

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
        title: None,
        brief_version: None,
        waiting_reply: false,
        protocol: anulus_core::ProtocolSessionOverview {
            protocol: anulus_core::ProtocolKind::Acp,
            state: anulus_core::agent::SessionState::Ready,
            pending_approvals: Vec::new(),
            pending_inbox_count: 0,
            queued_user_turns: Vec::new(),
            permission_mode: anulus_core::agent::PermissionMode::Interactive,
            access_mode: anulus_core::AccessMode::Write,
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
            format!("area · {} · custom-cli · model-v1", text(Key::L2Section))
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
            format!("area · {} · custom-cli · model-v1", text(Key::L2Section))
        )
    );
    let mut no_model = unlabeled.clone();
    no_model.model = None;
    no_model.requested_model = None;
    assert_eq!(
        window::header_title(&no_model),
        (
            "custom-cli".to_owned(),
            format!("area · {} · custom-cli", text(Key::L2Section))
        )
    );

    let mut l3_task = unlabeled.clone();
    l3_task.role = anulus_core::Role::L3;
    l3_task.task_id = Some("TASK-1".into());
    l3_task.brief_version = Some("v2".into());
    assert!(window::can_sign_off(&l3_task));
    assert_eq!(
        sidebar::session_display_name(&l3_task, true),
        "TASK-1 · custom-cli (v2)"
    );

    let mut verify_task = unlabeled.clone();
    verify_task.role = anulus_core::Role::Verify;
    verify_task.task_id = Some("TASK-1".into());
    assert!(window::can_sign_off(&verify_task));
    assert_eq!(
        window::header_title(&verify_task),
        (
            format!("{} · TASK-1 · custom-cli", text(Key::VerifyLabel)),
            format!("area · {} · custom-cli · model-v1", text(Key::VerifyLabel))
        )
    );
    verify_task.brief_version = Some("1".into());
    assert_eq!(
        sidebar::session_display_name(&verify_task, true),
        format!("{} · TASK-1 · custom-cli (v1)", text(Key::VerifyLabel))
    );

    let mut titled_manual = unlabeled.clone();
    titled_manual.title = Some("整理架构清单".into());
    assert_eq!(
        sidebar::session_display_name(&titled_manual, false),
        "整理架构清单"
    );

    let mut handoff = unlabeled;
    handoff.role = anulus_core::Role::L2Handoff;
    handoff.workspace = "target".into();
    handoff.task_id = Some("HO-1234abcd".into());
    handoff.handoff_origin = Some("origin".into());
    assert_eq!(
        i18n::role(anulus_core::Role::L2Handoff),
        text(Key::HandoffLabel)
    );
    assert_eq!(
        sidebar::session_display_name(&handoff, false),
        format!("{} · origin", text(Key::HandoffLabel))
    );
    assert_eq!(
        sidebar::session_display_name(&handoff, true),
        format!("{} · target", text(Key::HandoffLabel))
    );
    assert_eq!(
        window::header_title(&handoff),
        (
            format!("{} · origin", text(Key::HandoffLabel)),
            format!(
                "target · {} · custom-cli · model-v1",
                text(Key::HandoffLabel)
            )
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
        (String::new(), String::new())
    );
    assert_eq!(
        editor::header_titles(Some(ws_root), None, false),
        (String::new(), String::new())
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
        let composer = chat::composer::ChatComposer::new(chat::composer::ComposerCallbacks::basic(
            Rc::new({
                let submitted = submitted.clone();
                move |text| submitted.borrow_mut().push(text)
            }),
            Rc::new({
                let cancelled = cancelled.clone();
                move || cancelled.set(cancelled.get() + 1)
            }),
        ));

        let win = gtk4::Window::builder()
            .default_width(680)
            .default_height(220)
            .child(&composer.widget)
            .build();
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            composer.card.width() > 300 && composer.card.height() > 50
        });
        pump_gtk_for(std::time::Duration::from_millis(60));

        // Two-row libadwaita composer card stays compact (single-line input without 40px scrollbar inflation).
        let input_h = composer.input_scroll.height();
        let card_h = composer.card.height();
        assert!(
            (24..=44).contains(&input_h),
            "single-line input scroll height out of compact range: {input_h}px"
        );
        assert!(
            (60..=104).contains(&card_h),
            "composer card height out of compact range: {card_h}px"
        );
        let perm_bounds = composer
            .perm_btn
            .compute_bounds(&composer.card)
            .expect("perm button bounds");
        let btn_bounds = composer
            .send_stop_btn
            .compute_bounds(&composer.card)
            .expect("send button bounds");
        let perm_mid = perm_bounds.y() + perm_bounds.height() * 0.5;
        let btn_mid = btn_bounds.y() + btn_bounds.height() * 0.5;
        assert!(
            (perm_mid - btn_mid).abs() <= 4.0,
            "composer permission ({perm_mid:.1}) and action button ({btn_mid:.1}) are not aligned"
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
        assert!(
            row.label_text()
                .contains(text(Key::ChatApprovalAllowedLabel))
        );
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
                content: Vec::new(),
                subagent: None,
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
            assert_eq!(
                trace.summary_text(),
                format!(
                    "{} 2 {}",
                    text(Key::ChatTraceCompletedPrefix),
                    text(Key::ChatStepUnit)
                )
            );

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
                chat::ChatSessionCallbacks::noop(),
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
fn anl_lnx_06_link_color_tracks_accent_and_preserves_contrast() {
    use gtk4::gdk;
    use markdown::theme::{MarkdownPalette, link_foreground_for_accent};

    run_on_test_gtk(|| {
        let coral = gdk::RGBA::new(0.91, 0.61, 0.54, 1.0);
        let blue = gdk::RGBA::new(0.38, 0.63, 0.92, 1.0);
        let dark_coral = link_foreground_for_accent(true, coral);
        let dark_blue = link_foreground_for_accent(true, blue);
        let light_coral = link_foreground_for_accent(false, coral);
        let light_blue = link_foreground_for_accent(false, blue);

        assert_ne!(dark_coral, dark_blue);
        assert_ne!(light_coral, light_blue);

        let contrast = |foreground: &str, background: f64| {
            let channels = [
                u8::from_str_radix(&foreground[1..3], 16).unwrap(),
                u8::from_str_radix(&foreground[3..5], 16).unwrap(),
                u8::from_str_radix(&foreground[5..7], 16).unwrap(),
            ];
            let luminance =
                markdown::theme::relative_luminance(channels.map(|v| f64::from(v) / 255.0));
            (luminance.max(background) + 0.05) / (luminance.min(background) + 0.05)
        };
        assert!(contrast(&dark_coral, 0.06) >= 4.5);
        assert!(contrast(&dark_blue, 0.06) >= 4.5);
        assert!(contrast(&light_coral, 0.90) >= 4.5);
        assert!(contrast(&light_blue, 0.90) >= 4.5);
        assert!(
            !MarkdownPalette::for_theme(true)
                .inline_code_attrs
                .contains("#2f3642")
        );
    });
}

#[test]
fn anl_lnx_06_markdown_inline_code_and_chat_links_refresh() {
    use anulus_core::TurnOrigin;
    use chat::cards::{GovernanceCard, UserBubble};
    use markdown::theme::link_foreground;

    run_on_test_gtk(|| {
        let source = "Use `example` or [docs](https://example.test/docs).\n\n| Sample | Docs |\n| --- | --- |\n| `example` | [docs](https://example.test/docs) |";
        let prepared = markdown::prepare_markdown(
            source,
            false,
            markdown::RenderOptions {
                style: markdown::RenderStyle::Compact,
                dark: false,
                content_width: 820.0,
                base_dir: None,
            },
            None,
        );
        let surface = markdown::mount_prepared(prepared, None, Default::default());
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().to_path_buf();
        let path = "src/main.rs:5";
        std::fs::create_dir(cwd.join("src")).unwrap();
        std::fs::write(cwd.join("src/main.rs"), "").unwrap();
        let user = UserBubble::new(path, cwd.clone(), cwd.clone(), false, Rc::new(|_| {}));
        let gov = GovernanceCard::new(
            TurnOrigin::User,
            path,
            cwd.clone(),
            cwd,
            false,
            Rc::new(|_| {}),
        );

        for (dark, attrs) in [
            (false, r##"background="#000000" bgalpha="7%""##),
            (true, r##"background="#ffffff" bgalpha="10%""##),
        ] {
            surface.apply_theme(dark);
            user.apply_theme(dark);
            gov.apply_theme(dark);
            let color = link_foreground(dark);
            let mut labels = Vec::new();
            collect_labels_in_widget(surface.widget.upcast_ref(), &mut labels);
            let code_spans: Vec<_> = labels
                .iter()
                .filter_map(|label| {
                    label
                        .label()
                        .split("</span>")
                        .find(|s| s.contains(attrs))
                        .map(str::to_owned)
                })
                .collect();
            assert_eq!(code_spans.len(), 2, "{code_spans:?}");
            for span in code_spans {
                assert!(!span.contains("foreground"), "{span}");
            }
            assert_eq!(
                labels
                    .iter()
                    .filter(|label| label.label().contains(&color))
                    .count(),
                2
            );
            for widget in [&user.widget, &gov.widget] {
                let mut labels = Vec::new();
                collect_labels_in_widget(widget.upcast_ref(), &mut labels);
                assert!(labels.iter().any(|label| label.label().contains(&color)));
            }
        }
    });
}

#[test]
fn anl_lnx_06_reply_usage_uses_compact_text_and_exact_tooltip() {
    use anulus_core::agent::{TurnStatus, TurnUsage, UsageScope};
    use chat::cards::AssistantTurnCard;
    use i18n::{Locale, LocaleGuard};

    run_on_test_gtk(|| {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().to_path_buf();
        for (locale, prefix) in [(Locale::En, "Usage"), (Locale::ZhHans, "用量")] {
            let _locale = LocaleGuard::enter(locale);
            let card = AssistantTurnCard::new(
                cwd.clone(),
                cwd.clone(),
                false,
                820.0,
                Rc::new(|_| {}),
                Rc::new(|_, _| {}),
            );
            let usage = TurnUsage {
                input: Some(1_600_000),
                output: Some(69_855),
                cache_read: None,
                cache_write: None,
                reasoning: None,
                total: None,
                cost: None,
                scope: UsageScope::Turn,
            };
            card.finalize(TurnStatus::Completed, Some("demo"), Some(&usage));
            let mut labels = Vec::new();
            collect_labels_in_widget(card.widget.upcast_ref(), &mut labels);
            let meta = labels
                .iter()
                .find(|lbl| lbl.has_css_class("chat-reply-meta"))
                .unwrap();
            assert_eq!(meta.text(), format!("demo · {prefix} 1.67M"));
            assert_eq!(meta.tooltip_text().unwrap(), format!("{prefix} 1,669,855"));
        }
    });
}

fn find_widget_with_class(root: &gtk4::Widget, class: &str) -> Option<gtk4::Widget> {
    if root.has_css_class(class) {
        return Some(root.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_widget_with_class(&widget, class) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn find_widgets_with_class(root: &gtk4::Widget, class: &str) -> Vec<gtk4::Widget> {
    let mut found = Vec::new();
    if root.has_css_class(class) {
        found.push(root.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        found.extend(find_widgets_with_class(&widget, class));
        child = widget.next_sibling();
    }
    found
}

#[test]
fn anl_lnx_09_left_header_hosts_settings_stats_and_diagnostics_without_footer() {
    use i18n::{Locale, LocaleGuard};

    run_on_test_gtk(|| {
        install_test_css_once();
        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestLeftHeader")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let l1 = root.path().join("l1");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&l1).unwrap();
        let config_path = root.path().join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "l1"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        for locale in [Locale::En, Locale::ZhHans] {
            let _locale = LocaleGuard::enter(locale);
            let window = window::Window::new(
                &app,
                Options {
                    config: config_path.clone(),
                    home: home.clone(),
                    color: libadwaita::ColorScheme::Default,
                },
            );
            window.present();
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                window.test_overview().is_some()
            });

            assert!(
                find_widget_with_class(window.widget.upcast_ref(), "workspace-footer").is_none(),
                "workspace-footer must be removed"
            );

            let left_pane = find_widget_with_class(window.widget.upcast_ref(), "workspaces-pane")
                .expect("workspaces-pane missing");
            let left_header = find_widget_with_class(&left_pane, "pane-header")
                .expect("left pane header missing");
            let tree = find_widget_with_class(&left_pane, "workspace-tree")
                .expect("workspace-tree missing");
            let scrolled = tree
                .ancestor(gtk4::ScrolledWindow::static_type())
                .expect("workspace-tree scrolled window missing");
            let scroll_bounds = scrolled.compute_bounds(&left_pane).unwrap();
            assert!(
                (scroll_bounds.y() + scroll_bounds.height() - left_pane.height() as f32).abs()
                    <= 1.0,
                "workspace scroll area must extend to bottom of left pane: {scroll_bounds:?} vs {}",
                left_pane.height()
            );

            let mut all_buttons = Vec::new();
            collect_buttons_in_widget(&left_header, &mut all_buttons);

            let find_by_tooltip = |key: Key| {
                let expected = text(key);
                all_buttons
                    .iter()
                    .find(|btn| btn.tooltip_text().as_deref() == Some(expected))
                    .cloned()
                    .unwrap_or_else(|| panic!("button for {key:?} ({expected}) not found"))
            };

            let settings = find_by_tooltip(Key::SettingsTitle);
            let stats = find_by_tooltip(Key::StatsTitle);
            let diagnostics = find_by_tooltip(Key::DiagnosticsTitle);
            let collapse = find_by_tooltip(Key::WorkspaceTitle);
            assert!(collapse.is::<gtk4::ToggleButton>());

            for (btn, icon) in [
                (&settings, "preferences-system-symbolic"),
                (&diagnostics, "dialog-warning-symbolic"),
            ] {
                assert!(btn.has_css_class("flat"));
                assert!(!btn.is::<gtk4::ToggleButton>());
                let child = btn.child().expect("icon button must have image child");
                let image = child
                    .downcast::<gtk4::Image>()
                    .expect("icon button child must be gtk4::Image");
                assert_eq!(image.icon_name().as_deref(), Some(icon));
                let mut labels = Vec::new();
                collect_labels_in_widget(btn.upcast_ref(), &mut labels);
                assert!(
                    labels.is_empty(),
                    "icon button must not contain text labels"
                );
            }
            let stats_chart = stats.child().expect("stats chart icon missing");
            assert!(stats_chart.has_css_class("stats-bar-chart-icon"));
            let stats_chart = stats_chart.downcast::<gtk4::DrawingArea>().unwrap();
            assert_eq!(stats_chart.content_width(), 16);
            assert_eq!(stats_chart.content_height(), 16);
            assert_eq!(stats_chart.halign(), gtk4::Align::Center);
            assert_eq!(stats_chart.valign(), gtk4::Align::Center);
            let mut stats_labels = Vec::new();
            collect_labels_in_widget(stats.upcast_ref(), &mut stats_labels);
            assert!(stats_labels.is_empty());
            assert!(diagnostics.has_css_class("warning-icon"));
            assert!(!diagnostics.is_visible(), "diagnostics starts hidden");

            {
                use gtk4::cairo::{Context, Format, ImageSurface};
                use gtk4::gdk::prelude::PaintableExt;
                let settings_img = settings.child().expect("settings image missing");
                pump_gtk_for(std::time::Duration::from_millis(40));
                let s_bounds = settings_img.compute_bounds(&left_header).unwrap();
                let c_bounds = stats_chart.compute_bounds(&left_header).unwrap();
                let s_cy = s_bounds.y() + s_bounds.height() * 0.5;
                let c_cy = c_bounds.y() + c_bounds.height() * 0.5;
                assert!(
                    (s_cy - c_cy).abs() <= 1.5,
                    "stats chart center {c_cy} must align with gear center {s_cy}"
                );
                let paintable = gtk4::WidgetPaintable::new(Some(&stats_chart));
                let snapshot = gtk4::Snapshot::new();
                paintable.snapshot(&snapshot, 16.0, 16.0);
                let node = snapshot.to_node().unwrap();
                let mut pixels = ImageSurface::create(Format::ARgb32, 16, 16).unwrap();
                node.draw(&Context::new(&pixels).unwrap());
                let stride = pixels.stride() as usize;
                let data = pixels.data().unwrap();
                let alpha_at = |x: usize, y: usize| -> u8 {
                    let offset = y * stride + x * 4;
                    let px = u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap());
                    ((px >> 24) & 0xff) as u8
                };
                assert!(alpha_at(8, 8) > 200, "middle bar center must be opaque");
                let corner_alpha = alpha_at(6, 2);
                let edge_alpha = alpha_at(6, 6);
                assert!(
                    corner_alpha + 40 < edge_alpha,
                    "middle bar top-left corner (alpha={corner_alpha}) must be rounded relative to straight edge (alpha={edge_alpha})"
                );
                assert!(
                    alpha_at(9, 2) + 40 < alpha_at(9, 6),
                    "middle bar top-right corner must be rounded relative to straight edge"
                );
                assert_eq!(alpha_at(0, 0), 0, "canvas corner must be transparent");
            }

            for visible in [false, true] {
                diagnostics.set_visible(visible);
                pump_gtk_for(std::time::Duration::from_millis(60));
                assert_eq!(diagnostics.is_visible(), visible);

                let sb = settings.compute_bounds(&left_header).unwrap();
                let stb = stats.compute_bounds(&left_header).unwrap();
                let cb = collapse.compute_bounds(&left_header).unwrap();
                assert!(sb.width() > 0.0 && stb.width() > 0.0 && cb.width() > 0.0);
                assert!(
                    sb.x() + sb.width() <= stb.x() + 0.5,
                    "settings {sb:?} must sit left of stats {stb:?}"
                );
                assert!(
                    stb.x() + stb.width() <= cb.x() + 0.5,
                    "stats {stb:?} must sit left of collapse {cb:?}"
                );
                if visible {
                    let db = diagnostics.compute_bounds(&left_header).unwrap();
                    assert!(db.width() > 0.0);
                    assert!(
                        stb.x() + stb.width() <= db.x() + 0.5,
                        "stats {stb:?} must sit left of diagnostics {db:?}"
                    );
                    assert!(
                        db.x() + db.width() <= cb.x() + 0.5,
                        "diagnostics {db:?} must sit left of collapse {cb:?}"
                    );
                }
            }

            // Clicking header icon buttons opens the independent Settings and Stats windows.
            settings.emit_clicked();
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                window.test_settings_window().is_some()
            });
            window.test_settings_window().unwrap().close();
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                window.test_settings_window().is_none()
            });

            stats.emit_clicked();
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                window.test_stats_window().is_some()
            });
            window.test_stats_window().unwrap().close();
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                window.test_stats_window().is_none()
            });

            window.widget.close();
        }
    });
}

#[test]
fn anl_lnx_06_file_tree_aligns_root_and_nested_rows() {
    run_on_test_gtk(|| {
        use libadwaita::prelude::AdwApplicationWindowExt;
        install_test_css_once();
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("folder/nested")).unwrap();
        std::fs::write(root.path().join("root.md"), "# Root").unwrap();
        std::fs::write(root.path().join("folder/nested.md"), "# Nested").unwrap();

        let worker = worker::Worker::new();
        let win = libadwaita::ApplicationWindow::builder()
            .default_width(480)
            .default_height(600)
            .build();
        let toggle = gtk4::ToggleButton::new();
        let editor = editor::Editor::new(&worker, &win, &toggle);
        win.set_content(Some(&editor.widget));
        win.present();
        editor.set_root(root.path().to_path_buf(), || {});

        let find_row = |name: &str| {
            let mut buttons = Vec::new();
            collect_buttons_in_widget(editor.widget.upcast_ref(), &mut buttons);
            buttons.into_iter().find(|button| {
                if !button.has_css_class("file-entry") {
                    return false;
                }
                let mut labels = Vec::new();
                collect_labels_in_widget(&button.child().unwrap(), &mut labels);
                labels.iter().any(|label| label.text() == name)
            })
        };
        let assert_pair = |dir: &gtk4::Button, file: &gtk4::Button| {
            let column_origins = |row: &gtk4::Button| {
                let icon = find_widget_with_class(row.upcast_ref(), "tree-icon").unwrap();
                let label = icon.next_sibling().unwrap();
                [icon, label].map(|widget| widget.compute_bounds(&editor.widget).unwrap().x())
            };
            for (a, b) in column_origins(dir).into_iter().zip(column_origins(file)) {
                assert!((a - b).abs() <= 1.0, "{a} vs {b}");
            }
            assert_eq!(dir.height(), file.height());
        };
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            find_row("root.md").is_some_and(|row| row.width() > 0)
        });
        let folder = find_row("folder").unwrap();
        let root_file = find_row("root.md").unwrap();
        assert_pair(&folder, &root_file);
        let arrow = find_widget_with_class(folder.upcast_ref(), "file-disclosure-arrow")
            .unwrap()
            .downcast::<gtk4::Image>()
            .unwrap();
        assert_eq!(arrow.icon_name().as_deref(), Some("pan-end-symbolic"));
        assert!(find_row("nested.md").is_none());
        if std::env::var("GTK_A11Y").as_deref() == Ok("test") {
            assert!(gtk4::test_accessible_has_state(
                &folder,
                gtk4::AccessibleState::Expanded
            ));
            assert!(!gtk4::test_accessible_has_state(
                &root_file,
                gtk4::AccessibleState::Expanded
            ));
        }
        folder.emit_clicked();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            find_row("nested.md").is_some_and(|row| row.width() > 0)
        });
        let nested_file = find_row("nested.md").unwrap();
        assert_pair(&find_row("nested").unwrap(), &nested_file);
        assert_eq!(arrow.icon_name().as_deref(), Some("pan-down-symbolic"));
        folder.emit_clicked();
        assert!(!nested_file.is_mapped());
        assert_eq!(arrow.icon_name().as_deref(), Some("pan-end-symbolic"));
        std::fs::write(root.path().join("folder/added.md"), "# Added").unwrap();
        folder.emit_clicked();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            find_row("added.md").is_some_and(|row| row.is_mapped())
        });
        win.close();
    });
}

#[test]
fn anl_lnx_06_legend_dots_use_chart_palette_in_both_schemes() {
    use gtk4::cairo::{Context, Format, ImageSurface};
    use gtk4::gdk::prelude::PaintableExt;
    use stats_charts::{ChartSpec, ChartTone, StatsChartCanvas};

    run_on_test_gtk(|| {
        let style = libadwaita::StyleManager::default();
        let previous = style.color_scheme();
        let tone = ChartTone::Accent;
        let dot = StatsChartCanvas::new(ChartSpec::LegendDot { tone });
        dot.set_halign(gtk4::Align::Center);
        dot.set_valign(gtk4::Align::Center);
        let win = gtk4::Window::builder().child(&dot).build();
        win.present();
        let paintable = gtk4::WidgetPaintable::new(Some(&dot));
        for (dark, scheme) in [
            (false, libadwaita::ColorScheme::ForceLight),
            (true, libadwaita::ColorScheme::ForceDark),
        ] {
            style.set_color_scheme(scheme);
            dot.queue_draw();
            pump_gtk_for(std::time::Duration::from_millis(60));
            assert_eq!((dot.width(), dot.height()), (8, 8));
            let snapshot = gtk4::Snapshot::new();
            paintable.snapshot(&snapshot, 8.0, 8.0);
            let node = snapshot.to_node().unwrap();
            let mut pixels = ImageSurface::create(Format::ARgb32, 8, 8).unwrap();
            node.draw(&Context::new(&pixels).unwrap());
            let stride = pixels.stride() as usize;
            let offset = 4 * stride + 4 * 4;
            let data = pixels.data().unwrap();
            let center = u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap());
            let (r, g, b, a) = tone.rgba(dark);
            for (shift, expected) in [(16, r), (8, g), (0, b), (24, a)] {
                let actual = ((center >> shift) & 255) as f64;
                assert!((actual - expected * 255.0).abs() <= 1.0);
            }
            assert_eq!(data[0..4], [0; 4]);
        }
        win.close();
        style.set_color_scheme(previous);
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
                chat::ChatSessionCallbacks::noop(),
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

fn collect_buttons_in_widget(root: &gtk4::Widget, out: &mut Vec<gtk4::Button>) {
    if let Ok(btn) = root.clone().downcast::<gtk4::Button>() {
        out.push(btn);
    }
    let mut child = root.first_child();
    while let Some(next) = child {
        collect_buttons_in_widget(&next, out);
        child = next.next_sibling();
    }
}

fn collect_labels_in_widget(root: &gtk4::Widget, out: &mut Vec<gtk4::Label>) {
    if let Ok(lbl) = root.clone().downcast::<gtk4::Label>() {
        out.push(lbl);
    }
    let mut child = root.first_child();
    while let Some(next) = child {
        collect_labels_in_widget(&next, out);
        child = next.next_sibling();
    }
}

#[test]
fn xvfb_chat_composer_controls_thought_hide_busy_guard_narrow_merge_and_permissions() {
    use anulus_core::{
        ProtocolPermissionMode,
        agent::{ModelOption, PermissionMode, SessionControls, ThoughtLevelOption},
    };

    run_on_test_gtk(|| {
        install_test_css_once();
        let selected_models = Rc::new(RefCell::new(Vec::<String>::new()));
        let selected_thoughts = Rc::new(RefCell::new(Vec::<String>::new()));
        let selected_perms = Rc::new(RefCell::new(Vec::<ProtocolPermissionMode>::new()));

        let composer = chat::composer::ChatComposer::new(chat::composer::ComposerCallbacks {
            on_submit: Rc::new(|_| {}),
            on_cancel: Rc::new(|| {}),
            on_escape: Rc::new(|_, _| glib::Propagation::Proceed),
            on_select_model: Rc::new({
                let selected_models = selected_models.clone();
                move |id| selected_models.borrow_mut().push(id)
            }),
            on_select_thought: Rc::new({
                let selected_thoughts = selected_thoughts.clone();
                move |id| selected_thoughts.borrow_mut().push(id)
            }),
            on_select_permission: Rc::new({
                let selected_perms = selected_perms.clone();
                move |mode| selected_perms.borrow_mut().push(mode)
            }),
        });

        let win = gtk4::Window::builder()
            .default_width(660)
            .default_height(220)
            .child(&composer.widget)
            .build();
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            composer.card.width() > 450
        });

        // 1. Empty controls => model stays read-only and thought trigger is hidden.
        composer.set_ready(true);
        composer.set_controls(&SessionControls::default(), Some("fallback-model"));
        assert_eq!(composer.model_label_text(), "fallback-model");
        assert!(!composer.model_btn.is_sensitive());
        assert!(!composer.thought_btn.is_visible());
        assert!(!composer.combined_btn.is_visible());
        assert!(composer.perm_label_visible());

        // 2. Populated models + native thought levels => separate triggers active.
        let controls = SessionControls {
            models: vec![
                ModelOption {
                    id: "model-alpha".into(),
                    name: "model-alpha".into(),
                    description: None,
                    thought_levels: vec![],
                    default_thought_level_id: None,
                },
                ModelOption {
                    id: "model-beta".into(),
                    name: "model-beta".into(),
                    description: None,
                    thought_levels: vec![],
                    default_thought_level_id: None,
                },
            ],
            thought_levels: vec![
                ThoughtLevelOption {
                    id: "medium".into(),
                    name: "medium".into(),
                    description: None,
                },
                ThoughtLevelOption {
                    id: "xhigh".into(),
                    name: "xhigh".into(),
                    description: None,
                },
            ],
            current_model_id: Some("model-alpha".into()),
            current_thought_level_id: Some("medium".into()),
            model_config_id: None,
            thought_level_config_id: None,
        };
        composer.set_controls(&controls, None);
        assert_eq!(composer.model_label_text(), "model-alpha");
        assert_eq!(composer.thought_label_text(), "medium");
        assert!(composer.model_btn.is_visible());
        assert!(composer.model_btn.is_sensitive());
        assert!(composer.thought_btn.is_visible());
        assert!(composer.thought_btn.is_sensitive());

        // Click second model and second thought level in popovers.
        let mut model_btns = Vec::new();
        collect_buttons_in_widget(&composer.model_popover().child().unwrap(), &mut model_btns);
        assert_eq!(model_btns.len(), 2);
        model_btns[1].emit_clicked();
        assert_eq!(selected_models.borrow().as_slice(), ["model-beta"]);

        let mut thought_btns = Vec::new();
        collect_buttons_in_widget(
            &composer.thought_popover().child().unwrap(),
            &mut thought_btns,
        );
        assert_eq!(thought_btns.len(), 2);
        thought_btns[1].emit_clicked();
        assert_eq!(selected_thoughts.borrow().as_slice(), ["xhigh"]);

        // 3. Busy guard disables model/thought switches and shows Esc tooltip on Stop, while keeping live permission switch enabled.
        composer.set_busy(true);
        assert!(!composer.model_btn.is_sensitive());
        assert!(!composer.thought_btn.is_sensitive());
        assert!(!composer.combined_btn.is_sensitive());
        assert!(composer.perm_btn.is_sensitive());
        assert_eq!(
            composer.send_stop_btn.tooltip_text().as_deref(),
            Some(i18n::text(i18n::Key::ChatStopShortcutTooltip))
        );
        composer.set_busy(false);
        assert!(composer.model_btn.is_sensitive());
        assert!(composer.thought_btn.is_sensitive());

        // 4. Narrow width (<= 420px) merges Model + Thought into combined menu and collapses permission label.
        composer.set_stage_width(380);
        assert!(composer.is_narrow());
        assert!(!composer.model_btn.is_visible());
        assert!(!composer.thought_btn.is_visible());
        assert!(composer.combined_btn.is_visible());
        assert!(composer.combined_btn.is_sensitive());
        assert_eq!(composer.combined_label_text(), "model-alpha · medium");
        assert!(!composer.perm_label_visible());

        let mut combined_btns = Vec::new();
        collect_buttons_in_widget(
            &composer.combined_popover().child().unwrap(),
            &mut combined_btns,
        );
        assert_eq!(combined_btns.len(), 4);
        combined_btns[1].emit_clicked();
        combined_btns[3].emit_clicked();
        assert_eq!(selected_models.borrow().len(), 2);
        assert_eq!(selected_thoughts.borrow().len(), 2);

        // Real narrow GtkWindow allocation automatically triggers the DrawingArea width probe.
        let narrow_composer = chat::composer::ChatComposer::new(
            chat::composer::ComposerCallbacks::basic(Rc::new(|_| {}), Rc::new(|| {})),
        );
        narrow_composer.set_ready(true);
        narrow_composer.set_controls(&controls, None);
        let narrow_win = gtk4::Window::builder()
            .default_width(360)
            .default_height(180)
            .child(&narrow_composer.widget)
            .build();
        narrow_win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            narrow_composer.is_narrow()
        });
        assert!(narrow_composer.combined_btn.is_visible());
        assert!(!narrow_composer.model_btn.is_visible());
        assert!(!narrow_composer.perm_label_visible());
        narrow_win.close();

        // Restore wide mode.
        composer.set_stage_width(640);
        assert!(!composer.is_narrow());
        assert!(composer.model_btn.is_visible());
        assert!(composer.thought_btn.is_visible());
        assert!(!composer.combined_btn.is_visible());
        assert!(composer.perm_label_visible());

        // 5. Switch approval policies, then check locked and non-live-switchable states.
        composer.set_permission_state(PermissionMode::Interactive, false, true);
        assert_eq!(composer.perm_label_text(), text(Key::ChatPermissionAsk));
        assert!(composer.perm_btn.is_sensitive());
        let mut perm_btns = Vec::new();
        collect_buttons_in_widget(&composer.perm_popover().child().unwrap(), &mut perm_btns);
        assert_eq!(perm_btns.len(), 2);
        assert!(perm_btns[0].is_sensitive());
        assert!(perm_btns[1].is_sensitive());
        perm_btns[1].emit_clicked();
        assert_eq!(
            selected_perms.borrow().as_slice(),
            [ProtocolPermissionMode::AutoApprove]
        );

        composer.set_permission_state(PermissionMode::AutoApprove, false, true);
        assert_eq!(composer.perm_label_text(), text(Key::ChatPermissionAuto));
        perm_btns.clear();
        collect_buttons_in_widget(&composer.perm_popover().child().unwrap(), &mut perm_btns);
        perm_btns[0].emit_clicked();
        assert_eq!(
            selected_perms.borrow().as_slice(),
            [
                ProtocolPermissionMode::AutoApprove,
                ProtocolPermissionMode::Interactive,
            ]
        );

        // A locked approval policy keeps its label and disables the permission button.
        for (mode, label) in [
            (PermissionMode::Interactive, text(Key::ChatPermissionAsk)),
            (PermissionMode::AutoApprove, text(Key::ChatPermissionAuto)),
        ] {
            composer.set_permission_state(mode, true, false);
            assert_eq!(composer.perm_label_text(), label);
            assert!(!composer.perm_btn.is_sensitive());
            assert_eq!(
                composer.perm_btn.tooltip_text().as_deref(),
                Some(text(Key::ChatPermissionLockedTooltip))
            );
        }

        // Non-live-switchable (!can_switch_permission_live, e.g. Codex approval_policy = "never").
        composer.set_permission_state(PermissionMode::AutoApprove, false, false);
        assert!(composer.perm_btn.is_sensitive());
        perm_btns.clear();
        collect_buttons_in_widget(&composer.perm_popover().child().unwrap(), &mut perm_btns);
        assert!(!perm_btns[0].is_sensitive(), "Ask item must be disabled");
        assert!(perm_btns[1].is_sensitive(), "Auto item must stay enabled");
        let mut perm_labels = Vec::new();
        collect_labels_in_widget(&composer.perm_popover().child().unwrap(), &mut perm_labels);
        assert!(
            perm_labels
                .iter()
                .any(|l| l.text() == text(Key::ChatPermissionCannotAskHint)),
            "hint explaining disabled Ask item must appear"
        );

        win.close();
    });
}

#[test]
fn xvfb_chat_queued_turns_withdraw_refill_preserve_and_system_hiding() {
    use anulus_core::{
        HostSessionEvent, ProtocolKind, ProtocolSessionOverview, QueuedUserTurn, Role,
        SessionOverview,
        agent::{PermissionMode, SessionControls, SessionState},
    };

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let worker = worker::Worker::new();
        let toasts = Rc::new(RefCell::new(Vec::<String>::new()));

        let view = chat::ChatSessionView::new(
            &worker,
            "sess-queue".into(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            chat::ChatSessionCallbacks {
                on_toast: Rc::new({
                    let toasts = toasts.clone();
                    move |msg| toasts.borrow_mut().push(msg)
                }),
                ..chat::ChatSessionCallbacks::noop()
            },
        );

        // 1. User queued turns render visibly with withdraw buttons.
        view.apply_event(HostSessionEvent::QueueUpdated(vec![
            QueuedUserTurn {
                id: 1,
                text: "第一条排队消息".into(),
            },
            QueuedUserTurn {
                id: 2,
                text: "第二条排队消息".into(),
            },
        ]));
        assert!(view.queued_panel_visible());
        assert_eq!(view.queued_user_row_count(), 2);
        assert!(!view.system_queued_bar_visible());

        // 2. Withdrawing when composer is empty refills composer text cleanly.
        view.handle_withdraw_result(1, Some("第一条排队消息".into()));
        assert_eq!(view.composer().text(), "第一条排队消息");
        assert_eq!(view.queued_user_row_count(), 1);
        assert!(toasts.borrow().is_empty());

        // 3. Withdrawing when composer already has user input preserves composer and emits toast.
        view.handle_withdraw_result(2, Some("第二条排队消息".into()));
        assert_eq!(view.composer().text(), "第一条排队消息");
        assert_eq!(view.queued_user_row_count(), 0);
        assert!(!view.queued_panel_visible());
        assert_eq!(
            toasts.borrow().as_slice(),
            [text(Key::ChatQueueWithdrawnToast)]
        );

        // 4. Withdrawing an item that already began sending (Ok(None)) silently syncs.
        view.handle_withdraw_result(99, None);
        assert_eq!(view.composer().text(), "第一条排队消息");
        assert_eq!(toasts.borrow().len(), 1);

        // 5. System-only queued items (Dispatch/Receipt/Reply) never expose withdraw rows.
        let overview = SessionOverview {
            session_id: "sess-queue".into(),
            label: None,
            role: Role::L2Interactive,
            workspace: "area".into(),
            cwd: dir.path().to_path_buf(),
            engine: "mock".into(),
            model: None,
            requested_model: None,
            job_id: None,
            task_id: None,
            governance_workspace: None,
            parent_session_id: None,
            parent_job_id: None,
            handoff_origin: None,
            batch_id: None,
            title: None,
            brief_version: None,
            waiting_reply: false,
            protocol: ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state: SessionState::Running,
                pending_approvals: Vec::new(),
                pending_inbox_count: 2,
                queued_user_turns: Vec::new(),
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
        };
        view.sync_overview(&overview);
        assert!(view.queued_panel_visible());
        assert_eq!(view.queued_user_row_count(), 0);
        assert!(view.system_queued_bar_visible());

        view.teardown();
    });
}

#[test]
fn xvfb_chat_precision_escape_guard_ime_states_popover_dialog_and_editor() {
    use anulus_core::agent::SessionState;
    use gtk4::gdk;
    use libadwaita::prelude::{AdwDialogExt, AlertDialogExt};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let worker = worker::Worker::new();

        let view = chat::ChatSessionView::new(
            &worker,
            "sess-esc".into(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            chat::ChatSessionCallbacks::noop(),
        );
        let right_editor = gtk4::TextView::new();
        let split = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        split.append(&view.widget);
        split.append(&right_editor);

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(820)
            .default_height(520)
            .content(&split)
            .build();
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            view.widget.is_mapped()
        });

        let esc = gdk::Key::Escape;
        let none = gdk::ModifierType::empty();

        // 1. Non-cancellable states (Starting, Ready, Cancelling, Exited) do not intercept Esc.
        for state in [
            SessionState::Starting,
            SessionState::Ready,
            SessionState::Cancelling,
            SessionState::Exited,
        ] {
            view.set_session_state_for_test(state);
            assert_eq!(
                view.handle_escape_key(esc, none),
                glib::Propagation::Proceed
            );
            assert_eq!(view.cancel_count(), 0);
        }

        // 2. Modified Esc (Ctrl+Esc / Shift+Esc) never cancels.
        view.set_session_state_for_test(SessionState::Running);
        assert_eq!(
            view.handle_escape_key(esc, gdk::ModifierType::CONTROL_MASK),
            glib::Propagation::Proceed
        );
        assert_eq!(
            view.handle_escape_key(esc, gdk::ModifierType::SHIFT_MASK),
            glib::Propagation::Proceed
        );
        assert_eq!(view.cancel_count(), 0);

        // 3. IME preediting active -> Esc must proceed to IME, never cancel turn.
        view.composer().set_ime_preediting_for_test(true);
        assert_eq!(
            view.handle_escape_key(esc, none),
            glib::Propagation::Proceed
        );
        assert_eq!(view.cancel_count(), 0);
        view.composer().set_ime_preediting_for_test(false);

        // 4. Running state without IME preedit -> unmodified Esc cancels and transitions to Cancelling.
        view.composer().input_view.grab_focus();
        assert_eq!(view.handle_escape_key(esc, none), glib::Propagation::Stop);
        assert_eq!(view.cancel_count(), 1);
        // Second Esc while Cancelling does not double-fire.
        assert_eq!(
            view.handle_escape_key(esc, none),
            glib::Propagation::Proceed
        );
        assert_eq!(view.cancel_count(), 1);

        // 5. AwaitingApproval state -> Esc cancels when focus is on message/control area inside view.
        view.set_session_state_for_test(SessionState::AwaitingApproval);
        view.composer().send_stop_btn.grab_focus();
        assert_eq!(view.handle_escape_key(esc, none), glib::Propagation::Stop);
        assert_eq!(view.cancel_count(), 2);

        // 6. Visible popover blocks Esc interception so popover closes first.
        view.composer().set_ready(true);
        view.set_session_state_for_test(SessionState::Running);
        view.composer().perm_btn.popup();
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert!(view.has_visible_popover());
        assert_eq!(
            view.handle_escape_key(esc, none),
            glib::Propagation::Proceed
        );
        assert_eq!(view.cancel_count(), 2);
        view.composer().perm_btn.popdown();
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert!(!view.has_visible_popover());

        // 7. Visible AdwAlertDialog blocks Esc interception.
        let alert = libadwaita::AlertDialog::new(Some("确认"), None);
        alert.add_response("close", "关闭");
        alert.present(Some(&win));
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert_eq!(
            view.handle_escape_key(esc, none),
            glib::Propagation::Proceed
        );
        assert_eq!(view.cancel_count(), 2);
        alert.force_close();
        pump_gtk_for(std::time::Duration::from_millis(30));

        // 8. Right-pane sibling editor is outside ChatSessionView subtree.
        assert!(!right_editor.is_ancestor(&view.widget));
        assert!(!view.widget.is_ancestor(&right_editor));
        right_editor.grab_focus();
        assert!(right_editor.has_focus());

        view.teardown();
        win.close();
        pump_gtk_for(std::time::Duration::from_millis(60));
    });
}

#[test]
fn xvfb_chat_error_humanization_and_retry_callback() {
    use anulus_core::{
        HostSessionEvent,
        agent::{AgentEvent, ErrorCode, ExitOutcome, RuntimeError},
    };

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let worker = worker::Worker::new();
        let retries = Rc::new(RefCell::new(Vec::<chat::RetryTarget>::new()));

        let view = chat::ChatSessionView::new(
            &worker,
            "sess-err".into(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            chat::ChatSessionCallbacks {
                on_retry: Rc::new({
                    let retries = retries.clone();
                    move |target| retries.borrow_mut().push(target)
                }),
                ..chat::ChatSessionCallbacks::noop()
            },
        );

        let forbidden_raw = [
            "SpawnFailed",
            "TransportClosed",
            "Timeout",
            "ResumeUnavailable",
            "TurnBusy",
            "UnsupportedCapability",
            "ProtocolError",
            "InvalidFrame",
        ];

        for (code, expect_retryable) in [
            (ErrorCode::SpawnFailed, true),
            (ErrorCode::TransportClosed, true),
            (ErrorCode::Timeout, true),
            (ErrorCode::ResumeUnavailable, true),
            (ErrorCode::ProtocolError, true),
            (ErrorCode::InvalidFrame, true),
            (ErrorCode::TurnBusy, false),
            (ErrorCode::UnsupportedCapability, false),
        ] {
            view.apply_event(HostSessionEvent::Agent(AgentEvent::Error(
                RuntimeError::new(code, "opening"),
            )));
            assert!(view.error_banner_visible());
            let body = view.error_banner_text();
            for raw in forbidden_raw {
                assert!(
                    !body.contains(raw),
                    "error banner leaked raw enum '{raw}' in '{body}'"
                );
            }
            assert!(
                view.error_banner_tooltip()
                    .is_some_and(|tip| tip.contains("opening")),
                "technical detail should remain available in tooltip"
            );
            assert_eq!(view.retry_banner_button().is_visible(), expect_retryable);
        }

        // Trigger retry from banner on retryable TransportClosed error.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::Error(
            RuntimeError::new(ErrorCode::TransportClosed, "opening"),
        )));
        assert!(view.retry_banner_button().is_visible());
        view.retry_banner_button().emit_clicked();
        assert_eq!(retries.borrow().len(), 1);
        assert_eq!(retries.borrow()[0].session_id, "sess-err");
        assert!(retries.borrow()[0].external_id.is_none());

        // Abnormal exit shows retry button on exited bar and invokes retry callback.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::Exited(ExitOutcome {
            code: Some(1),
            signal: None,
            requested: false,
            group_reaped: true,
        })));
        assert!(view.exited_bar_visible());
        assert!(view.retry_exited_button().is_visible());
        assert!(!view.resume_button_visible());
        view.retry_exited_button().emit_clicked();
        assert_eq!(retries.borrow().len(), 2);

        // Host string error mapping also stays humanized.
        let host_loc = chat::errors::localize_host_error("TurnBusy (set_model)");
        assert!(!host_loc.message.contains("TurnBusy"));
        assert!(!host_loc.retryable);
        assert!(host_loc.technical_detail.contains("TurnBusy"));

        view.teardown();
    });
}

#[test]
fn xvfb_chat_dual_layer_history_replay_no_duplicate_and_sticky_bottom() {
    use anulus_core::{
        HistorySessionStatus, HostSessionEvent, TurnOrigin,
        agent::{
            AgentEvent, ApprovalDisposition, ItemId, ReplayedEntry, ReplayedEntryKind, TurnId,
            TurnStatus,
        },
    };
    use chat::transcript::{
        TranscriptApproval, TranscriptAssistant, TranscriptEntry, TranscriptTool,
        deserialize_transcript, serialize_transcript,
    };

    // 1. Transcript serialization round-trip & sidebar history formatting.
    let sample = vec![
        TranscriptEntry::User {
            text: "请检查源码".into(),
        },
        TranscriptEntry::Governance {
            origin: TurnOrigin::Receipt,
            text: "[ANULUS OUTCOME] status=passed".into(),
        },
        TranscriptEntry::Assistant(Box::new(TranscriptAssistant {
            text: "## 总结\n\n已完成检查。\n".into(),
            thoughts: vec!["先读取文件".into()],
            tools: vec![TranscriptTool {
                title: Some("read_file src/main.rs".into()),
                kind: Some("read".into()),
                status: Some("completed".into()),
                output: Some("ok".into()),
                subagent: None,
            }],
            approvals: vec![TranscriptApproval {
                title: "git status".into(),
                disposition: ApprovalDisposition::Allowed,
            }],
            blocks: Vec::new(),
            status: TurnStatus::Completed,
            model: Some("confirmed-v1".into()),
            usage: None,
        })),
    ];
    let encoded = serialize_transcript(&sample);
    assert_eq!(deserialize_transcript(&encoded), sample);
    assert_eq!(
        sidebar::history_status_text(HistorySessionStatus::Running),
        text(Key::RunningLabel)
    );
    assert_eq!(
        sidebar::history_status_text(HistorySessionStatus::Exited),
        text(Key::ExitedLabel)
    );
    assert_eq!(
        sidebar::history_status_text(HistorySessionStatus::Interrupted),
        text(Key::HistoryStatusInterrupted)
    );
    assert_eq!(
        sidebar::history_status_text(HistorySessionStatus::Failed),
        text(Key::HistoryStatusFailed)
    );
    let now_ms = 1_766_040_000_000_i64;
    assert_eq!(
        sidebar::format_history_time(now_ms - 15_000, now_ms),
        text(Key::HistoryTimeJustNow)
    );
    assert_eq!(
        sidebar::format_history_time(now_ms - 10 * 60_000, now_ms),
        format!("10 {}", text(Key::HistoryTimeMinutesAgo))
    );
    assert_eq!(
        sidebar::format_history_time(now_ms - 2 * 3_600_000, now_ms),
        format!("2 {}", text(Key::HistoryTimeHoursAgo))
    );

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let worker = worker::Worker::new();

        // 2. Long 16-turn local transcript restore -> no ACP duplication, lands at bottom, manual scroll up stays put.
        let mut long_entries = Vec::new();
        for idx in 1..=16 {
            long_entries.push(TranscriptEntry::User {
                text: format!("第 {idx} 轮提问：说明模块 {idx} 的核心职责与边界条件。"),
            });
            long_entries.push(TranscriptEntry::Assistant(Box::new(TranscriptAssistant {
                text: format!(
                    "### 模块 {idx} 说明\n\n这是第 {idx} 轮回复正文，包含多段文字以撑开超视口滚动高度。\n\n- 要点 {idx}.1\n- 要点 {idx}.2\n"
                ),
                thoughts: vec![],
                tools: vec![],
                approvals: vec![],
                blocks: vec![],
                status: TurnStatus::Completed,
                model: Some("sample-v2".into()),
                usage: None,
            })));
        }
        let long_json = serialize_transcript(&long_entries);

        let view = chat::ChatSessionView::new(
            &worker,
            "sess-long-history".into(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            chat::ChatSessionCallbacks::noop(),
        );
        let win = gtk4::Window::builder()
            .default_width(660)
            .default_height(460)
            .child(&view.widget)
            .build();
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            view.widget.width() > 400
        });

        assert!(view.restore_from_transcript_json(&long_json));
        assert_eq!(view.user_bubble_count(), 16);
        assert_eq!(view.restored_card_count(), 16);

        // ACP replay MUST NOT duplicate already-restored local transcript entries.
        let acp_entries = vec![
            ReplayedEntry {
                kind: ReplayedEntryKind::UserMessage,
                id: "u1".into(),
                text: Some("ACP 重复提问".into()),
                tool_kind: None,
                title: None,
                status: None,
                content: vec![],
                subagent: None,
            },
            ReplayedEntry {
                kind: ReplayedEntryKind::AgentMessage,
                id: "a1".into(),
                text: Some("ACP 重复回答".into()),
                tool_kind: None,
                title: None,
                status: None,
                content: vec![],
                subagent: None,
            },
        ];
        assert!(!view.apply_acp_replay(&acp_entries));
        assert_eq!(view.user_bubble_count(), 16);
        assert_eq!(view.restored_card_count(), 16);

        // Wait until all 16 async Markdown surfaces converge and confirm scroll landed at the bottom.
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            let cards = view.restored_cards();
            cards.len() == 16 && cards.iter().all(|c| c.surface().is_some())
        });
        pump_gtk_for(std::time::Duration::from_millis(140));
        let vadj = view.scroll_window().vadjustment();
        assert!(
            vadj.upper() > vadj.page_size() + 300.0,
            "16-turn history must exceed viewport height (upper={}, page={})",
            vadj.upper(),
            vadj.page_size()
        );
        assert!(view.sticky_bottom_enabled());
        assert!(
            vadj.value() + vadj.page_size() >= vadj.upper() - 36.0,
            "restored long history did not auto-anchor to bottom (val={}, page={}, upper={})",
            vadj.value(),
            vadj.page_size(),
            vadj.upper()
        );

        // Manual scroll up immediately disengages sticky_bottom; streaming deltas must NOT yank back down.
        vadj.set_value(0.0);
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert!(!view.sticky_bottom_enabled());
        view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnStarted {
            turn: TurnId(1),
        }));
        view.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
            turn: TurnId(1),
            item: ItemId(1),
            text: "流式增量不应该强拉滚动条。".into(),
        }));
        pump_gtk_for(std::time::Duration::from_millis(60));
        assert!(!view.sticky_bottom_enabled());
        assert!(
            vadj.value() < 40.0,
            "streaming delta yanked user away from manual scroll position: {}",
            vadj.value()
        );

        // Submitting a new user turn re-engages sticky_bottom and scrolls to bottom.
        view.apply_event(HostSessionEvent::TurnSubmitted {
            turn: TurnId(2),
            text: "新消息重新落底".into(),
            origin: TurnOrigin::User,
        });
        pump_gtk_for(std::time::Duration::from_millis(120));
        assert!(view.sticky_bottom_enabled());
        assert!(
            vadj.value() + vadj.page_size() >= vadj.upper() - 36.0,
            "submitting user turn did not scroll back to bottom"
        );
        assert!(view.transcript_json_snapshot().contains("新消息重新落底"));

        view.teardown();
        win.close();

        // 3. Missing local transcript falls back to ACP replayed_entries cleanly.
        let fallback_view = chat::ChatSessionView::new(
            &worker,
            "sess-acp-replay".into(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            chat::ChatSessionCallbacks::noop(),
        );
        assert!(fallback_view.apply_acp_replay(&[
            ReplayedEntry {
                kind: ReplayedEntryKind::UserMessage,
                id: "u1".into(),
                text: Some("Prior question".into()),
                tool_kind: None,
                title: None,
                status: None,
                content: vec![],
                subagent: None,
            },
            ReplayedEntry {
                kind: ReplayedEntryKind::AgentThought,
                id: "t1".into(),
                text: Some("Checking state".into()),
                tool_kind: None,
                title: None,
                status: None,
                content: vec![],
                subagent: None,
            },
            ReplayedEntry {
                kind: ReplayedEntryKind::Tool,
                id: "tool1".into(),
                text: None,
                tool_kind: Some("command".into()),
                title: Some("git status".into()),
                status: Some("completed".into()),
                content: vec!["clean".into()],
                subagent: None,
            },
            ReplayedEntry {
                kind: ReplayedEntryKind::AgentMessage,
                id: "a1".into(),
                text: Some("Prior answer".into()),
                tool_kind: None,
                title: None,
                status: None,
                content: vec![],
                subagent: None,
            },
        ]));
        assert_eq!(fallback_view.user_bubble_count(), 1);
        assert_eq!(fallback_view.restored_card_count(), 1);
        assert!(!fallback_view.apply_acp_replay(&acp_entries));
        let snap = fallback_view.transcript_json_snapshot();
        assert!(snap.contains("Prior question") && snap.contains("Prior answer"));
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            fallback_view
                .restored_cards()
                .first()
                .is_some_and(|card| card.surface().is_some())
        });
        fallback_view.teardown();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn settings_model_discovery_filter_args_env_probe_and_advanced_preservation() {
    use anulus_core::{
        DiscoveredProtocolAgent, EngineAdapter, HomeMode, ProtocolKind, ProtocolPermissionMode,
        config::EngineConfig,
    };
    use settings::model::{
        CommandProbe, EngineDraft, filter_unconfigured_discovered, parse_env_add, parse_env_unset,
        probe_command_in_path, unique_engine_id,
    };
    use std::{
        collections::BTreeMap,
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let make_exec = |name: &str| {
        let path = bin_dir.join(name);
        fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path.canonicalize().unwrap()
    };
    let agy_bin = make_exec("agy");
    let omp_bin = make_exec("omp");
    let codex_bin = make_exec("codex");
    let alias_path = bin_dir.join("my-agy-alias");
    symlink(&agy_bin, &alias_path).unwrap();
    let non_exec = bin_dir.join("not-exec");
    fs::write(&non_exec, "plain text").unwrap();
    fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).unwrap();

    // 1. Command probing covers PATH executables, absolute paths, non-executables, and missing commands.
    let path_env = bin_dir.as_os_str();
    assert_eq!(
        probe_command_in_path("agy", Some(path_env)),
        CommandProbe::Found(agy_bin.clone())
    );
    assert_eq!(
        probe_command_in_path(omp_bin.to_str().unwrap(), Some(path_env)),
        CommandProbe::Found(omp_bin.clone())
    );
    assert_eq!(
        probe_command_in_path("not-exec", Some(path_env)),
        CommandProbe::NotFound
    );
    assert_eq!(
        probe_command_in_path("no-such-tool-xyz", Some(path_env)),
        CommandProbe::NotFound
    );
    assert_eq!(
        probe_command_in_path("   ", Some(path_env)),
        CommandProbe::Empty
    );

    // 2. Discovery filtering checks matching ID, command name, basename, and canonicalized symlink target.
    let discovered = vec![
        DiscoveredProtocolAgent {
            id: "agy".into(),
            display_name: "Antigravity".into(),
            command: "agy".into(),
            resolved_path: agy_bin.clone(),
            protocol: ProtocolKind::Acp,
            adapter: EngineAdapter::Agy,
            default_args: vec!["acp".into()],
        },
        DiscoveredProtocolAgent {
            id: "omp".into(),
            display_name: "Oh My Pi".into(),
            command: "omp".into(),
            resolved_path: omp_bin.clone(),
            protocol: ProtocolKind::Acp,
            adapter: EngineAdapter::Omp,
            default_args: vec!["--mode=acp".into()],
        },
        DiscoveredProtocolAgent {
            id: "codex".into(),
            display_name: "Codex".into(),
            command: "codex".into(),
            resolved_path: codex_bin.clone(),
            protocol: ProtocolKind::Codex,
            adapter: EngineAdapter::Codex,
            default_args: vec!["app-server".into(), "--stdio".into()],
        },
    ];
    let presets = anulus_core::protocol_agent_presets();
    let agy_preset = presets.iter().find(|p| p.id == "agy").unwrap();
    let codex_preset = presets.iter().find(|p| p.id == "codex").unwrap();
    let mut alias_draft = EngineDraft::from_custom(1, "custom-agy".into());
    alias_draft.program = alias_path.display().to_string();
    let codex_draft = EngineDraft::from_protocol_preset(2, "codex-work".into(), codex_preset);
    let remaining = filter_unconfigured_discovered(
        &discovered,
        &[alias_draft.clone(), codex_draft.clone()],
        Some(path_env),
    );
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, "omp");

    // 3. Unique ID generation avoids collisions deterministically.
    let d1 = EngineDraft::from_protocol_preset(1, "agy".into(), agy_preset);
    let d2 = EngineDraft::from_protocol_preset(2, "agy-2".into(), agy_preset);
    assert_eq!(unique_engine_id("agy", &[d1, d2]), "agy-3");
    assert_eq!(unique_engine_id("custom", &[]), "custom");

    // 4. Environment variable validation rejects blank keys, spaces, missing '=', NUL, and ANULUS_ prefix.
    let parsed_add = parse_env_add("\nFOO=bar=baz\nEMPTY_VAL=\n").unwrap();
    assert_eq!(parsed_add.get("FOO").map(String::as_str), Some("bar=baz"));
    assert_eq!(parsed_add.get("EMPTY_VAL").map(String::as_str), Some(""));
    for bad in [
        "NO_EQUALS",
        "=value",
        "BAD KEY=1",
        "ANULUS_SESSION_ID=1",
        "KEY=bad\0val",
    ] {
        assert_eq!(
            parse_env_add(bad).unwrap_err().0,
            Key::SettingsEngineEnvError,
            "expected reject for {bad:?}"
        );
    }
    let parsed_unset = parse_env_unset("HTTP_PROXY\n\nHTTP_PROXY\nNO_COLOR\n").unwrap();
    assert_eq!(parsed_unset, vec!["HTTP_PROXY", "NO_COLOR"]);
    for bad in ["BAD NAME", "FOO=1", "ANULUS_ROLE", "BAD\0KEY"] {
        assert_eq!(
            parse_env_unset(bad).unwrap_err().0,
            Key::SettingsEngineEnvError,
            "expected unset reject for {bad:?}"
        );
    }

    // 5. Editing preserves unexposed advanced fields 100%, and Codex -> ACP cleans only codex_* options.
    let rich = EngineConfig {
        program: "codex".into(),
        adapter: Some(EngineAdapter::Codex),
        home_mode: Some(HomeMode::Native),
        read_only_args: vec!["--legacy-ro".into()],
        enforce_landlock: Some(false),
        model_arg: Some("--legacy-model".into()),
        default_family: Some("codex".into()),
        protocol: Some(ProtocolKind::Codex),
        protocol_args: vec!["app-server".into(), "--note".into(), "with space".into()],
        protocol_read_only_args: vec!["--ro-proto".into()],
        protocol_model_arg: Some("--proto-model".into()),
        protocol_env: BTreeMap::from([("NO_COLOR".into(), "1".into())]),
        protocol_env_unset: vec!["HTTP_PROXY".into()],
        protocol_permission_mode: Some(ProtocolPermissionMode::AutoApprove),
        codex_sandbox: Some("workspace-write".into()),
        codex_approval_policy: Some("on-request".into()),
    };
    let mut draft = EngineDraft::from_existing(1, "codex-main".into(), rich.clone());
    assert_eq!(draft.args_text, "app-server --note 'with space'");
    draft.args_text = "app-server --stdio \"arg with space\"".into();
    let (id, saved_codex) = draft.to_engine_config().unwrap();
    assert_eq!(id, "codex-main");
    assert_eq!(
        saved_codex.protocol_args,
        vec!["app-server", "--stdio", "arg with space"]
    );
    assert_eq!(saved_codex.adapter, rich.adapter);
    assert_eq!(saved_codex.home_mode, rich.home_mode);
    assert_eq!(saved_codex.read_only_args, rich.read_only_args);
    assert_eq!(saved_codex.enforce_landlock, rich.enforce_landlock);
    assert_eq!(saved_codex.model_arg, rich.model_arg);
    assert_eq!(saved_codex.default_family, rich.default_family);
    assert_eq!(
        saved_codex.protocol_read_only_args,
        rich.protocol_read_only_args
    );
    assert_eq!(saved_codex.protocol_model_arg, rich.protocol_model_arg);
    assert_eq!(saved_codex.codex_sandbox, rich.codex_sandbox);
    assert_eq!(
        saved_codex.codex_approval_policy,
        rich.codex_approval_policy
    );
    assert_eq!(
        saved_codex.protocol_permission_mode,
        Some(ProtocolPermissionMode::AutoApprove)
    );

    // Unmatched quotes in args are rejected cleanly.
    let mut bad_args = draft.clone();
    bad_args.args_text = "app-server \"unclosed".into();
    assert_eq!(
        bad_args.to_engine_config().unwrap_err().0,
        Key::SettingsEngineArgsError
    );

    // Switching protocols preserves the approval preference.
    draft.protocol = ProtocolKind::Acp;
    let (_, saved_acp) = draft.to_engine_config().unwrap();
    assert_eq!(saved_acp.protocol, Some(ProtocolKind::Acp));
    assert_eq!(saved_acp.codex_sandbox, None);
    assert_eq!(saved_acp.codex_approval_policy, None);
    assert_eq!(
        saved_acp.protocol_permission_mode,
        rich.protocol_permission_mode
    );
    assert_eq!(saved_acp.home_mode, rich.home_mode);
    assert_eq!(saved_acp.default_family, rich.default_family);
    assert_eq!(
        saved_acp.protocol_read_only_args,
        rich.protocol_read_only_args
    );
    assert_eq!(saved_acp.protocol_model_arg, rich.protocol_model_arg);
}

#[test]
fn xvfb_settings_discovery_append_without_overwrite_probe_and_auto_hide() {
    use anulus_core::{
        DiscoveredProtocolAgent, EngineAdapter, ProtocolKind, RuntimeSettings, config::EngineConfig,
    };
    use settings::SettingsTestHandle;
    use std::collections::BTreeMap;

    run_on_test_gtk(|| {
        install_test_css_once();
        let win = libadwaita::ApplicationWindow::builder()
            .default_width(900)
            .default_height(720)
            .build();
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            win.is_mapped()
        });

        let worker = worker::Worker::new();
        let mut engines = BTreeMap::new();
        engines.insert(
            "primary".into(),
            EngineConfig {
                program: "/bin/sh".into(),
                adapter: None,
                home_mode: None,
                read_only_args: Vec::new(),
                enforce_landlock: None,
                model_arg: None,
                default_family: Some("custom".into()),
                protocol: Some(ProtocolKind::Codex),
                protocol_args: vec!["--flag".into()],
                protocol_read_only_args: Vec::new(),
                protocol_model_arg: None,
                protocol_env: BTreeMap::new(),
                protocol_env_unset: Vec::new(),
                protocol_permission_mode: None,
                codex_sandbox: Some("workspace-write".into()),
                codex_approval_policy: Some("on-request".into()),
            },
        );

        let default_ws = anulus_core::WorkspacesConfig {
            level1: anulus_core::WorkspaceConfigEntry {
                id: "daily".into(),
                path: "root".into(),
            },
            level2: Vec::new(),
            level3: Vec::new(),
        };
        let handle = SettingsTestHandle::open_full_with_host(
            &win,
            worker,
            std::path::PathBuf::new(),
            std::path::PathBuf::new(),
            RuntimeSettings::default(),
            default_ws,
            engines,
            anulus_core::routing::Profiles::new(),
            |_| {},
            false,
        );
        pump_gtk_for(std::time::Duration::from_millis(40));

        let ctrl = handle.controller().expect("controller alive");
        ctrl.set_visible_page("tools");
        assert!(ctrl.detail_group_visible());
        assert_eq!(ctrl.detail_group_title(), "primary");
        assert!(!ctrl.env_expanded(), "env section must start collapsed");
        assert_eq!(
            ctrl.perm_option_count(),
            2,
            "Codex exposes Ask and Auto without redundant Default option"
        );
        assert_eq!(ctrl.perm_selected_index(), 0);
        assert!(
            ctrl.protocol_subtitle().contains("Codex"),
            "Codex tool with codex_* options should advertise clear hint before switching"
        );

        // Edit `primary` unsaved command & args in form, and verify async inline command probe works.
        ctrl.set_command_text("nonexistent-command-for-anulus-probe-test");
        ctrl.set_args_text("--edited \"kept arg\"");
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            ctrl.probe_text() == text(Key::SettingsProbeNotFound) && !ctrl.probe_is_ok()
        });

        ctrl.set_command_text("/bin/sh");
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            ctrl.probe_is_ok() && !ctrl.probe_text().is_empty()
        });

        // Both protocols expose the same two approval strategies (Ask / Auto).
        ctrl.set_protocol_index(0);
        assert_eq!(
            ctrl.perm_option_count(),
            2,
            "ACP exposes Ask and Auto without redundant Default option"
        );
        assert!(ctrl.protocol_subtitle().contains("ACP"));
        ctrl.set_protocol_index(1);
        assert_eq!(ctrl.perm_option_count(), 2);

        // Inject 2 discovered CLIs -> discovered group becomes visible.
        let agy = DiscoveredProtocolAgent {
            id: "agy".into(),
            display_name: "Antigravity".into(),
            command: "agy".into(),
            resolved_path: std::path::PathBuf::from("/usr/local/bin/agy"),
            protocol: ProtocolKind::Acp,
            adapter: EngineAdapter::Agy,
            default_args: vec!["acp".into()],
        };
        let omp = DiscoveredProtocolAgent {
            id: "omp".into(),
            display_name: "Oh My Pi".into(),
            command: "omp".into(),
            resolved_path: std::path::PathBuf::from("/usr/local/bin/omp"),
            protocol: ProtocolKind::Acp,
            adapter: EngineAdapter::Omp,
            default_args: vec!["--mode=acp".into()],
        };
        ctrl.set_discovered_agents(vec![agy.clone(), omp.clone()]);
        assert!(ctrl.discovered_group_visible());
        assert_eq!(ctrl.discovered_row_count(), 2);

        // Adding a preset appends a new item and selects it WITHOUT overwriting `primary`'s unsaved edits.
        ctrl.add_custom_engine();
        assert_eq!(ctrl.selected_id().as_deref(), Some("custom"));
        ctrl.set_id_text("custom-renamed");
        assert_eq!(ctrl.detail_group_title(), "custom-renamed");
        assert_eq!(ctrl.selected_id().as_deref(), Some("custom-renamed"));
        let snap = ctrl.drafts_snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[0].id, "primary");
        assert_eq!(snap[0].args_text, "--edited \"kept arg\"");

        // Clicking Add on discovered `agy` appends without overwriting `custom`, shrinking discovered list to 1.
        ctrl.add_discovered(&agy);
        assert_eq!(ctrl.selected_id().as_deref(), Some("agy"));
        assert_eq!(ctrl.drafts_snapshot().len(), 3);
        assert!(ctrl.discovered_group_visible());
        assert_eq!(ctrl.discovered_row_count(), 1);

        // Clicking Add on remaining discovered `omp` auto-hides the entire discovered group!
        ctrl.add_discovered(&omp);
        assert_eq!(ctrl.selected_id().as_deref(), Some("omp"));
        assert_eq!(ctrl.drafts_snapshot().len(), 4);
        assert_eq!(ctrl.discovered_row_count(), 0);
        assert!(
            !ctrl.discovered_group_visible(),
            "discovered group must auto-hide once all CLIs are added"
        );

        // Removing `omp` brings it back into the discovered group automatically.
        let omp_key = ctrl.find_key_by_id("omp").unwrap();
        ctrl.remove_engine(omp_key);
        assert!(ctrl.discovered_group_visible());
        assert_eq!(ctrl.discovered_row_count(), 1);

        drop(ctrl);
        if let Some(window) = handle.window() {
            window.close();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle.controller().is_none()
        });
        win.close();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn xvfb_settings_joint_save_profile_guard_auto_close_and_zero_leak() {
    use anulus_core::{Config, HomeMode, ProtocolKind};
    use settings::SettingsTestHandle;
    use std::{cell::Cell, fs};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("home")).unwrap();
        fs::create_dir_all(root.join("root/runs")).unwrap();
        fs::create_dir_all(root.join("area")).unwrap();
        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            r#"
confirm_before_dispatch = true

[level1]
id = "daily"
path = "root"

[[level2]]
id = "studio"
path = "area"

[engines.primary]
program = "/bin/sh"
home_mode = "native"
default_family = "gemini"
protocol = "acp"
protocol_args = ["-c", "true"]
protocol_read_only_args = ["--plan-only"]
protocol_model_arg = "--model"

[engines.secondary]
program = "/bin/sh"
protocol = "codex"
protocol_args = ["-c", "true"]
codex_sandbox = "workspace-write"
codex_approval_policy = "on-request"

[profiles]
general = [{ engine = "primary" }]

[proxy]
strict_direct = true
default_profile = "local"

[proxy.profiles.local.env]
HTTP_PROXY = "http://127.0.0.1:9"

[[proxy.rules]]
engines = ["secondary"]
profile = "local"
"#,
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(std::cell::Cell::new(false));
        let cfg_clone = config_path.clone();
        let home_clone = root.join("home");
        worker.call::<worker::Outcome<worker::Choices>>(
            move |state| state.start(cfg_clone, &home_clone),
            {
                let started = started.clone();
                move |res| {
                    res.expect("start host backend");
                    started.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            started.get()
        });

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(900)
            .default_height(720)
            .build();
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            win.is_mapped()
        });

        let load_all = || {
            let loaded = Config::load(&config_path, &root.join("home")).unwrap();
            (
                loaded.runtime_settings(),
                loaded.configured_workspaces().clone(),
                loaded.engines,
                loaded.profiles,
            )
        };

        // 1. Validation failures keep dialog open, surface errors, and leave disk untouched.
        let (runtime, workspaces, engines, profiles) = load_all();
        let refreshed = Rc::new(RefCell::new(Vec::<Vec<String>>::new()));
        let handle = SettingsTestHandle::open_full_with_host(
            &win,
            worker.clone(),
            root.join("home"),
            config_path.clone(),
            runtime,
            workspaces,
            engines,
            profiles,
            {
                let refreshed = refreshed.clone();
                move |choices| refreshed.borrow_mut().push(choices.engines)
            },
            false,
        );
        pump_gtk_for(std::time::Duration::from_millis(40));

        let initial_bytes = fs::read(&config_path).unwrap();
        {
            let ctrl = handle.controller().unwrap();
            ctrl.set_visible_page("tools");
            ctrl.set_env_add_text("ANULUS_BLOCKED=1");
            ctrl.trigger_save();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_saving() && c.footer_has_error())
        });
        {
            let ctrl = handle.controller().unwrap();
            assert_eq!(ctrl.footer_status_text(), text(Key::SettingsEngineEnvError));
            assert!(handle.window().is_some());
            assert_eq!(fs::read(&config_path).unwrap(), initial_bytes);

            // Clear invalid env; now try deleting `primary` (referenced by profiles.general).
            ctrl.set_env_add_text("NO_COLOR=1");
            ctrl.set_env_unset_text("HTTP_PROXY");
            let primary_key = ctrl.find_key_by_id("primary").unwrap();
            ctrl.remove_engine(primary_key);
            ctrl.trigger_save();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_saving() && c.footer_has_error())
        });
        {
            let ctrl = handle.controller().unwrap();
            assert_eq!(
                ctrl.footer_status_text(),
                text(Key::SettingsEngineProfileRefError)
            );
            assert_eq!(ctrl.active_tab(), settings::model::SettingsTab::Routing);
            assert_eq!(fs::read(&config_path).unwrap(), initial_bytes);
            assert!(refreshed.borrow().is_empty());
        }
        if let Some(window) = handle.window() {
            window.close();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle.controller().is_none() && handle.window().is_none()
        });

        // 2. Joint save: add `omp` + reference `omp` in proxy rules -> succeeds, preserves advanced fields,
        //    refreshes engine choices, auto-closes dialog, and drops controller+dialog with 0 cycles!
        let (runtime, workspaces, engines, profiles) = load_all();
        let handle = SettingsTestHandle::open_full_with_host(
            &win,
            worker.clone(),
            root.join("home"),
            config_path.clone(),
            runtime,
            workspaces,
            engines,
            profiles,
            {
                let refreshed = refreshed.clone();
                move |choices| refreshed.borrow_mut().push(choices.engines)
            },
            false,
        );
        pump_gtk_for(std::time::Duration::from_millis(40));
        {
            let ctrl = handle.controller().unwrap();
            let omp_preset = anulus_core::protocol_agent_presets()
                .iter()
                .find(|p| p.id == "omp")
                .unwrap();
            ctrl.add_protocol_preset(omp_preset);
            ctrl.set_command_text("/bin/sh");
            ctrl.set_args_text("-c true");
            ctrl.set_proxy_text(
                r#"
strict_direct = true
default_profile = "local"

[profiles.local.env]
HTTP_PROXY = "http://127.0.0.1:9"

[[rules]]
engines = ["secondary"]
profile = "local"

[[rules]]
engines = ["omp"]
profile = "local"
"#,
            );
            ctrl.trigger_save();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            handle.controller().is_none() && handle.window().is_none()
        });
        assert_eq!(
            refreshed.borrow().last().unwrap(),
            &vec![
                "omp".to_owned(),
                "primary".to_owned(),
                "secondary".to_owned()
            ]
        );
        let reloaded = Config::load(&config_path, &root.join("home")).unwrap();
        assert!(reloaded.engines.contains_key("omp"));
        assert_eq!(reloaded.proxy.rules.len(), 2);
        assert_eq!(
            reloaded.engines["primary"].home_mode,
            Some(HomeMode::Native)
        );
        assert_eq!(
            reloaded.engines["primary"].default_family.as_deref(),
            Some("gemini")
        );
        assert_eq!(
            reloaded.engines["primary"].protocol_read_only_args,
            vec!["--plan-only"]
        );
        assert_eq!(
            reloaded.engines["secondary"].codex_sandbox.as_deref(),
            Some("workspace-write")
        );

        // 3. Joint save: delete `secondary` AND drop its proxy rule in one atomic save!
        let (runtime, workspaces, engines, profiles) = load_all();
        let handle = SettingsTestHandle::open_full_with_host(
            &win,
            worker.clone(),
            root.join("home"),
            config_path.clone(),
            runtime,
            workspaces,
            engines,
            profiles,
            {
                let refreshed = refreshed.clone();
                move |choices| refreshed.borrow_mut().push(choices.engines)
            },
            false,
        );
        pump_gtk_for(std::time::Duration::from_millis(40));
        {
            let ctrl = handle.controller().unwrap();
            let sec_key = ctrl.find_key_by_id("secondary").unwrap();
            ctrl.remove_engine(sec_key);
            ctrl.set_proxy_text(
                r#"
strict_direct = true
default_profile = "local"

[profiles.local.env]
HTTP_PROXY = "http://127.0.0.1:9"

[[rules]]
engines = ["omp"]
profile = "local"
"#,
            );
            ctrl.trigger_save();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            handle.controller().is_none() && handle.window().is_none()
        });
        assert_eq!(
            refreshed.borrow().last().unwrap(),
            &vec!["omp".to_owned(), "primary".to_owned()]
        );
        let final_cfg = Config::load(&config_path, &root.join("home")).unwrap();
        assert!(!final_cfg.engines.contains_key("secondary"));
        assert_eq!(final_cfg.engines["omp"].protocol, Some(ProtocolKind::Acp));
        assert_eq!(final_cfg.proxy.rules.len(), 1);

        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        win.close();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn window_resume_profile_and_retry_latest_permission_mode_follow_live_state() {
    use anulus_core::{
        ProtocolKind, ProtocolPermissionMode, ProtocolSessionOverview, Role, SessionOverview,
        agent::{PermissionMode, SessionControls, SessionState},
    };
    use std::path::PathBuf;

    // 1. Resume profile resolution avoids hardcoded "general" when saved or custom profiles exist.
    assert_eq!(
        window::resolve_session_profile(Some("coding"), Some(&["general".into(), "coding".into()]),),
        "coding"
    );
    assert_eq!(
        window::resolve_session_profile(None, Some(&["review".into(), "fast".into()])),
        "review"
    );
    assert_eq!(
        window::resolve_session_profile(Some("   "), Some(&["review".into(), "general".into()])),
        "general"
    );

    // 2. Retry/resume reads live updated permission mode instead of stale initial launch permission.
    let mut session = SessionOverview {
        session_id: "sess-1".into(),
        label: None,
        role: Role::L2Interactive,
        workspace: "studio".into(),
        cwd: PathBuf::from("/tmp"),
        engine: "acp-mock".into(),
        model: None,
        requested_model: None,
        job_id: None,
        task_id: None,
        governance_workspace: None,
        parent_session_id: None,
        parent_job_id: None,
        handoff_origin: None,
        batch_id: None,
        title: None,
        brief_version: None,
        waiting_reply: false,
        protocol: ProtocolSessionOverview {
            protocol: ProtocolKind::Acp,
            state: SessionState::Ready,
            pending_approvals: Vec::new(),
            pending_inbox_count: 0,
            queued_user_turns: Vec::new(),
            permission_mode: PermissionMode::AutoApprove,
            access_mode: anulus_core::AccessMode::Write,
            permission_locked: false,
            can_switch_permission_live: true,
            controls: SessionControls::default(),
            active_turn: None,
            capabilities: None,
            engine_session_id: None,
            exit: None,
        },
    };
    assert_eq!(
        window::resolve_latest_permission_mode(&session),
        Some(ProtocolPermissionMode::AutoApprove)
    );

    session.protocol.permission_mode = PermissionMode::Interactive;
    assert_eq!(
        window::resolve_latest_permission_mode(&session),
        Some(ProtocolPermissionMode::Interactive)
    );

    // Read-only access preserves the approval preference.
    session.protocol.access_mode = anulus_core::AccessMode::ReadOnly;
    assert_eq!(
        window::resolve_latest_permission_mode(&session),
        Some(ProtocolPermissionMode::Interactive)
    );
    session.protocol.permission_locked = true;
    assert_eq!(window::resolve_latest_permission_mode(&session), None);
}

fn collect_separators_in_widget(root: &gtk4::Widget, out: &mut Vec<gtk4::Separator>) {
    if let Ok(sep) = root.clone().downcast::<gtk4::Separator>() {
        out.push(sep);
    }
    let mut child = root.first_child();
    while let Some(next) = child {
        collect_separators_in_widget(&next, out);
        child = next.next_sibling();
    }
}

fn widget_has_focus_within(target: &gtk4::Widget) -> bool {
    if target.has_focus() {
        return true;
    }
    target
        .root()
        .and_then(|root| root.focus())
        .is_some_and(|focused| focused == *target || focused.is_ancestor(target))
}

fn build_large_model_controls_fixture() -> anulus_core::agent::SessionControls {
    use anulus_core::agent::{ModelOption, SessionControls, ThoughtLevelOption};

    let mut models = Vec::with_capacity(120);

    // 3 duplicate-display pairs near the top + 1 duplicate-display pair near index 85 (including multi-slash ID).
    let top_duplicate_pairs = [
        ("alpha-cloud/nova-pro", "Nova Pro"),
        ("beta-api/nova-pro", "Nova Pro"),
        ("beta-api/atlas-fast", "Atlas Fast"),
        ("gamma-hub/atlas-fast", "Atlas Fast"),
        ("gamma-hub/org/prism-mini", "Prism Mini"),
        ("delta-lab/prism-mini", "Prism Mini"),
    ];
    for (id, name) in top_duplicate_pairs {
        models.push(ModelOption {
            id: id.into(),
            name: name.into(),
            description: None,
            thought_levels: vec![],
            default_thought_level_id: None,
        });
    }

    // Ultra-long 84-character display name + long ID to stress popover width bounds.
    let ultra_long_name =
        "Enterprise Reasoning Model With Extended Context Window And Multimodal Pipeline V4.2";
    assert!(ultra_long_name.chars().count() >= 80);
    models.push(ModelOption {
        id: "delta-lab/enterprise-reasoning-model-with-extended-context-window-and-multimodal-pipeline-v4-2".into(),
        name: ultra_long_name.into(),
        description: None,
        thought_levels: vec![],
        default_thought_level_id: None,
    });

    // Fill 111 unique models, placing the 4th duplicate pair around index 85 so the selected item tests
    // both post-layout auto-scroll AND [label, .chat-pop-tag, .chat-pop-check] ordering together.
    let providers = ["alpha-cloud", "beta-api", "gamma-hub", "delta-lab"];
    for idx in 1..=111 {
        if idx == 79 {
            models.push(ModelOption {
                id: "alpha-cloud/vega-ultra".into(),
                name: "Vega Ultra".into(),
                description: None,
                thought_levels: vec![],
                default_thought_level_id: None,
            });
            models.push(ModelOption {
                id: "delta-lab/vega-ultra".into(),
                name: "Vega Ultra".into(),
                description: None,
                thought_levels: vec![],
                default_thought_level_id: None,
            });
        }
        let provider = providers[idx % providers.len()];
        models.push(ModelOption {
            id: format!("{provider}/catalog-model-{idx:03}"),
            name: format!("Catalog Model {idx:03}"),
            description: None,
            thought_levels: vec![],
            default_thought_level_id: None,
        });
    }
    assert_eq!(models.len(), 120);
    assert_eq!(models[85].id, "alpha-cloud/vega-ultra");

    let thought_levels = ["minimal", "low", "medium", "high", "xhigh"]
        .into_iter()
        .map(|level| ThoughtLevelOption {
            id: level.into(),
            name: level.into(),
            description: None,
        })
        .collect();

    SessionControls {
        current_model_id: Some(models[85].id.clone()),
        current_thought_level_id: Some("medium".into()),
        models,
        thought_levels,
        model_config_id: None,
        thought_level_config_id: None,
    }
}

#[test]
fn xvfb_chat_composer_large_model_popover_search_disambiguation_bounds_and_esc() {
    use anulus_core::{
        HostSessionEvent,
        agent::{AgentEvent, ModelOption, SessionControls, SessionState},
    };
    use gtk4::{gdk, pango};

    run_on_test_gtk(|| {
        install_test_css_once();
        let large_controls = build_large_model_controls_fixture();
        let selected_models = Rc::new(RefCell::new(Vec::<String>::new()));
        let selected_thoughts = Rc::new(RefCell::new(Vec::<String>::new()));

        let composer = chat::composer::ChatComposer::new(chat::composer::ComposerCallbacks {
            on_submit: Rc::new(|_| {}),
            on_cancel: Rc::new(|| {}),
            on_escape: Rc::new(|_, _| glib::Propagation::Proceed),
            on_select_model: Rc::new({
                let selected_models = selected_models.clone();
                move |id| selected_models.borrow_mut().push(id)
            }),
            on_select_thought: Rc::new({
                let selected_thoughts = selected_thoughts.clone();
                move |id| selected_thoughts.borrow_mut().push(id)
            }),
            on_select_permission: Rc::new(|_| {}),
        });
        let weak_composer = Rc::downgrade(&composer);

        let win = gtk4::Window::builder()
            .default_width(720)
            .default_height(520)
            .child(&composer.widget)
            .build();
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            composer.card.width() > 450 && win.is_mapped()
        });

        composer.set_ready(true);
        composer.set_controls(&large_controls, None);

        // ① Measure popover child before popup (120 models + 84-char model name) to verify strict bounds.
        for (label, pop) in [
            ("model_popover", composer.model_popover()),
            ("combined_popover", composer.combined_popover()),
        ] {
            let child = pop.child().expect("popover child");
            let (min_w, nat_w, _, _) = child.measure(gtk4::Orientation::Horizontal, -1);
            let (min_h, nat_h, _, _) = child.measure(gtk4::Orientation::Vertical, -1);
            assert!(
                min_h > 0 && min_h <= 420 && nat_h > 0 && nat_h <= 420,
                "{label} child measured height out of bounds: min_h={min_h}, nat_h={nat_h}"
            );
            assert!(
                min_w > 0 && nat_w > 0 && nat_w <= 380,
                "{label} child measured width out of bounds: min_w={min_w}, nat_w={nat_w}"
            );
        }

        // Pop up model_popover in wide mode and verify visibility, measured + allocated bounds, focus, and auto-scroll to model #85.
        composer.model_btn.popup();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            composer.model_popover().is_visible()
                && composer
                    .model_popover_scroll()
                    .is_some_and(|s| s.vadjustment().value() > 100.0)
        });
        assert!(composer.model_popover().is_visible());
        let (pop_min_w, pop_nat_w, _, _) = composer
            .model_popover()
            .measure(gtk4::Orientation::Horizontal, -1);
        let (pop_min_h, pop_nat_h, _, _) = composer
            .model_popover()
            .measure(gtk4::Orientation::Vertical, -1);
        assert!(
            pop_min_h > 0 && pop_min_h <= 420 && pop_nat_h > 0 && pop_nat_h <= 420,
            "model_popover measured height out of bounds: min_h={pop_min_h}, nat_h={pop_nat_h}"
        );
        assert!(
            pop_min_w > 0 && pop_nat_w > 0 && pop_nat_w <= 380,
            "model_popover measured width out of bounds: min_w={pop_min_w}, nat_w={pop_nat_w}"
        );
        assert!(
            composer.model_popover().height() <= 420 && composer.model_popover().width() <= 380,
            "model_popover allocated size exceeded cap: {}x{}",
            composer.model_popover().width(),
            composer.model_popover().height()
        );

        let model_search = composer.model_search_entry().expect("model search entry");
        let model_empty = composer.model_empty_label().expect("model empty label");
        let model_scroll = composer.model_popover_scroll().expect("model scroll");
        assert!(model_search.is_visible());
        assert!(!model_search.is_ancestor(&model_scroll));
        assert_eq!(
            model_search.placeholder_text().as_deref(),
            Some(i18n::text(i18n::Key::ChatModelSearchPlaceholder))
        );
        assert!(widget_has_focus_within(model_search.upcast_ref()));
        assert!(!model_empty.is_visible());
        assert!(
            model_scroll.vadjustment().value() > 100.0,
            "opening popover did not scroll selected model #85 into view (vadj={})",
            model_scroll.vadjustment().value()
        );

        // ③ Verify tooltips, ellipsization, max_width_chars, and duplicate provider tags across all 120 buttons.
        let mut model_btns = Vec::new();
        collect_buttons_in_widget(&composer.model_popover().child().unwrap(), &mut model_btns);
        assert_eq!(model_btns.len(), 120);
        let expected_tags: std::collections::HashMap<&str, &str> = [
            ("alpha-cloud/nova-pro", "alpha-cloud"),
            ("beta-api/nova-pro", "beta-api"),
            ("beta-api/atlas-fast", "beta-api"),
            ("gamma-hub/atlas-fast", "gamma-hub"),
            ("gamma-hub/org/prism-mini", "gamma-hub"),
            ("delta-lab/prism-mini", "delta-lab"),
            ("delta-lab/vega-ultra", "delta-lab"),
            ("alpha-cloud/vega-ultra", "alpha-cloud"),
        ]
        .into_iter()
        .collect();
        for (opt, btn) in large_controls.models.iter().zip(model_btns.iter()) {
            assert_eq!(btn.tooltip_text().as_deref(), Some(opt.id.as_str()));
            let row = btn
                .child()
                .expect("item row")
                .downcast::<gtk4::Box>()
                .expect("item row box");
            let mut row_children = Vec::new();
            let mut child = row.first_child();
            while let Some(c) = child {
                row_children.push(c.clone());
                child = c.next_sibling();
            }
            let title_label = row_children[0]
                .clone()
                .downcast::<gtk4::Label>()
                .expect("title label first");
            assert_eq!(title_label.ellipsize(), pango::EllipsizeMode::End);
            assert_eq!(title_label.max_width_chars(), 28);

            let tag_labels: Vec<gtk4::Label> = row_children
                .iter()
                .filter_map(|w| w.clone().downcast::<gtk4::Label>().ok())
                .filter(|l| l.has_css_class("chat-pop-tag"))
                .collect();
            if let Some(&expected_provider) = expected_tags.get(opt.id.as_str()) {
                assert_eq!(
                    tag_labels.len(),
                    1,
                    "duplicate display model {} missing provider tag",
                    opt.id
                );
                assert_eq!(tag_labels[0].text(), expected_provider);
                // Tag sits right after title label and before any checkmark icon.
                assert_eq!(
                    row_children[1],
                    tag_labels[0].clone().upcast::<gtk4::Widget>()
                );
                if large_controls.current_model_id.as_deref() == Some(opt.id.as_str()) {
                    assert_eq!(
                        row_children.len(),
                        3,
                        "selected duplicate model {} must render [label, tag, check]",
                        opt.id
                    );
                    assert!(row_children[2].has_css_class("chat-pop-check"));
                }
            } else {
                assert!(
                    tag_labels.is_empty(),
                    "unique display model {} must not show provider tag",
                    opt.id
                );
            }
        }

        // ② Filter by model display name (case-insensitive), provider prefix, no-match empty hint, clear, click, and reopen reset.
        model_search.set_text("NOVA PRO");
        let visible_nova: Vec<&gtk4::Button> =
            model_btns.iter().filter(|b| b.is_visible()).collect();
        assert_eq!(visible_nova.len(), 2);
        assert_eq!(
            visible_nova[0].tooltip_text().as_deref(),
            Some("alpha-cloud/nova-pro")
        );
        assert_eq!(
            visible_nova[1].tooltip_text().as_deref(),
            Some("beta-api/nova-pro")
        );
        assert!(!model_empty.is_visible());

        model_search.set_text("GAMMA-HUB/ORG/PRISM");
        let visible_prefix: Vec<&gtk4::Button> =
            model_btns.iter().filter(|b| b.is_visible()).collect();
        assert_eq!(visible_prefix.len(), 1);
        assert_eq!(
            visible_prefix[0].tooltip_text().as_deref(),
            Some("gamma-hub/org/prism-mini")
        );
        assert!(!model_empty.is_visible());

        model_search.set_text("definitely-no-matching-model-999");
        assert_eq!(model_btns.iter().filter(|b| b.is_visible()).count(), 0);
        assert!(model_empty.is_visible());
        assert_eq!(
            model_empty.text(),
            i18n::text(i18n::Key::ChatModelNoMatchLabel)
        );

        model_search.set_text("");
        assert_eq!(model_btns.iter().filter(|b| b.is_visible()).count(), 120);
        assert!(!model_empty.is_visible());

        // Filter to a specific duplicate model via provider prefix, click it -> callback receives exact ID & popover closes.
        model_search.set_text("beta-api/atlas");
        let visible_target: Vec<&gtk4::Button> =
            model_btns.iter().filter(|b| b.is_visible()).collect();
        assert_eq!(visible_target.len(), 1);
        visible_target[0].emit_clicked();
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert_eq!(selected_models.borrow().as_slice(), ["beta-api/atlas-fast"]);
        assert!(!composer.model_popover().is_visible());

        // Re-opening model_popover automatically clears any stale query, restores all 120 items, and re-scrolls to selected #85.
        model_search.set_text("stale-before-show");
        composer.model_btn.popup();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            composer.model_popover().is_visible() && model_scroll.vadjustment().value() > 100.0
        });
        assert!(composer.model_popover().is_visible());
        assert!(model_search.text().is_empty());
        assert_eq!(model_btns.iter().filter(|b| b.is_visible()).count(), 120);
        assert!(!model_empty.is_visible());
        assert!(model_scroll.vadjustment().value() > 100.0);
        composer.model_btn.popdown();
        pump_gtk_for(std::time::Duration::from_millis(30));

        // Narrow mode combined_popover: model search filters ONLY models and leaves separator + thought section intact.
        composer.set_stage_width(360);
        assert!(composer.is_narrow());
        composer.combined_btn.popup();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            composer.combined_popover().is_visible()
                && composer
                    .combined_popover_scroll()
                    .is_some_and(|s| s.vadjustment().value() > 100.0)
        });
        let (comb_min_w, comb_nat_w, _, _) = composer
            .combined_popover()
            .measure(gtk4::Orientation::Horizontal, -1);
        let (comb_min_h, comb_nat_h, _, _) = composer
            .combined_popover()
            .measure(gtk4::Orientation::Vertical, -1);
        let comb_search_h = composer
            .combined_search_entry()
            .unwrap()
            .measure(gtk4::Orientation::Vertical, -1)
            .1;
        let comb_scroll_h = composer
            .combined_popover_scroll()
            .unwrap()
            .measure(gtk4::Orientation::Vertical, -1)
            .1;
        let comb_child_h = composer
            .combined_popover()
            .child()
            .unwrap()
            .measure(gtk4::Orientation::Vertical, -1)
            .1;
        assert!(
            comb_min_h > 0 && comb_min_h <= 420 && comb_nat_h > 0 && comb_nat_h <= 420,
            "combined_popover measured height out of bounds: min_h={comb_min_h}, nat_h={comb_nat_h} (search={comb_search_h}, scroll={comb_scroll_h}, outer={comb_child_h})"
        );
        assert!(
            comb_min_w > 0 && comb_nat_w > 0 && comb_nat_w <= 380,
            "combined_popover measured width out of bounds: min_w={comb_min_w}, nat_w={comb_nat_w}"
        );
        assert!(
            composer.combined_popover().height() <= 420
                && composer.combined_popover().width() <= 380,
            "combined_popover allocated size exceeded cap: {}x{}",
            composer.combined_popover().width(),
            composer.combined_popover().height()
        );

        let combined_search = composer
            .combined_search_entry()
            .expect("combined search entry");
        let combined_empty = composer
            .combined_empty_label()
            .expect("combined empty label");
        let combined_scroll = composer.combined_popover_scroll().expect("combined scroll");
        assert!(combined_search.is_visible());
        assert!(
            combined_scroll.vadjustment().value() > 100.0,
            "opening combined_popover did not scroll selected model #85 into view (vadj={})",
            combined_scroll.vadjustment().value()
        );

        let mut combined_btns = Vec::new();
        collect_buttons_in_widget(
            &composer.combined_popover().child().unwrap(),
            &mut combined_btns,
        );
        assert_eq!(combined_btns.len(), 125);
        let (combined_model_btns, combined_thought_btns) = combined_btns.split_at(120);
        for (opt, btn) in large_controls.models.iter().zip(combined_model_btns.iter()) {
            assert_eq!(btn.tooltip_text().as_deref(), Some(opt.id.as_str()));
        }
        let mut combined_seps = Vec::new();
        collect_separators_in_widget(
            &composer.combined_popover().child().unwrap(),
            &mut combined_seps,
        );
        assert_eq!(combined_seps.len(), 1);
        let mut combined_labels = Vec::new();
        collect_labels_in_widget(
            &composer.combined_popover().child().unwrap(),
            &mut combined_labels,
        );
        let thought_header = combined_labels
            .iter()
            .find(|l| l.text() == i18n::text(i18n::Key::ChatThoughtSectionTitle))
            .expect("thought section header")
            .clone();

        combined_search.set_text("no-match-in-narrow-popover");
        assert_eq!(
            combined_model_btns
                .iter()
                .filter(|b| b.is_visible())
                .count(),
            0
        );
        assert!(combined_empty.is_visible());
        assert!(combined_seps[0].is_visible());
        assert!(thought_header.is_visible());
        assert!(combined_thought_btns.iter().all(|b| b.is_visible()));

        combined_search.set_text("delta-lab/vega");
        let visible_narrow: Vec<&gtk4::Button> = combined_model_btns
            .iter()
            .filter(|b| b.is_visible())
            .collect();
        assert_eq!(visible_narrow.len(), 1);
        assert_eq!(
            visible_narrow[0].tooltip_text().as_deref(),
            Some("delta-lab/vega-ultra")
        );
        assert!(combined_thought_btns.iter().all(|b| b.is_visible()));
        visible_narrow[0].emit_clicked();
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert_eq!(
            selected_models.borrow().as_slice(),
            ["beta-api/atlas-fast", "delta-lab/vega-ultra"]
        );
        assert!(!composer.combined_popover().is_visible());

        // Re-opening combined_popover clears old query; clicking thought option still works.
        composer.combined_btn.popup();
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert!(combined_search.text().is_empty());
        assert_eq!(
            combined_model_btns
                .iter()
                .filter(|b| b.is_visible())
                .count(),
            120
        );
        combined_thought_btns[4].emit_clicked();
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert_eq!(selected_thoughts.borrow().as_slice(), ["xhigh"]);
        assert!(!composer.combined_popover().is_visible());

        // ⑤ Short list (3 models) hides search entry; repeated identical set_controls does NOT rebuild buttons.
        let short_controls = SessionControls {
            models: (1..=3)
                .map(|i| ModelOption {
                    id: format!("short-provider/model-{i}"),
                    name: format!("Short Model {i}"),
                    description: None,
                    thought_levels: vec![],
                    default_thought_level_id: None,
                })
                .collect(),
            thought_levels: vec![],
            current_model_id: Some("short-provider/model-1".into()),
            current_thought_level_id: None,
            model_config_id: None,
            thought_level_config_id: None,
        };
        composer.set_controls(&short_controls, None);
        assert!(
            !composer
                .model_search_entry()
                .expect("short model search")
                .is_visible()
        );
        assert!(
            !composer
                .combined_search_entry()
                .expect("short combined search")
                .is_visible()
        );
        let mut short_before = Vec::new();
        collect_buttons_in_widget(
            &composer.model_popover().child().unwrap(),
            &mut short_before,
        );
        assert_eq!(short_before.len(), 3);
        let mut short_combined_before = Vec::new();
        collect_buttons_in_widget(
            &composer.combined_popover().child().unwrap(),
            &mut short_combined_before,
        );
        assert_eq!(short_combined_before.len(), 3);

        composer.set_controls(&short_controls, None);
        let mut short_after = Vec::new();
        collect_buttons_in_widget(&composer.model_popover().child().unwrap(), &mut short_after);
        let mut short_combined_after = Vec::new();
        collect_buttons_in_widget(
            &composer.combined_popover().child().unwrap(),
            &mut short_combined_after,
        );
        assert_eq!(short_before, short_after);
        assert_eq!(short_combined_before, short_combined_after);

        drop(short_before);
        drop(short_after);
        drop(short_combined_before);
        drop(short_combined_after);
        drop(model_btns);
        drop(combined_btns);
        drop(combined_seps);
        drop(combined_labels);
        drop(thought_header);
        drop(model_search);
        drop(model_empty);
        drop(model_scroll);
        drop(combined_search);
        drop(combined_empty);
        drop(combined_scroll);
        win.close();
        drop(composer);
        pump_gtk_for(std::time::Duration::from_millis(50));
        assert!(
            weak_composer.upgrade().is_none(),
            "ChatComposer leaked strong reference cycle after popover rebuild and close"
        );

        // ④ SearchEntry focused while ChatSessionView is Running: Esc must NOT cancel turn, stop-search closes popover.
        let dir = tempfile::tempdir().unwrap();
        let worker = worker::Worker::new();
        let view = chat::ChatSessionView::new(
            &worker,
            "sess-popover-esc".into(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            chat::ChatSessionCallbacks::noop(),
        );
        let app_win = libadwaita::ApplicationWindow::builder()
            .default_width(760)
            .default_height(520)
            .content(&view.widget)
            .build();
        app_win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            view.widget.is_mapped()
        });

        view.apply_event(HostSessionEvent::Agent(AgentEvent::ControlsUpdated(
            large_controls.clone(),
        )));
        view.composer().set_ready(true);

        // Wide model_popover Esc & stop-search check.
        view.composer().model_btn.popup();
        let esc_search = view
            .composer()
            .model_search_entry()
            .expect("view model search");
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            view.composer().model_popover().is_visible()
                && widget_has_focus_within(esc_search.upcast_ref())
        });
        view.set_session_state_for_test(SessionState::Running);
        assert!(view.has_visible_popover());
        assert_eq!(
            view.handle_escape_key(gdk::Key::Escape, gdk::ModifierType::empty()),
            glib::Propagation::Proceed
        );
        assert_eq!(view.cancel_count(), 0);
        esc_search.emit_by_name::<()>("stop-search", &[]);
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert!(!view.composer().model_popover().is_visible());
        assert!(!view.has_visible_popover());
        assert_eq!(view.cancel_count(), 0);

        // Narrow combined_popover Esc & stop-search check.
        view.composer().set_stage_width(360);
        view.composer().combined_btn.popup();
        let narrow_esc_search = view
            .composer()
            .combined_search_entry()
            .expect("view combined search");
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            view.composer().combined_popover().is_visible()
                && widget_has_focus_within(narrow_esc_search.upcast_ref())
        });
        assert!(view.has_visible_popover());
        assert_eq!(
            view.handle_escape_key(gdk::Key::Escape, gdk::ModifierType::empty()),
            glib::Propagation::Proceed
        );
        assert_eq!(view.cancel_count(), 0);
        narrow_esc_search.emit_by_name::<()>("stop-search", &[]);
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert!(!view.composer().combined_popover().is_visible());
        assert!(!view.has_visible_popover());
        assert_eq!(view.cancel_count(), 0);

        view.teardown();
        app_win.close();
        pump_gtk_for(std::time::Duration::from_millis(50));
    });
}

#[test]
fn launch_env_ignores_blank_expands_tilde_rejects_dir_and_resolves_skills_fallback() {
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let home = root.join("home");
    let cwd = root.join("repo/nested/sub");
    let repo_skills = root.join("repo/workflow/skills");
    let install_bin = root.join("install/bin");
    let install_skills = root.join("install/share/anulus/skills");
    let xdg_data_root = root.join("xdg-data");
    let xdg_data_skills = xdg_data_root.join("anulus/skills");
    let xdg_cfg_root = root.join("xdg-config");
    let xdg_cfg_skills = xdg_cfg_root.join("anulus/skills");
    let home_cfg_skills = home.join(".config/anulus/skills");
    let dir_bin = root.join("path-dir-clash");
    let real_bin = root.join("path-real-bin");

    for path in [
        &home,
        &cwd,
        &repo_skills,
        &install_bin,
        &dir_bin.join("anulus"),
        &real_bin,
    ] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::set_permissions(
        dir_bin.join("anulus"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let real_cli = real_bin.join("anulus");
    std::fs::write(&real_cli, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&real_cli, std::fs::Permissions::from_mode(0o755)).unwrap();

    let tilde_cli = home.join("bin/anulus-custom");
    std::fs::create_dir_all(tilde_cli.parent().unwrap()).unwrap();
    std::fs::write(&tilde_cli, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&tilde_cli, std::fs::Permissions::from_mode(0o755)).unwrap();

    let current_exe = install_bin.join("anulus-gtk");
    std::fs::write(&current_exe, b"").unwrap();

    let base_env =
        |cli: Option<&str>, skills: Option<&str>, data: Option<&str>| worker::LaunchEnv {
            home: home.clone(),
            cwd: cwd.clone(),
            current_exe: current_exe.clone(),
            anulus_cli: cli.map(OsString::from),
            anulus_skills: skills.map(OsString::from),
            anulus_data_dir: data.map(OsString::from),
            xdg_data_home: Some(root.join("xdg-data-home").into_os_string()),
            xdg_data_dirs: Some(xdg_data_root.clone().into_os_string()),
            xdg_config_home: Some(xdg_cfg_root.clone().into_os_string()),
            path: Some(std::env::join_paths([&dir_bin, &real_bin]).unwrap()),
            isolated_test: false,
        };

    // 1. Whitespace-only env vars are ignored, directory named `anulus/` in PATH is rejected,
    //    and real executable later in PATH is selected.
    let blank_env = base_env(Some("   \t\n "), Some("   "), Some("  "));
    assert_eq!(worker::resolve_cli_path(&blank_env).unwrap(), real_cli);
    assert_eq!(
        worker::resolve_skills_path(&blank_env).unwrap(),
        repo_skills
    );
    assert_eq!(
        worker::resolve_data_dir(&blank_env, false).unwrap(),
        Some(root.join("xdg-data-home/anulus"))
    );

    // 2. Explicit ANULUS_CLI pointing to a directory is rejected.
    let dir_cli_env = base_env(Some(dir_bin.join("anulus").to_str().unwrap()), None, None);
    assert!(worker::resolve_cli_path(&dir_cli_env).is_err());

    // 3. Tilde expansion & relative path absolutization.
    let tilde_env = base_env(
        Some("~/bin/anulus-custom"),
        Some("~/my-skills"),
        Some("~/data"),
    );
    assert_eq!(worker::resolve_cli_path(&tilde_env).unwrap(), tilde_cli);
    assert_eq!(
        worker::resolve_skills_path(&tilde_env).unwrap(),
        home.join("my-skills")
    );
    assert_eq!(
        worker::resolve_data_dir(&tilde_env, false).unwrap(),
        Some(home.join("data"))
    );

    // 4. Unset ANULUS_SKILLS fallback order:
    //    (a) source ancestor `workflow/skills` when no installed/XDG dirs exist (verified above).
    //    (b) default `~/.config/anulus/skills` when XDG_CONFIG_HOME is unset.
    std::fs::create_dir_all(&home_cfg_skills).unwrap();
    let mut default_cfg_env = base_env(None, None, None);
    default_cfg_env.xdg_config_home = None;
    assert_eq!(
        worker::resolve_skills_path(&default_cfg_env).unwrap(),
        home_cfg_skills
    );

    //    (c) explicit `XDG_CONFIG_HOME/anulus/skills` wins over source tree.
    std::fs::create_dir_all(&xdg_cfg_skills).unwrap();
    let env_cfg = base_env(None, None, None);
    assert_eq!(
        worker::resolve_skills_path(&env_cfg).unwrap(),
        xdg_cfg_skills
    );

    //    (d) `XDG_DATA_DIRS` `anulus/skills` wins over `XDG_CONFIG_HOME`.
    std::fs::create_dir_all(&xdg_data_skills).unwrap();
    let env_xdg = base_env(None, None, None);
    assert_eq!(
        worker::resolve_skills_path(&env_xdg).unwrap(),
        xdg_data_skills
    );

    //    (e) `<exe_dir>/../share/anulus/skills` wins over `XDG_DATA_DIRS`, `XDG_CONFIG_HOME`, and source tree.
    std::fs::create_dir_all(&install_skills).unwrap();
    let env_install = base_env(None, None, None);
    assert_eq!(
        worker::resolve_skills_path(&env_install).unwrap(),
        install_skills
    );
}

#[test]
fn diagram_draw_rounded_rect_and_scene_geometry_guard_degenerate_inputs() {
    use anulus_diagram::{Color, EdgeLine, Marker, Metrics, Point, Primitive, Rect, Scene, Shape};

    let surface = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 64, 64).unwrap();
    let cr = gtk4::cairo::Context::new(&surface).unwrap();

    for (x, y, w, h, r) in [
        (0.0, 0.0, -10.0, 20.0, 4.0),
        (0.0, 0.0, 20.0, 0.0, 4.0),
        (0.0, 0.0, 20.0, -5.0, 4.0),
        (0.0, 0.0, f64::NAN, 20.0, 4.0),
        (0.0, 0.0, 20.0, f64::INFINITY, 4.0),
        (f64::NEG_INFINITY, 0.0, 10.0, 10.0, 2.0),
        (0.0, f64::NAN, 10.0, 10.0, 2.0),
        (0.0, 0.0, 10.0, 10.0, f64::NAN),
        (0.0, 0.0, 10.0, 10.0, f64::INFINITY),
        (0.0, 0.0, 10.0, 10.0, -5.0),
        (4.0, 4.0, 20.0, 12.0, 999.0),
    ] {
        markdown::diagram::draw_rounded_rect(&cr, x, y, w, h, r);
        cr.new_path();
    }

    let ok_color = Color {
        r: 0.2,
        g: 0.4,
        b: 0.6,
        a: 1.0,
    };
    let nan_color = Color {
        r: f64::NAN,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };
    let scene = Scene {
        width: f64::NAN,
        height: -10.0,
        primitives: vec![
            Primitive::RoundedRect {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: -10.0,
                    height: 12.0,
                },
                radius: 4.0,
                color: ok_color,
            },
            Primitive::Line {
                from: Point {
                    x: f64::NAN,
                    y: 1.0,
                },
                to: Point { x: 10.0, y: 10.0 },
                width: 1.0,
                color: ok_color,
            },
            Primitive::GraphShape {
                rect: Rect {
                    x: 1.0,
                    y: 1.0,
                    width: -8.0,
                    height: 0.0,
                },
                shape: Shape::Rounded,
                outline: Vec::new(),
                details: vec![vec![
                    Point { x: 0.0, y: 0.0 },
                    Point {
                        x: f64::INFINITY,
                        y: 1.0,
                    },
                ]],
                fill: ok_color,
                stroke: ok_color,
                stroke_width: 1.5,
            },
            Primitive::GraphShape {
                rect: Rect {
                    x: 1.0,
                    y: 1.0,
                    width: 10.0,
                    height: 10.0,
                },
                shape: Shape::Stadium,
                outline: Vec::new(),
                details: Vec::new(),
                fill: nan_color,
                stroke: ok_color,
                stroke_width: f64::NAN,
            },
            Primitive::LabelBackground {
                edge_id: 1,
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: f64::INFINITY,
                    height: 10.0,
                },
                color: ok_color,
            },
            Primitive::GraphPath {
                edge_id: 2,
                corner_radius: f64::NAN,
                points: vec![
                    Point { x: 0.0, y: 0.0 },
                    Point {
                        x: f64::NAN,
                        y: 5.0,
                    },
                    Point { x: 10.0, y: 10.0 },
                ],
                source_range: 0..1,
                label_range: None,
                line: EdgeLine::Solid,
                start: Marker::Circle,
                end: Marker::Arrow,
                color: ok_color,
                width: 1.5,
            },
        ],
        hit_regions: Vec::new(),
        metrics: Metrics {
            columns: 1,
            diagram_height: 0.0,
            min_font_px: 12.0,
            horizontal_overflow: false,
            node_overlaps: 0,
            fonts: Vec::new(),
            layout_ms: 0.0,
            root_hue: None,
            branch_hues: Vec::new(),
            diagram_kind: "quadrantChart".into(),
        },
    };
    let bad_hl = markdown::diagram::DiagramHighlight {
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: -4.0,
            height: f64::NAN,
        },
        fill: ok_color,
        border: ok_color,
        border_width: f64::NAN,
    };
    markdown::diagram::draw_scene_geometry(&cr, &scene, Some(&bad_hl));
}

#[test]
fn markdown_anchor_stripping_preserves_line_numbers_and_percent_encoded_hashes() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();

    assert_eq!(
        markdown::resolve_link_target("guide.md#intro", Some(base)),
        Some(markdown::LinkTarget::LocalPath {
            path: base.join("guide.md"),
            line: None,
            col: None,
        })
    );
    assert_eq!(
        markdown::resolve_link_target("guide.md#L12", Some(base)),
        Some(markdown::LinkTarget::LocalPath {
            path: base.join("guide.md"),
            line: Some(12),
            col: None,
        })
    );
    assert_eq!(
        markdown::resolve_link_target("guide.md#l2", Some(base)),
        Some(markdown::LinkTarget::LocalPath {
            path: base.join("guide.md"),
            line: None,
            col: None,
        })
    );
    assert_eq!(
        markdown::resolve_link_target("file:///tmp/notes%231.md#intro", Some(base)),
        Some(markdown::LinkTarget::LocalPath {
            path: std::path::PathBuf::from("/tmp/notes#1.md"),
            line: None,
            col: None,
        })
    );
    assert_eq!(
        markdown::resolve_link_target("file:///tmp/notes%231.md#L7", Some(base)),
        Some(markdown::LinkTarget::LocalPath {
            path: std::path::PathBuf::from("/tmp/notes#1.md"),
            line: Some(7),
            col: None,
        })
    );
    assert_eq!(
        markdown::resolve_link_target("notes%231.md#intro", Some(base)),
        Some(markdown::LinkTarget::LocalPath {
            path: base.join("notes#1.md"),
            line: None,
            col: None,
        })
    );
    assert!(markdown::resolve_link_target("#intro", Some(base)).is_none());
    assert!(markdown::resolve_link_target("file://remote/guide.md", Some(base)).is_none());
}

#[test]
fn chat_error_classification_covers_size_queue_guardrails_missing_engine_and_network() {
    use crate::chat::errors::{localize_host_error, localize_runtime_error};
    use crate::i18n::{Key, text};
    use anulus_core::agent::{ErrorCode, RuntimeError};

    // >128 KiB vs queue full vs empty input.
    let too_long = localize_host_error("invalid protocol input: message exceeds 128 KiB limit");
    assert_eq!(too_long.message, text(Key::ChatErrMessageTooLong));
    assert!(!too_long.retryable);

    let queue_full = localize_host_error("cannot enqueue turn: full inbox");
    assert_eq!(queue_full.message, text(Key::ChatErrQueueFull));
    assert!(!queue_full.retryable);

    let empty_input = localize_host_error("invalid protocol input: empty message");
    assert_eq!(empty_input.message, text(Key::ChatErrInvalidInput));
    assert!(!empty_input.retryable);

    // All 9 guardrail codes in both JSON (`ERR_*`) and GuardrailError Debug (`Err*`) formats.
    for (err_code, debug_code, expected_key) in [
        (
            "ERR_WORKSPACE_LOCKED",
            "ErrWorkspaceLocked: busy",
            Key::ChatErrWorkspaceLocked,
        ),
        (
            "ERR_DIRTY_WORKTREE",
            "ErrDirtyWorktree: dirty",
            Key::ChatErrDirtyWorktree,
        ),
        (
            "ERR_ROLE_FORBIDDEN",
            "ErrRoleForbidden: denied",
            Key::ChatErrRoleForbidden,
        ),
        (
            "ERR_HUMAN_GATE_REQUIRED",
            "ErrHumanGateRequired: pending",
            Key::ChatErrHumanGateRequired,
        ),
        (
            "ERR_UNAUTHORIZED",
            "ErrUnauthorized: expired",
            Key::ChatErrUnauthorized,
        ),
        (
            "ERR_RETRY_LIMIT",
            "ErrRetryLimit: exhausted",
            Key::ChatErrRetryLimit,
        ),
        (
            "ERR_CYCLE_DETECTED",
            "ErrCycleDetected: loop",
            Key::ChatErrCycleDetected,
        ),
        (
            "ERR_MAX_DEPTH",
            "ErrMaxDepth: depth exceeded",
            Key::ChatErrMaxDepth,
        ),
        (
            "ERR_BRIEF_VERSION_CONFLICT",
            "ErrBriefVersionConflict: duplicate",
            Key::ChatErrBriefVersionConflict,
        ),
    ] {
        for raw in [err_code, debug_code] {
            let localized = localize_host_error(raw);
            assert_eq!(localized.message, text(expected_key), "for raw={raw}");
            assert!(
                !localized.retryable,
                "guardrail {raw} must be non-retryable"
            );
        }
    }

    // Missing / deleted engine.
    for raw in [
        "engine 'old-codex' is not configured",
        "engine is no longer configured",
        "unknown engine: vanished",
    ] {
        let localized = localize_host_error(raw);
        assert_eq!(
            localized.message,
            text(Key::ChatHistoryResumeMissingEngineError),
            "for raw={raw}"
        );
        assert!(!localized.retryable);
    }

    // Network errors (host & runtime).
    let host_net = localize_host_error("codex_network: connection reset by peer");
    assert_eq!(host_net.message, text(Key::ChatErrNetwork));
    assert!(host_net.retryable);

    let rt_net = localize_runtime_error(&RuntimeError {
        code: ErrorCode::TransportClosed,
        stage: "codex_network",
        protocol_code: None,
        detail: Some("proxy http://user:secretpass@proxy.example:8080 failed".into()),
    });
    assert_eq!(rt_net.message, text(Key::ChatErrNetwork));
    assert!(rt_net.retryable);
    assert!(!rt_net.technical_detail.contains("secretpass"));
}

#[test]
fn redaction_covers_overview_stats_exports_errors_and_settings_hot_reload() {
    use anulus_core::{
        AccessMode, EventKind, HostOverview, ProtocolKind, ProtocolSessionOverview, QueuedUserTurn,
        Role, SessionOverview, StatsReport, TaskOverview,
        agent::{ModelOption, PermissionMode, SessionControls, SessionState, ThoughtLevelOption},
        config::Config,
        guardrails::BriefVersion,
        ledger::{DerivedTaskState, ReasonCode, TaskStatus, Timestamp},
        orchestrator::{HostOptions, UndeliveredReceipt},
        stats::{AttributedQuality, FamilyStats, GroupStats, Metrics, ModelStats, Run},
    };
    use std::collections::BTreeMap;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let home = root.join("home");
    let ws = root.join("ws");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let secret_v1 = "sk-anl-lnx-secret-v1-9988776655";
    let secret_v2 = "sk-anl-lnx-secret-v2-1122334455";
    let proxy_pass = "proxyPassSecret77";
    let proxy_url = format!("http://alice:{proxy_pass}@proxy.example.test:8080");

    let config_path = root.join("config.toml");
    std::fs::write(
        &config_path,
        format!(
            r#"
[level1]
id = "daily"
path = "ws"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[engines.primary.protocol_env]
OPENAI_API_KEY = "{secret_v1}"

[profiles]
general = [{{ engine = "primary" }}]

[proxy]
strict_direct = true
default_profile = "corp"

[proxy.profiles.corp.env]
HTTPS_PROXY = "{proxy_url}"
"#
        ),
    )
    .unwrap();

    let cfg = Config::load(&config_path, &home).unwrap();
    let options = HostOptions::new(
        "test-host",
        std::path::PathBuf::from("/bin/true"),
        root.to_path_buf(),
    )
    .with_data_dir(data_dir);
    let host = std::sync::Arc::new(anulus_core::AnulusHost::new(cfg, options).unwrap());
    let backend = worker::Backend::with_host(Some(host.clone()), config_path.clone());

    let leak_payload = format!("token={secret_v1} via {proxy_url}");
    let filter = host.runtime_output_filter();

    // 1. Overview scrubbing across every UI-facing field.
    let mut overview = HostOverview {
        workspaces: Vec::new(),
        tasks: vec![TaskOverview {
            workspace: "daily".into(),
            task_id: "T-1".into(),
            title: format!("Task {leak_payload}"),
            derived: DerivedTaskState {
                status: TaskStatus::Pending,
                awaiting_approval: false,
                current_brief_version: None,
                next_brief_version: None,
                pending_verify_version: None,
            },
            project: Some(format!("proj-{secret_v1}")),
            plan_path: Some(format!("plan-{proxy_url}.yaml")),
            plan_line: Some(1),
        }],
        sessions: vec![SessionOverview {
            session_id: "sess-1".into(),
            label: Some(format!("lbl-{leak_payload}")),
            title: Some(format!("title-{leak_payload}")),
            brief_version: Some("v1".into()),
            role: Role::L1,
            workspace: "daily".into(),
            cwd: ws.clone(),
            engine: "primary".into(),
            model: Some(format!("model-{secret_v1}")),
            requested_model: Some(format!("req-{proxy_url}")),
            job_id: None,
            task_id: None,
            governance_workspace: None,
            parent_session_id: None,
            parent_job_id: None,
            handoff_origin: None,
            batch_id: None,
            waiting_reply: false,
            protocol: ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state: SessionState::Ready,
                pending_approvals: Vec::new(),
                pending_inbox_count: 0,
                queued_user_turns: vec![QueuedUserTurn {
                    id: 1,
                    text: format!("queued {leak_payload}"),
                }],
                permission_mode: PermissionMode::Interactive,
                access_mode: AccessMode::Write,
                permission_locked: false,
                can_switch_permission_live: true,
                controls: SessionControls {
                    models: vec![ModelOption {
                        id: "m1".into(),
                        name: format!("Model {secret_v1}"),
                        description: Some(format!("Desc {proxy_url}")),
                        thought_levels: vec![ThoughtLevelOption {
                            id: "high".into(),
                            name: format!("High {secret_v1}"),
                            description: Some(format!("Thought {proxy_url}")),
                        }],
                        default_thought_level_id: Some("high".into()),
                    }],
                    current_model_id: Some("m1".into()),
                    thought_levels: vec![ThoughtLevelOption {
                        id: "high".into(),
                        name: format!("High {secret_v1}"),
                        description: Some(format!("Thought {proxy_url}")),
                    }],
                    current_thought_level_id: Some("high".into()),
                    model_config_id: None,
                    thought_level_config_id: None,
                },
                active_turn: None,
                capabilities: None,
                engine_session_id: Some(format!("ext-{secret_v1}")),
                exit: None,
            },
        }],
        pending_dispatches: Vec::new(),
        batches: Vec::new(),
        locks: Vec::new(),
        undelivered_receipts: vec![UndeliveredReceipt {
            receipt_id: format!("rcpt-{secret_v1}"),
            workspace: "daily".into(),
            caller_session_id: "sess-1".into(),
            job_id: "job-1".into(),
            batch_id: None,
            role: Role::L3,
            task_id: "T-1".into(),
            brief_version: Some(BriefVersion::FIRST),
            status: "delivered".into(),
            reason_code: ReasonCode::Ok,
            engine: "primary".into(),
            model: Some(format!("m-{secret_v1}")),
            report_path: Some(std::path::PathBuf::from(format!("/tmp/{secret_v1}.md"))),
            artifact_version: Some(format!("art-{secret_v1}")),
            execution_cwd: std::path::PathBuf::from(format!("/tmp/cwd-{secret_v1}")),
            summary: format!("summary {leak_payload}"),
            envelope: format!("envelope {leak_payload}"),
            created_at: Timestamp::parse_from_rfc3339("2026-12-20T00:00:00Z").unwrap(),
        }],
        diagnostics: BTreeMap::from([(format!("diag-{secret_v1}"), format!("err {leak_payload}"))]),
    };
    worker::scrub_overview(&mut overview, &filter);
    let overview_dump = format!("{overview:?}");
    assert!(!overview_dump.contains(secret_v1));
    assert!(!overview_dump.contains(proxy_pass));

    // 2. StatsReport & JSON/CSV/Markdown exports scrubbing.
    let report = StatsReport {
        overall: Metrics::default(),
        by_model_family: vec![FamilyStats {
            name: format!("fam-{secret_v1}"),
            metrics: Metrics::default(),
            models: vec![ModelStats {
                name: Some(format!("mod-{proxy_url}")),
                is_trial: false,
                metrics: Metrics::default(),
            }],
        }],
        by_model: vec![ModelStats {
            name: Some(format!("mod-{secret_v1}")),
            is_trial: false,
            metrics: Metrics::default(),
        }],
        by_engine: vec![GroupStats {
            name: Some(format!("eng-{secret_v1}")),
            metrics: Metrics::default(),
        }],
        by_profile: vec![GroupStats {
            name: Some(format!("prof-{proxy_url}")),
            metrics: Metrics::default(),
        }],
        by_workspace: vec![GroupStats {
            name: Some(format!("ws-{secret_v1}")),
            metrics: Metrics::default(),
        }],
        runs: vec![Run {
            workspace: format!("ws-{secret_v1}"),
            host: format!("host-{secret_v1}"),
            task_id: format!("T-{secret_v1}"),
            job_id: Some(format!("J-{secret_v1}")),
            brief_version: Some(BriefVersion::FIRST),
            event_id: format!("E-{secret_v1}"),
            ts: Timestamp::parse_from_rfc3339("2026-12-20T00:00:00Z").unwrap(),
            latest_event: EventKind::Delivered,
            role: anulus_core::Role::L3,
            engine: Some(format!("eng-{secret_v1}")),
            model: Some(format!("m-{secret_v1}")),
            model_family: Some(format!("fam-{secret_v1}")),
            profile: Some(format!("p-{secret_v1}")),
            duration_sec: Some(3),
            reason_code: Some(ReasonCode::Ok),
            usage: None,
            summary: Some(format!("run {leak_payload}")),
        }],
        l3_attributed_quality: vec![AttributedQuality {
            model_family: format!("fam-{secret_v1}"),
            model: Some(format!("m-{proxy_url}")),
            verify_passed: 1,
            verify_rework: 0,
            tech_bug: 0,
            rework_rate: 0.0,
            tech_bug_rework_rate: 0.0,
        }],
    };
    let (json_out, csv_out, md_out) = views::test_export_stats(&backend, report).unwrap();
    for (label, text_out) in [("json", json_out), ("csv", csv_out), ("markdown", md_out)] {
        assert!(!text_out.contains(secret_v1), "{label} leaked secret_v1");
        assert!(!text_out.contains(proxy_pass), "{label} leaked proxy_pass");
    }

    // 3. Error / alert / settings validation error scrubbing (including newly submitted secrets).
    let err_out = backend.error(format!("failed with {leak_payload} Bearer tok_xyz123"));
    assert!(!err_out.contains(secret_v1));
    assert!(!err_out.contains(proxy_pass));
    assert!(!err_out.contains("tok_xyz123"));

    let mut seq = 10u64;
    let ws_draft =
        settings::model::WorkspacesDraft::from_config(&host.configured_workspaces(), &mut seq);
    let mut invalid_draft = crate::settings::model::EngineDraft::from_existing(
        1,
        "primary".into(),
        host.configured_engines()["primary"].clone(),
    );
    invalid_draft.env_add_text = format!("API_KEY={secret_v2}\nBAD_LINE_NO_EQUALS_{secret_v2}");
    let invalid_profiles = settings::model::RouteProfileDraft::from_profiles(
        &host.configured_profiles(),
        &host.configured_profile_descriptions(),
        std::slice::from_ref(&invalid_draft),
        &mut seq,
    );
    let invalid_sub = crate::settings::model::SettingsSubmission {
        confirm: true,
        skip_auto_verify: false,
        direct: true,
        proxy: String::new(),
        external: String::new(),
        workspaces: ws_draft.clone(),
        drafts: vec![invalid_draft],
        profiles: invalid_profiles,
        expected_fingerprint: None,
    };
    let save_err = settings::save_settings_submission(&backend, invalid_sub)
        .err()
        .unwrap();
    assert!(
        !save_err.detail.contains(secret_v2),
        "validation error leaked newly submitted secret: {}",
        save_err.detail
    );

    // 4. Hot settings reload updates RuntimeOutputFilter immediately for newly added secrets.
    let mut updated_draft = crate::settings::model::EngineDraft::from_existing(
        1,
        "primary".into(),
        host.configured_engines()["primary"].clone(),
    );
    updated_draft.env_add_text = format!("OPENAI_API_KEY={secret_v2}");
    let valid_profiles = settings::model::RouteProfileDraft::from_profiles(
        &host.configured_profiles(),
        &host.configured_profile_descriptions(),
        std::slice::from_ref(&updated_draft),
        &mut seq,
    );
    let valid_sub = crate::settings::model::SettingsSubmission {
        confirm: true,
        skip_auto_verify: false,
        direct: true,
        proxy: format!("[profiles.corp.env]\nHTTPS_PROXY = \"{proxy_url}\"\n"),
        external: String::new(),
        workspaces: ws_draft,
        drafts: vec![updated_draft],
        profiles: valid_profiles,
        expected_fingerprint: None,
    };
    settings::save_settings_submission(&backend, valid_sub).unwrap();
    let after_hot_reload = backend.redact_text(format!("leaked {secret_v2} and {proxy_url}"));
    assert!(!after_hot_reload.contains(secret_v2));
    assert!(!after_hot_reload.contains(proxy_pass));
}

#[test]
fn xvfb_diagram_wikilink_click_and_collapse_node_behavior() {
    run_on_test_gtk(|| {
        let dir = tempfile::tempdir().unwrap();
        let arch_path = dir.path().join("architecture.md");
        let design_path = dir.path().join("design.md");
        std::fs::write(&arch_path, "# Architecture\n").unwrap();
        std::fs::write(&design_path, "# Design\n\n## Section Two\n").unwrap();

        let engine = markdown::shared_diagram_engine();
        let opened = Rc::new(RefCell::new(
            Vec::<(std::path::PathBuf, Option<usize>)>::new(),
        ));
        let callbacks = markdown::MarkdownCallbacks {
            on_open_path: Some(Rc::new({
                let opened = opened.clone();
                move |path, line, _col| opened.borrow_mut().push((path, line))
            })),
            on_open_uri: None,
        };

        // 1. Non-tree flowchart with [[wikilink]] nodes: hover sets OpenLink tooltip & click dispatches on_open_path.
        let flow_md = "```mermaid\nflowchart TB\n  A[\"[[architecture]]\"] --> B[\"[[design#Section Two|Design Spec]]\"]\n  B --> A\n```\n";
        let prepared = markdown::prepare_markdown(
            flow_md,
            false,
            markdown::RenderOptions {
                style: markdown::RenderStyle::Document,
                dark: false,
                content_width: 600.0,
                base_dir: Some(dir.path().to_path_buf()),
            },
            engine.as_ref(),
        );
        let surface = markdown::mount_prepared(prepared, engine.clone(), callbacks.clone());
        let card = &surface.diagrams()[0];
        assert!(!card.is_fallback());
        let hits = card.canvas().hit_regions();
        let arch_hit = hits
            .iter()
            .find(|hit| hit.link_target.as_deref() == Some("architecture"))
            .expect("architecture wikilink hit region");
        let design_hit = hits
            .iter()
            .find(|hit| hit.link_target.as_deref() == Some("design"))
            .expect("design wikilink hit region");
        assert_eq!(design_hit.link_heading.as_deref(), Some("Section Two"));

        let arch_cx = arch_hit.rect.x + arch_hit.rect.width / 2.0;
        let arch_cy = arch_hit.rect.y + arch_hit.rect.height / 2.0;
        card.test_hover_at(arch_cx, arch_cy);
        assert_eq!(
            card.canvas().tooltip_text().as_deref(),
            Some(i18n::text(i18n::Key::DiagramOpenLinkTooltip))
        );
        card.test_click_at(arch_cx, arch_cy);

        let design_cx = design_hit.rect.x + design_hit.rect.width / 2.0;
        let design_cy = design_hit.rect.y + design_hit.rect.height / 2.0;
        card.test_click_at(design_cx, design_cy);

        assert_eq!(
            opened.borrow().as_slice(),
            &[(arch_path, None), (design_path, None)]
        );

        // 2. Mindmap with collapsible branch: can_collapse still collapses instead of opening a link.
        opened.borrow_mut().clear();
        let mindmap_md =
            "```mermaid\nmindmap\n  root((Root))\n    Branch\n      LeafOne\n      LeafTwo\n```\n";
        let prepared_tree = markdown::prepare_markdown(
            mindmap_md,
            false,
            markdown::RenderOptions {
                style: markdown::RenderStyle::Document,
                dark: false,
                content_width: 600.0,
                base_dir: Some(dir.path().to_path_buf()),
            },
            engine.as_ref(),
        );
        let tree_surface = markdown::mount_prepared(prepared_tree, engine, callbacks);
        let tree_card = &tree_surface.diagrams()[0];
        assert!(!tree_card.is_fallback());
        let collapsible = tree_card
            .canvas()
            .hit_regions()
            .into_iter()
            .find(|hit| hit.can_collapse)
            .expect("collapsible mindmap branch");
        let cx = collapsible.rect.x + collapsible.rect.width / 2.0;
        let cy = collapsible.rect.y + collapsible.rect.height / 2.0;
        tree_card.test_hover_at(cx, cy);
        assert_eq!(
            tree_card.canvas().tooltip_text().as_deref(),
            Some(i18n::text(i18n::Key::DiagramCollapseTooltip))
        );
        tree_card.test_click_at(cx, cy);
        assert!(tree_card.test_is_collapsed(&collapsible.node_id));
        assert!(opened.borrow().is_empty());
        pump_gtk_for(std::time::Duration::from_millis(60));
    });
}

#[test]
fn xvfb_history_popover_dismiss_reentrancy_and_unrelated_refresh_retention() {
    use anulus_core::{
        AccessMode, HistorySessionStatus, ProtocolKind, ProtocolSessionOverview, Role,
        SessionHistoryEntry, SessionOverview,
        agent::{PermissionMode, SessionControls, SessionState},
    };
    use std::cell::Cell;

    run_on_test_gtk(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::create_dir_all(root.join("ws1")).unwrap();
        std::fs::create_dir_all(root.join("ws2")).unwrap();
        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "ws1"

[[level2]]
id = "studio"
path = "ws2"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestHistory")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path,
                home: root.join("home"),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });

        let mut buttons = Vec::new();
        collect_buttons_in_widget(window.tree.upcast_ref(), &mut buttons);
        let history_buttons: Vec<gtk4::Button> = buttons
            .into_iter()
            .filter(|btn| btn.tooltip_text().as_deref() == Some(i18n::text(i18n::Key::HistoryBtn)))
            .collect();
        assert!(
            history_buttons.len() >= 2,
            "expected history buttons for both workspaces, got {}",
            history_buttons.len()
        );

        let sample_entry = SessionHistoryEntry {
            format: 1,
            session_id: "hist-1".into(),
            workspace: "daily".into(),
            role: Role::L1,
            engine: "primary".into(),
            adapter: ProtocolKind::Acp,
            external_session_id: Some("ext-1".into()),
            label: Some("历史会话".into()),
            title: "复盘记录".into(),
            model: None,
            created_at_ms: 1_700_000_000_000,
            updated_at_ms: 1_700_000_001_000,
            status: HistorySessionStatus::Exited,
            has_transcript: false,
        };

        // 1. Open history popover on workspace "daily".
        window.test_show_history_popover(&history_buttons[0], "daily", vec![sample_entry.clone()]);
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert!(window.test_has_history_popover());

        // 2. Unrelated overview refresh in workspace "studio" must NOT dismiss the active popover.
        let mut updated = window.test_overview().unwrap();
        updated.sessions.push(SessionOverview {
            session_id: "studio-sess-1".into(),
            label: Some("其他工作区会话".into()),
            title: None,
            brief_version: None,
            role: Role::L2Interactive,
            workspace: "studio".into(),
            cwd: root.join("ws2"),
            engine: "primary".into(),
            model: None,
            requested_model: None,
            job_id: None,
            task_id: None,
            governance_workspace: None,
            parent_session_id: None,
            parent_job_id: None,
            handoff_origin: None,
            batch_id: None,
            waiting_reply: false,
            protocol: ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state: SessionState::Ready,
                pending_approvals: Vec::new(),
                pending_inbox_count: 0,
                queued_user_turns: Vec::new(),
                permission_mode: PermissionMode::Interactive,
                access_mode: AccessMode::Write,
                permission_locked: false,
                can_switch_permission_live: true,
                controls: SessionControls::default(),
                active_turn: None,
                capabilities: None,
                engine_session_id: None,
                exit: None,
            },
        });
        window.test_render_overview(updated);
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert!(
            window.test_has_history_popover(),
            "unrelated refresh must keep active history popover open"
        );
        assert!(
            window.test_deferred_tree_render(),
            "tree rerender should be deferred while popover is open"
        );

        // 3. Direct dismiss_history_popover (B-01 reentrancy path): zero panic, flushes deferred tree render.
        window.dismiss_history_popover();
        assert!(!window.test_has_history_popover());
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !window.test_deferred_tree_render()
        });

        // 4. Switch between workspace popovers then dismiss again: zero panic.
        let mut second_buttons = Vec::new();
        collect_buttons_in_widget(window.tree.upcast_ref(), &mut second_buttons);
        let second_history: Vec<gtk4::Button> = second_buttons
            .into_iter()
            .filter(|btn| btn.tooltip_text().as_deref() == Some(i18n::text(i18n::Key::HistoryBtn)))
            .collect();
        window.test_show_history_popover(&second_history[0], "daily", vec![sample_entry.clone()]);
        pump_gtk_for(std::time::Duration::from_millis(20));
        window.test_show_history_popover(&second_history[1], "studio", vec![sample_entry]);
        pump_gtk_for(std::time::Duration::from_millis(20));
        assert!(window.test_has_history_popover());
        window.dismiss_history_popover();
        assert!(!window.test_has_history_popover());

        let cleared = Rc::new(Cell::new(false));
        window.worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn xvfb_worker_fifo_order_refresh_coalescing_and_ready_clears_exited() {
    use anulus_core::{
        HostSessionEvent,
        agent::{
            Adapter, AgentEvent, Capabilities, EngineSessionId, ExitOutcome, ModelProvenance,
            SessionIdentity, SessionState,
        },
    };
    use std::cell::Cell;
    use std::sync::{Arc, Condvar, Mutex};

    run_on_test_gtk(|| {
        // 1. Worker::call strict FIFO callback ordering.
        let worker = worker::Worker::new();
        let order = Rc::new(RefCell::new(Vec::<usize>::new()));
        for idx in 1..=5 {
            let delay_ms = match idx {
                1 => 40,
                2 => 20,
                _ => 0,
            };
            let order_cb = order.clone();
            worker.call(
                move |_| {
                    if delay_ms > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                    }
                    idx
                },
                move |value| order_cb.borrow_mut().push(value),
            );
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            order.borrow().len() == 5
        });
        assert_eq!(order.borrow().as_slice(), &[1, 2, 3, 4, 5]);

        // 2. Window::refresh() coalesces calls arriving while `refreshing == true`.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::create_dir_all(root.join("ws")).unwrap();
        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "ws"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestRefresh")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path,
                home: root.join("home"),
                color: libadwaita::ColorScheme::Default,
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some() && !window.test_is_refreshing()
        });

        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_worker = gate.clone();
        let entered_worker = entered.clone();
        window.worker.post(move |_| {
            {
                let mut e = entered_worker.0.lock().unwrap();
                *e = true;
                entered_worker.1.notify_all();
            }
            let mut open = gate_worker.0.lock().unwrap();
            while !*open {
                open = gate_worker.1.wait(open).unwrap();
            }
        });
        {
            let mut e = entered.0.lock().unwrap();
            while !*e {
                e = entered.1.wait(e).unwrap();
            }
        }

        // First refresh queues behind the blocked worker job (`refreshing == true`).
        window.test_trigger_refresh();
        assert!(window.test_is_refreshing());
        assert!(!window.test_refresh_pending());
        // Second refresh while in-flight must set `refresh_pending == true`.
        window.test_trigger_refresh();
        assert!(window.test_refresh_pending());

        // Write a plan task before releasing the gate so the follow-up refresh observes it.
        std::fs::write(
            root.join("ws/plan.yaml"),
            "version: 1\ntasks:\n  - id: T-COAL\n    title: Coalesced Task\n",
        )
        .unwrap();
        {
            let mut open = gate.0.lock().unwrap();
            *open = true;
            gate.1.notify_all();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !window.test_is_refreshing()
                && !window.test_refresh_pending()
                && window
                    .test_overview()
                    .is_some_and(|ov| ov.tasks.iter().any(|task| task.task_id == "T-COAL"))
        });

        let cleared = Rc::new(Cell::new(false));
        window.worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(30));

        // 3. AgentEvent::Ready clears stale exited / abnormal_exit and re-enables composer.
        let view = chat::ChatSessionView::new(
            &worker,
            "sess-ready-recover".into(),
            root.join("ws"),
            root.join("ws"),
            chat::ChatSessionCallbacks::noop(),
        );
        view.apply_event(HostSessionEvent::Agent(AgentEvent::Exited(ExitOutcome {
            code: Some(1),
            signal: None,
            group_reaped: true,
            requested: false,
        })));
        assert!(view.test_is_exited());
        assert!(view.exited_bar_visible());
        assert!(!view.composer().input_view.is_sensitive());

        view.apply_event(HostSessionEvent::Agent(AgentEvent::Ready {
            identity: SessionIdentity {
                adapter: Adapter::Acp,
                engine_session_id: EngineSessionId("ext-ready".into()),
                model: ModelProvenance::default(),
            },
            capabilities: Capabilities::default(),
        }));
        assert!(!view.test_is_exited());
        assert_eq!(view.test_session_state(), SessionState::Ready);
        assert!(!view.exited_bar_visible());
        assert!(view.composer().input_view.is_sensitive());
        view.teardown();
    });
}

#[test]
fn xvfb_close_request_protects_dirty_editor_and_async_load_preserves_in_flight_edits() {
    use libadwaita::prelude::{AdwApplicationWindowExt, AdwDialogExt, AlertDialogExt};
    use std::sync::{Arc, Condvar, Mutex};

    run_on_test_gtk(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::create_dir_all(root.join("ws")).unwrap();
        let file_a = root.join("ws/a.txt");
        let file_b = root.join("ws/b.txt");
        std::fs::write(&file_a, "initial A\n").unwrap();
        std::fs::write(&file_b, "initial B\n").unwrap();

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "ws"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestClose")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path,
                home: root.join("home"),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });

        let editor = window.test_editor().clone();
        editor.open(location::Location {
            path: file_a.clone(),
            line: None,
            col: None,
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            editor.test_document_path().is_some() && !editor.is_dirty()
        });

        // --- Part 1 (A-05): Async load of B must NOT overwrite edits made to A while load is in flight ---
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_worker = gate.clone();
        let entered_worker = entered.clone();
        window.worker.post(move |_| {
            {
                let mut e = entered_worker.0.lock().unwrap();
                *e = true;
                entered_worker.1.notify_all();
            }
            let mut open = gate_worker.0.lock().unwrap();
            while !*open {
                open = gate_worker.1.wait(open).unwrap();
            }
        });
        {
            let mut e = entered.0.lock().unwrap();
            while !*e {
                e = entered.1.wait(e).unwrap();
            }
        }

        // Start loading B while A is still clean (confirm_discard passes immediately and queues load on worker).
        editor.open(location::Location {
            path: file_b.clone(),
            line: None,
            col: None,
        });
        // User edits A while B's disk read is still in flight on the worker.
        editor.test_set_buffer_text("edited A in flight\n");
        pump_gtk_for(std::time::Duration::from_millis(20));
        assert!(editor.is_dirty());

        // Release worker so B finishes loading.
        {
            let mut open = gate.0.lock().unwrap();
            *open = true;
            gate.1.notify_all();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.widget.visible_dialog().is_some()
        });
        // Buffer MUST still hold the in-flight edit to A (NOT overwritten by B!).
        assert_eq!(editor.test_value(), "edited A in flight\n");
        assert!(editor.is_dirty());
        let discard_dialog = window
            .widget
            .visible_dialog()
            .unwrap()
            .downcast::<libadwaita::AlertDialog>()
            .expect("discard alert dialog");
        assert_eq!(
            discard_dialog.heading().as_deref(),
            Some(i18n::text(i18n::Key::DiscardTitle))
        );
        // Cancel discard dialog -> edits stay intact.
        discard_dialog.emit_by_name::<()>("response", &[&"cancel"]);
        discard_dialog.force_close();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.widget.visible_dialog().is_none()
        });
        assert_eq!(editor.test_value(), "edited A in flight\n");
        assert!(editor.is_dirty());

        // --- Part 2 (A-04 / B-49): Idle close request with dirty editor shows 3-way dialog ---
        let stopped: bool = window.widget.emit_by_name("close-request", &[]);
        assert!(stopped, "close-request must be intercepted");
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.widget.visible_dialog().is_some()
        });
        assert!(window.test_is_closing());
        let close_dialog = window
            .widget
            .visible_dialog()
            .unwrap()
            .downcast::<libadwaita::AlertDialog>()
            .expect("close alert dialog");
        assert_eq!(
            close_dialog.body().as_str(),
            i18n::text(i18n::Key::CloseUnsavedMessage)
        );
        assert!(close_dialog.has_response("cancel"));
        assert!(close_dialog.has_response("discard"));
        assert!(close_dialog.has_response("save"));

        // Cancel resets closing = false and preserves dirty edits, allowing close to be triggered again.
        close_dialog.emit_by_name::<()>("response", &[&"cancel"]);
        close_dialog.force_close();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.widget.visible_dialog().is_none() && !window.test_is_closing()
        });
        assert!(editor.is_dirty());
        assert_eq!(editor.test_value(), "edited A in flight\n");

        // Trigger close again while file A has an external modification: save detects conflict,
        // resets closing = false, preserves dirty buffer, and surfaces conflict banner.
        std::fs::write(&file_a, "external conflict\n").unwrap();
        let stopped_conflict: bool = window.widget.emit_by_name("close-request", &[]);
        assert!(stopped_conflict);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.widget.visible_dialog().is_some()
        });
        let conflict_close_dialog = window
            .widget
            .visible_dialog()
            .unwrap()
            .downcast::<libadwaita::AlertDialog>()
            .expect("conflict close alert dialog");
        conflict_close_dialog.emit_by_name::<()>("response", &[&"save"]);
        conflict_close_dialog.force_close();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            editor.test_banner_visible() && !window.test_is_closing()
        });
        assert!(editor.is_dirty());
        assert_eq!(editor.test_value(), "edited A in flight\n");

        // Restore disk content to match original so save succeeds, trigger close again and choose "save".
        std::fs::write(&file_a, "initial A\n").unwrap();
        let stopped2: bool = window.widget.emit_by_name("close-request", &[]);
        assert!(stopped2);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.widget.visible_dialog().is_some()
        });
        let close_dialog2 = window
            .widget
            .visible_dialog()
            .unwrap()
            .downcast::<libadwaita::AlertDialog>()
            .expect("second close alert dialog");
        close_dialog2.emit_by_name::<()>("response", &[&"save"]);
        close_dialog2.force_close();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !editor.is_dirty()
                && std::fs::read_to_string(&file_a).ok().as_deref() == Some("edited A in flight\n")
        });
        assert_eq!(
            std::fs::read_to_string(&file_a).unwrap(),
            "edited A in flight\n"
        );
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn xvfb_chat_submit_rejection_draft_recovery_and_bounded_transcript_save_dirty_state() {
    use anulus_core::{
        HistorySessionStatus, HostSessionEvent, ProtocolKind, Role, SessionHistoryEntry,
        TurnOrigin,
        agent::{AgentEvent, TurnId},
        config::Config,
        orchestrator::HostOptions,
    };
    use std::cell::Cell;

    run_on_test_gtk(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let ws = root.join("ws");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();

        // Pre-seed one valid session history record so save_session_transcript_bounded succeeds for it.
        let seeded_id = "sess-bounded-ok";
        let seeded_dir = data_dir.join("sessions").join(seeded_id);
        std::fs::create_dir_all(&seeded_dir).unwrap();
        let seeded_meta = SessionHistoryEntry {
            format: 1,
            session_id: seeded_id.into(),
            workspace: "daily".into(),
            role: Role::L1,
            engine: "primary".into(),
            adapter: ProtocolKind::Acp,
            external_session_id: Some("ext-bounded".into()),
            label: None,
            title: "Bounded".into(),
            model: None,
            created_at_ms: 1_700_000_000_000,
            updated_at_ms: 1_700_000_000_000,
            status: HistorySessionStatus::Exited,
            has_transcript: false,
        };
        std::fs::write(
            seeded_dir.join("meta.json"),
            serde_json::to_string_pretty(&seeded_meta).unwrap(),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "ws"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        let cfg = Config::load(&config_path, &home).unwrap();
        let options = HostOptions::new(
            "test-host",
            std::path::PathBuf::from("/bin/true"),
            root.to_path_buf(),
        )
        .with_data_dir(data_dir.clone());
        let host = std::sync::Arc::new(anulus_core::AnulusHost::new(cfg, options).unwrap());

        // 1. Over-limit (>8 MiB) transcript succeeds through save_session_transcript_bounded with truncation.
        let backend_direct = worker::Backend::with_host(Some(host.clone()), config_path.clone());
        let huge_payload = "x".repeat(9 * 1024 * 1024);
        let huge_json = serde_json::json!({
            "version": 1,
            "entries": [
                { "kind": "user", "text": huge_payload },
                { "kind": "user", "text": "tail-kept" }
            ]
        })
        .to_string();
        assert_eq!(
            backend_direct
                .save_session_transcript_bounded(seeded_id, &huge_json)
                .unwrap(),
            Some(true)
        );
        let saved_json = host.load_session_transcript(seeded_id).unwrap().unwrap();
        assert!(saved_json.len() <= 8 * 1024 * 1024);
        assert!(saved_json.contains("tail-kept"));

        // Attach host to worker for ChatSessionView tests.
        let worker = worker::Worker::new();
        let ready_flag = Rc::new(Cell::new(false));
        {
            let host_clone = host.clone();
            let cfg_clone = config_path.clone();
            let ready_flag = ready_flag.clone();
            worker.call(
                move |state| {
                    state.host = Some(host_clone);
                    state.config_path = cfg_clone;
                },
                move |()| ready_flag.set(true),
            );
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            ready_flag.get()
        });

        // 2. A-06: Submit rejection restores draft into empty composer, or preserves user's new draft with toast.
        let toasts = Rc::new(RefCell::new(Vec::<String>::new()));
        let mut cbs = chat::ChatSessionCallbacks::noop();
        cbs.on_toast = Rc::new({
            let toasts = toasts.clone();
            move |msg| toasts.borrow_mut().push(msg)
        });
        let view_fail = chat::ChatSessionView::new(
            &worker,
            "sess-unknown-for-error".into(),
            ws.clone(),
            ws.clone(),
            cbs,
        );
        view_fail.handle_submit_rejected(
            "需要恢复的原始草稿",
            "invalid protocol input: message exceeds 128 KiB limit",
        );
        assert_eq!(view_fail.composer().text(), "需要恢复的原始草稿");
        assert_eq!(
            view_fail.composer().input_view.buffer().cursor_position(),
            "需要恢复的原始草稿".chars().count() as i32
        );
        assert!(view_fail.error_banner_visible());
        assert_eq!(
            view_fail.error_banner_text(),
            i18n::text(i18n::Key::ChatErrMessageTooLong)
        );
        assert!(toasts.borrow().is_empty());

        // When user has already typed a new draft, do NOT overwrite it and emit preserved toast.
        view_fail
            .composer()
            .set_text_and_focus_end("用户新写的草稿");
        view_fail.handle_submit_rejected("旧失败草稿", "cannot enqueue turn: full inbox");
        assert_eq!(view_fail.composer().text(), "用户新写的草稿");
        assert_eq!(
            toasts.borrow().last().map(String::as_str),
            Some(i18n::text(i18n::Key::ChatDraftPreservedToast))
        );

        // 3. A-13: Transcript save failure preserves transcript_dirty = true and surfaces non-silent error banner.
        view_fail.apply_event(HostSessionEvent::TurnSubmitted {
            turn: TurnId(1),
            text: "触发失败落盘".into(),
            origin: TurnOrigin::User,
        });
        assert!(view_fail.test_transcript_dirty());
        view_fail.test_persist_transcript();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            view_fail.error_banner_text() == i18n::text(i18n::Key::ChatTranscriptSaveError)
        });
        assert!(view_fail.test_transcript_dirty());
        assert!(view_fail.error_banner_visible());
        assert!(!view_fail.retry_banner_button().is_visible());
        view_fail.teardown();

        // 4. A-13: Transcript save success clears dirty when version matches, and stays dirty if edited in flight.
        let view_ok = chat::ChatSessionView::new(
            &worker,
            seeded_id.into(),
            ws.clone(),
            ws.clone(),
            chat::ChatSessionCallbacks::noop(),
        );
        view_ok.apply_event(HostSessionEvent::TurnSubmitted {
            turn: TurnId(1),
            text: "正常落盘记录".into(),
            origin: TurnOrigin::User,
        });
        assert!(view_ok.test_transcript_dirty());
        view_ok.test_persist_transcript();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !view_ok.test_transcript_dirty()
        });
        // Now trigger another save and bump transcript_version in flight -> dirty MUST stay true.
        view_ok.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
            turn: TurnId(1),
            item: anulus_core::agent::ItemId(1),
            text: "追加内容".into(),
        }));
        assert!(view_ok.test_transcript_dirty());
        view_ok.test_persist_transcript();
        view_ok.test_mark_transcript_dirty();
        pump_gtk_for(std::time::Duration::from_millis(80));
        assert!(
            view_ok.test_transcript_dirty(),
            "stale save completion must not clear newer dirty edits"
        );
        view_ok.teardown();

        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
    });
}

#[test]
fn worker_call_delivers_fifo_callbacks_when_main_context_unheld() {
    use std::sync::{Arc, Condvar, Mutex};

    let _ctx_guard = lock_default_main_context();
    let ctx = glib::MainContext::new();
    assert!(
        !ctx.is_owner(),
        "calling thread must not hold MainContext before submitting Worker::call"
    );
    let worker = worker::Worker::new();
    let received = Rc::new(RefCell::new(Vec::<usize>::new()));

    ctx.with_thread_default(|| {
        for idx in [1usize, 2usize] {
            let received_cb = received.clone();
            worker.call(
                move |_| idx,
                move |value| received_cb.borrow_mut().push(value),
            );
        }
    })
    .unwrap();

    // Wait via Worker queue barrier until both background jobs have finished and attached
    // their idle wakeups while the calling thread still does NOT hold the MainContext.
    let barrier = Arc::new((Mutex::new(false), Condvar::new()));
    let barrier_worker = barrier.clone();
    worker.post(move |_| {
        let mut done = barrier_worker.0.lock().unwrap();
        *done = true;
        barrier_worker.1.notify_all();
    });
    {
        let mut done = barrier.0.lock().unwrap();
        while !*done {
            done = barrier.1.wait(done).unwrap();
        }
    }
    assert!(
        !ctx.is_owner(),
        "calling thread must still not hold MainContext before iterating"
    );
    assert!(
        received.borrow().is_empty(),
        "callbacks must never run on the background worker thread"
    );

    while ctx.iteration(false) {}
    assert_eq!(received.borrow().as_slice(), &[1, 2]);

    // Second burst with staggered durations while MainContext is again unheld.
    received.borrow_mut().clear();
    ctx.with_thread_default(|| {
        for (idx, delay_ms) in [(10usize, 20u64), (20, 5), (30, 0), (40, 0)] {
            let received_cb = received.clone();
            worker.call(
                move |_| {
                    if delay_ms > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                    }
                    idx
                },
                move |value| received_cb.borrow_mut().push(value),
            );
        }
    })
    .unwrap();
    let barrier2 = Arc::new((Mutex::new(false), Condvar::new()));
    let barrier2_worker = barrier2.clone();
    worker.post(move |_| {
        let mut done = barrier2_worker.0.lock().unwrap();
        *done = true;
        barrier2_worker.1.notify_all();
    });
    {
        let mut done = barrier2.0.lock().unwrap();
        while !*done {
            done = barrier2.1.wait(done).unwrap();
        }
    }
    assert!(!ctx.is_owner());
    assert!(received.borrow().is_empty());
    while ctx.iteration(false) {}
    assert_eq!(received.borrow().as_slice(), &[10, 20, 30, 40]);
}

fn wait_worker_barrier(worker: &worker::Worker) {
    use std::sync::{Arc, Condvar, Mutex};

    let barrier = Arc::new((Mutex::new(false), Condvar::new()));
    let barrier_worker = barrier.clone();
    worker.post(move |_| {
        let mut done = barrier_worker.0.lock().unwrap();
        *done = true;
        barrier_worker.1.notify_all();
    });
    let mut done = barrier.0.lock().unwrap();
    while !*done {
        done = barrier.1.wait(done).unwrap();
    }
}

#[test]
fn worker_call_delivers_fifo_immediately_after_brief_cross_thread_iteration() {
    let _ctx_guard = lock_default_main_context();
    let ctx = glib::MainContext::new();
    assert!(
        !ctx.is_owner(),
        "calling thread must not hold MainContext before submitting Worker::call"
    );

    let worker = worker::Worker::new();
    let received = Rc::new(RefCell::new(Vec::<usize>::new()));

    ctx.with_thread_default(|| {
        for idx in [1usize, 2usize] {
            let received_cb = received.clone();
            worker.call(
                move |_| idx,
                move |value| received_cb.borrow_mut().push(value),
            );
        }
    })
    .unwrap();
    wait_worker_barrier(&worker);

    // Another non-owner thread briefly iterates the same MainContext once.
    let other_ctx = ctx.clone();
    let dispatched_on_other = std::thread::spawn(move || other_ctx.iteration(false))
        .join()
        .expect("non-owner iteration thread panicked");
    assert!(dispatched_on_other);
    assert!(
        received.borrow().is_empty(),
        "callbacks must never run on non-owner threads"
    );
    assert_eq!(worker.test_completed_state(), (2, 1, 0));

    // Immediately (0ms wait) draining on the owner thread delivers [1, 2] in strict FIFO.
    while ctx.iteration(false) {}
    assert_eq!(received.borrow().as_slice(), &[1, 2]);
    assert_eq!(worker.test_completed_state(), (0, 0, 0));

    // Second burst: two brief non-owner iterations still yield without backoff delay.
    received.borrow_mut().clear();
    ctx.with_thread_default(|| {
        for idx in [3usize, 4usize] {
            let received_cb = received.clone();
            worker.call(
                move |_| idx,
                move |value| received_cb.borrow_mut().push(value),
            );
        }
    })
    .unwrap();
    wait_worker_barrier(&worker);

    let other_ctx2 = ctx.clone();
    let two_brief_dispatches =
        std::thread::spawn(move || (other_ctx2.iteration(false), other_ctx2.iteration(false)))
            .join()
            .expect("second non-owner iteration thread panicked");
    assert_eq!(two_brief_dispatches, (true, true));
    assert!(received.borrow().is_empty());
    assert_eq!(worker.test_completed_state(), (2, 1, 0));

    while ctx.iteration(false) {}
    assert_eq!(received.borrow().as_slice(), &[3, 4]);
    assert_eq!(worker.test_completed_state(), (0, 0, 0));
}

#[test]
fn worker_call_avoids_spin_on_cross_thread_drain_and_delivers_after_backoff() {
    let _ctx_guard = lock_default_main_context();
    let ctx = glib::MainContext::new();
    assert!(!ctx.is_owner());

    let worker = worker::Worker::new();
    let received = Rc::new(RefCell::new(Vec::<usize>::new()));

    // Pass 1: another thread loops `while ctx.iteration(false) {}` until idle.
    ctx.with_thread_default(|| {
        for idx in [1usize, 2usize] {
            let received_cb = received.clone();
            worker.call(
                move |_| idx,
                move |value| received_cb.borrow_mut().push(value),
            );
        }
    })
    .unwrap();
    wait_worker_barrier(&worker);

    let other_ctx = ctx.clone();
    let other_iters = std::thread::spawn(move || {
        let mut iterations = 0usize;
        while other_ctx.iteration(false) {
            iterations += 1;
            assert!(
                iterations < 1_000,
                "non-owner while iteration(false) loop must not spin infinitely"
            );
        }
        iterations
    })
    .join()
    .expect("non-owner drain loop panicked");
    assert!((1..1_000).contains(&other_iters));
    assert!(received.borrow().is_empty());
    let (queued, scheduled, retries) = worker.test_completed_state();
    assert_eq!((queued, scheduled), (2, 1));
    assert!(
        retries >= 1,
        "expected backoff retry timeout to be scheduled"
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while received.borrow().len() < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "owner thread timed out waiting for backoff delivery: {:?}",
            received.borrow()
        );
        while ctx.iteration(false) {}
        if received.borrow().len() < 2 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    assert_eq!(received.borrow().as_slice(), &[1, 2]);
    let (queued, scheduled, retries_after_pass1) = worker.test_completed_state();
    assert_eq!((queued, scheduled), (0, 0));

    // Pass 2: another thread loops `while ctx.pending() { ctx.iteration(false); }`.
    received.borrow_mut().clear();
    ctx.with_thread_default(|| {
        for idx in [10usize, 20usize, 30usize] {
            let received_cb = received.clone();
            worker.call(
                move |_| idx,
                move |value| received_cb.borrow_mut().push(value),
            );
        }
    })
    .unwrap();
    wait_worker_barrier(&worker);

    let other_ctx2 = ctx.clone();
    let pending_iters = std::thread::spawn(move || {
        let mut iterations = 0usize;
        while other_ctx2.pending() {
            other_ctx2.iteration(false);
            iterations += 1;
            assert!(
                iterations < 1_000,
                "non-owner while pending() loop must not spin infinitely"
            );
        }
        iterations
    })
    .join()
    .expect("non-owner pending loop panicked");
    assert!((1..1_000).contains(&pending_iters));
    assert!(received.borrow().is_empty());
    let (queued, scheduled, retries_after_pass2) = worker.test_completed_state();
    assert_eq!((queued, scheduled), (3, 1));
    assert!(
        retries_after_pass2 > retries_after_pass1,
        "expected pending loop to schedule a fresh backoff retry timeout"
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while received.borrow().len() < 3 {
        assert!(
            std::time::Instant::now() < deadline,
            "owner thread timed out waiting for pending-loop backoff delivery: {:?}",
            received.borrow()
        );
        while ctx.iteration(false) {}
        if received.borrow().len() < 3 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    assert_eq!(received.borrow().as_slice(), &[10, 20, 30]);
    let (queued, scheduled, _) = worker.test_completed_state();
    assert_eq!((queued, scheduled), (0, 0));
}

#[test]
fn worker_call_cleans_up_without_leak_or_panic_when_caller_thread_exits() {
    use std::sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };

    struct DropCounter(Arc<AtomicUsize>);
    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let _ctx_guard = lock_default_main_context();
    let ctx = glib::MainContext::new();
    assert!(!ctx.is_owner());

    let worker = worker::Worker::new();

    // Case A: Child thread submits calls, waits for worker to enqueue & attach idle source,
    // then exits immediately without draining the MainContext.
    let payload_drops_a = Arc::new(AtomicUsize::new(0));
    let callback_drops_a = Arc::new(AtomicUsize::new(0));
    let callback_runs_a = Arc::new(AtomicUsize::new(0));
    {
        let worker = worker.clone();
        let child_ctx = ctx.clone();
        let payload_drops = payload_drops_a.clone();
        let callback_drops = callback_drops_a.clone();
        let callback_runs = callback_runs_a.clone();
        std::thread::spawn(move || {
            child_ctx
                .with_thread_default(|| {
                    for _ in 0..2 {
                        let p = DropCounter(payload_drops.clone());
                        let c = DropCounter(callback_drops.clone());
                        let runs = callback_runs.clone();
                        worker.call(
                            move |_| p,
                            move |_val| {
                                let _keep = &c;
                                runs.fetch_add(1, Ordering::SeqCst);
                            },
                        );
                    }
                })
                .unwrap();
            wait_worker_barrier(&worker);
        })
        .join()
        .expect("child thread A panicked");
    }
    assert_eq!(callback_drops_a.load(Ordering::SeqCst), 2);
    assert_eq!(callback_runs_a.load(Ordering::SeqCst), 0);

    let mut iters = 0usize;
    while ctx.iteration(false) {
        iters += 1;
        assert!(iters < 1_000, "dead owner idle source must not spin");
    }
    assert_eq!(payload_drops_a.load(Ordering::SeqCst), 2);
    assert_eq!(callback_runs_a.load(Ordering::SeqCst), 0);
    assert_eq!(worker.test_completed_state(), (0, 0, 0));

    // Case B: Child thread submits call while worker is blocked, exits before worker finishes.
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let entered = Arc::new((Mutex::new(false), Condvar::new()));
    {
        let gate_w = gate.clone();
        let entered_w = entered.clone();
        worker.post(move |_| {
            {
                let mut e = entered_w.0.lock().unwrap();
                *e = true;
                entered_w.1.notify_all();
            }
            let mut open = gate_w.0.lock().unwrap();
            while !*open {
                open = gate_w.1.wait(open).unwrap();
            }
        });
    }
    {
        let mut e = entered.0.lock().unwrap();
        while !*e {
            e = entered.1.wait(e).unwrap();
        }
    }

    let payload_drops_b = Arc::new(AtomicUsize::new(0));
    let callback_drops_b = Arc::new(AtomicUsize::new(0));
    {
        let worker = worker.clone();
        let child_ctx = ctx.clone();
        let payload_drops = payload_drops_b.clone();
        let callback_drops = callback_drops_b.clone();
        std::thread::spawn(move || {
            child_ctx
                .with_thread_default(|| {
                    let p = DropCounter(payload_drops);
                    let c = DropCounter(callback_drops);
                    worker.call(
                        move |_| p,
                        move |_val| {
                            let _keep = &c;
                        },
                    );
                })
                .unwrap();
        })
        .join()
        .expect("child thread B panicked");
    }
    assert_eq!(callback_drops_b.load(Ordering::SeqCst), 1);

    {
        let mut open = gate.0.lock().unwrap();
        *open = true;
        gate.1.notify_all();
    }
    wait_worker_barrier(&worker);
    assert_eq!(payload_drops_b.load(Ordering::SeqCst), 1);
    assert_eq!(worker.test_completed_state(), (0, 0, 0));

    // Case C: Retry timeout is already armed while child is alive, then child exits without draining.
    let payload_drops_c = Arc::new(AtomicUsize::new(0));
    let callback_drops_c = Arc::new(AtomicUsize::new(0));
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let (exit_tx, exit_rx) = mpsc::channel::<()>();
    let child_c = {
        let worker = worker.clone();
        let child_ctx = ctx.clone();
        let payload_drops = payload_drops_c.clone();
        let callback_drops = callback_drops_c.clone();
        std::thread::spawn(move || {
            child_ctx
                .with_thread_default(|| {
                    let p = DropCounter(payload_drops);
                    let c = DropCounter(callback_drops);
                    worker.call(
                        move |_| p,
                        move |_val| {
                            let _keep = &c;
                        },
                    );
                })
                .unwrap();
            wait_worker_barrier(&worker);
            ready_tx.send(()).unwrap();
            let _ = exit_rx.recv();
        })
    };
    ready_rx.recv().unwrap();

    let mut drain_iters = 0usize;
    while ctx.iteration(false) {
        drain_iters += 1;
        assert!(
            drain_iters < 1_000,
            "live child drain must switch to backoff"
        );
    }
    let (queued, scheduled, retries) = worker.test_completed_state();
    assert_eq!((queued, scheduled), (1, 1));
    assert!(retries >= 1);

    exit_tx.send(()).unwrap();
    child_c.join().expect("child thread C panicked");
    assert_eq!(callback_drops_c.load(Ordering::SeqCst), 1);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        while ctx.iteration(false) {}
        let (queued, scheduled, _) = worker.test_completed_state();
        if queued == 0 && scheduled == 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out cleaning up exited thread retry source: {:?}",
            worker.test_completed_state()
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(payload_drops_c.load(Ordering::SeqCst), 1);

    let retries_after_cleanup = worker.test_completed_state().2;
    std::thread::sleep(std::time::Duration::from_millis(25));
    while ctx.iteration(false) {}
    assert_eq!(
        worker.test_completed_state(),
        (0, 0, retries_after_cleanup),
        "exited caller thread must not leave recurring retry timers"
    );
}

#[test]
fn xvfb_session_view_ignores_stale_exited_overview_after_ready_and_recovers_overview_exit() {
    use anulus_core::{
        AccessMode, HostSessionEvent, ProtocolKind, ProtocolSessionOverview, Role, SessionExit,
        SessionOverview,
        agent::{
            Adapter, AgentEvent, Capabilities, EngineSessionId, ExitOutcome, ModelOption,
            ModelProvenance, PermissionMode, SessionControls, SessionIdentity, SessionState,
        },
    };

    run_on_test_gtk(|| {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let worker = worker::Worker::new();

        let make_overview = |state: SessionState, exit: Option<SessionExit>| SessionOverview {
            session_id: "sess-stale-overview".into(),
            label: Some("测试会话".into()),
            title: None,
            brief_version: None,
            role: Role::L1,
            workspace: "daily".into(),
            cwd: ws.clone(),
            engine: "primary".into(),
            model: None,
            requested_model: None,
            job_id: None,
            task_id: None,
            governance_workspace: None,
            parent_session_id: None,
            parent_job_id: None,
            handoff_origin: None,
            batch_id: None,
            waiting_reply: false,
            protocol: ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state,
                pending_approvals: Vec::new(),
                pending_inbox_count: 0,
                queued_user_turns: Vec::new(),
                permission_mode: PermissionMode::Interactive,
                access_mode: AccessMode::Write,
                permission_locked: false,
                can_switch_permission_live: true,
                controls: SessionControls {
                    models: vec![ModelOption {
                        id: "m1".into(),
                        name: "Model 1".into(),
                        description: None,
                        thought_levels: Vec::new(),
                        default_thought_level_id: None,
                    }],
                    current_model_id: Some("m1".into()),
                    thought_levels: Vec::new(),
                    current_thought_level_id: None,
                    model_config_id: None,
                    thought_level_config_id: None,
                },
                active_turn: None,
                capabilities: None,
                engine_session_id: Some("ext-1".into()),
                exit,
            },
        };

        let stale_exited = make_overview(
            SessionState::Exited,
            Some(SessionExit {
                exit_code: Some(1),
                signal: None,
            }),
        );
        let healthy_ready = make_overview(SessionState::Ready, None);

        // 1. Live AgentEvent::Ready -> stale Exited overview -> newer Ready overview:
        //    composer must stay enabled throughout (never re-locked by stale snapshot).
        let view1 = chat::ChatSessionView::new(
            &worker,
            "sess-stale-overview".into(),
            ws.clone(),
            ws.clone(),
            chat::ChatSessionCallbacks::noop(),
        );
        view1.apply_event(HostSessionEvent::Agent(AgentEvent::Ready {
            identity: SessionIdentity {
                adapter: Adapter::Acp,
                engine_session_id: EngineSessionId("ext-1".into()),
                model: ModelProvenance::default(),
            },
            capabilities: Capabilities::default(),
        }));
        assert!(view1.composer().input_view.is_sensitive());
        assert!(!view1.test_is_exited());
        assert!(!view1.exited_bar_visible());

        view1.sync_overview(&stale_exited);
        assert!(
            view1.composer().input_view.is_sensitive(),
            "stale Exited overview after live Ready must not lock composer"
        );
        assert!(!view1.test_is_exited());
        assert!(!view1.exited_bar_visible());
        assert_eq!(view1.test_session_state(), SessionState::Ready);

        view1.sync_overview(&healthy_ready);
        assert!(view1.composer().input_view.is_sensitive());
        assert!(view1.composer().model_btn.is_sensitive());
        assert!(!view1.test_is_exited());
        assert!(!view1.exited_bar_visible());

        // Real-time AgentEvent::Exited still locks view and stays locked on stale Ready overview
        // until a fresh live AgentEvent::Ready arrives.
        view1.apply_event(HostSessionEvent::Agent(AgentEvent::Exited(ExitOutcome {
            code: Some(0),
            signal: None,
            requested: true,
            group_reaped: true,
        })));
        assert!(view1.test_is_exited());
        assert!(!view1.composer().input_view.is_sensitive());

        view1.sync_overview(&healthy_ready);
        assert!(
            view1.test_is_exited(),
            "stale Ready overview must not unlock a live AgentEvent::Exited session"
        );
        assert!(!view1.composer().input_view.is_sensitive());

        view1.apply_event(HostSessionEvent::Agent(AgentEvent::Ready {
            identity: SessionIdentity {
                adapter: Adapter::Acp,
                engine_session_id: EngineSessionId("ext-2".into()),
                model: ModelProvenance::default(),
            },
            capabilities: Capabilities::default(),
        }));
        assert!(!view1.test_is_exited());
        assert!(view1.composer().input_view.is_sensitive());
        view1.teardown();

        // 2. Overview-only Exited -> newer Ready overview (without live Exited event):
        //    healthy overview must recover exited=false and re-enable composer and controls.
        let view2 = chat::ChatSessionView::new(
            &worker,
            "sess-stale-overview".into(),
            ws.clone(),
            ws.clone(),
            chat::ChatSessionCallbacks::noop(),
        );
        view2.sync_overview(&stale_exited);
        assert!(view2.test_is_exited());
        assert!(view2.exited_bar_visible());
        assert!(!view2.composer().input_view.is_sensitive());

        view2.sync_overview(&healthy_ready);
        assert!(
            !view2.test_is_exited(),
            "healthy overview must recover overview-only exited state"
        );
        assert!(!view2.exited_bar_visible());
        assert!(view2.composer().input_view.is_sensitive());
        assert!(view2.composer().model_btn.is_sensitive());
        assert_eq!(view2.test_session_state(), SessionState::Ready);
        view2.teardown();
    });
}

#[test]
fn xvfb_model_controls_redact_secret_ids_in_ui_while_preserving_protocol_ids() {
    use anulus_core::{
        HostSessionEvent,
        agent::{AgentEvent, ModelOption, SessionControls, ThoughtLevelOption},
        config::Config,
        orchestrator::HostOptions,
    };
    use std::cell::Cell;

    fn collect_ui_texts_and_tooltips(root: &gtk4::Widget, out: &mut Vec<String>) {
        if let Some(tip) = root.tooltip_text() {
            out.push(tip.to_string());
        }
        if let Some(label) = root.downcast_ref::<gtk4::Label>() {
            out.push(label.text().to_string());
        }
        let mut child = root.first_child();
        while let Some(c) = child {
            collect_ui_texts_and_tooltips(&c, out);
            child = c.next_sibling();
        }
    }

    run_on_test_gtk(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let ws = root.join("ws");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        let secret = "sk-anl-model-id-secret-424242";
        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "ws"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[engines.primary.protocol_env]
OPENAI_API_KEY = "{secret}"

[profiles]
general = [{{ engine = "primary" }}]
"#
            ),
        )
        .unwrap();

        let cfg = Config::load(&config_path, &home).unwrap();
        let options = HostOptions::new(
            "test-host",
            std::path::PathBuf::from("/bin/true"),
            root.to_path_buf(),
        );
        let host = std::sync::Arc::new(anulus_core::AnulusHost::new(cfg, options).unwrap());
        let filter = host.runtime_output_filter();

        let provider_secret_id = format!("{secret}/gpt-secret");
        let thought_secret_id = format!("high-{secret}");
        let controls = SessionControls {
            models: vec![
                ModelOption {
                    id: secret.to_owned(),
                    name: secret.to_owned(),
                    description: Some(format!("desc {secret}")),
                    thought_levels: Vec::new(),
                    default_thought_level_id: None,
                },
                ModelOption {
                    id: provider_secret_id.clone(),
                    name: "SharedModel".into(),
                    description: None,
                    thought_levels: Vec::new(),
                    default_thought_level_id: None,
                },
                ModelOption {
                    id: "other/gpt-clean".into(),
                    name: "SharedModel".into(),
                    description: None,
                    thought_levels: Vec::new(),
                    default_thought_level_id: None,
                },
                ModelOption {
                    id: format!("fallback-{secret}"),
                    name: String::new(),
                    description: None,
                    thought_levels: Vec::new(),
                    default_thought_level_id: None,
                },
            ],
            current_model_id: Some(secret.to_owned()),
            thought_levels: vec![
                ThoughtLevelOption {
                    id: secret.to_owned(),
                    name: String::new(),
                    description: None,
                },
                ThoughtLevelOption {
                    id: thought_secret_id.clone(),
                    name: "High".into(),
                    description: None,
                },
            ],
            current_thought_level_id: Some(secret.to_owned()),
            model_config_id: None,
            thought_level_config_id: None,
        };

        // 1. Direct ChatComposer verification: zero plaintext secret anywhere in labels/tags/tooltips,
        //    and clicking an option emits the original protocol ID.
        let picked_models = Rc::new(RefCell::new(Vec::<String>::new()));
        let picked_thoughts = Rc::new(RefCell::new(Vec::<String>::new()));
        let composer = chat::composer::ChatComposer::new(chat::composer::ComposerCallbacks {
            on_submit: Rc::new(|_| {}),
            on_cancel: Rc::new(|| {}),
            on_escape: Rc::new(|_, _| glib::Propagation::Proceed),
            on_select_model: Rc::new({
                let picked_models = picked_models.clone();
                move |id| picked_models.borrow_mut().push(id)
            }),
            on_select_thought: Rc::new({
                let picked_thoughts = picked_thoughts.clone();
                move |id| picked_thoughts.borrow_mut().push(id)
            }),
            on_select_permission: Rc::new(|_| {}),
        });
        composer.set_ready(true);
        composer.set_output_filter(Some(filter.clone()));
        composer.set_controls(&controls, Some(secret));

        let mut ui_strings = Vec::new();
        for widget in [
            composer.widget.clone().upcast::<gtk4::Widget>(),
            composer.model_popover().clone().upcast::<gtk4::Widget>(),
            composer.thought_popover().clone().upcast::<gtk4::Widget>(),
            composer.combined_popover().clone().upcast::<gtk4::Widget>(),
        ] {
            collect_ui_texts_and_tooltips(&widget, &mut ui_strings);
        }
        assert!(
            ui_strings.iter().all(|s| !s.contains(secret)),
            "model/thought UI leaked secret: {ui_strings:?}"
        );
        assert!(
            !composer.model_label_text().contains(secret)
                && !composer.thought_label_text().contains(secret)
                && !composer.combined_label_text().contains(secret)
        );

        // Clicking the 2nd model item in the popover must still send the raw protocol ID.
        let mut model_buttons = Vec::new();
        collect_buttons_in_widget(composer.model_popover().upcast_ref(), &mut model_buttons);
        assert_eq!(model_buttons.len(), 4);
        assert!(
            model_buttons[1]
                .tooltip_text()
                .is_some_and(|tip| !tip.contains(secret) && tip.contains("[redacted]")),
            "model item tooltip must be redacted"
        );
        model_buttons[1].emit_clicked();
        assert_eq!(
            picked_models.borrow().as_slice(),
            &[provider_secret_id.as_str()]
        );

        // Clicking the 2nd thought item must still send the raw protocol ID.
        let mut thought_buttons = Vec::new();
        collect_buttons_in_widget(
            composer.thought_popover().upcast_ref(),
            &mut thought_buttons,
        );
        assert_eq!(thought_buttons.len(), 2);
        thought_buttons[1].emit_clicked();
        assert_eq!(
            picked_thoughts.borrow().as_slice(),
            &[thought_secret_id.as_str()]
        );

        // Fallback when current_model_id / current_thought_level_id is not present in options list.
        composer.set_controls(
            &SessionControls {
                models: Vec::new(),
                current_model_id: Some(secret.to_owned()),
                thought_levels: vec![ThoughtLevelOption {
                    id: "other".into(),
                    name: "Other".into(),
                    description: None,
                }],
                current_thought_level_id: Some(secret.to_owned()),
                model_config_id: None,
                thought_level_config_id: None,
            },
            Some(secret),
        );
        assert!(!composer.model_label_text().contains(secret));
        assert!(!composer.thought_label_text().contains(secret));
        assert!(!composer.combined_label_text().contains(secret));

        // 2. End-to-end through Worker + ChatSessionView::apply_event(ControlsUpdated).
        let worker = worker::Worker::new();
        let ready_flag = Rc::new(Cell::new(false));
        {
            let host_clone = host.clone();
            let cfg_clone = config_path.clone();
            let ready_flag = ready_flag.clone();
            worker.call(
                move |state| {
                    state.host = Some(host_clone);
                    state.config_path = cfg_clone;
                },
                move |()| ready_flag.set(true),
            );
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            ready_flag.get()
        });

        let view = chat::ChatSessionView::new(
            &worker,
            "sess-controls-redact".into(),
            ws.clone(),
            ws.clone(),
            chat::ChatSessionCallbacks::noop(),
        );
        view.apply_event(HostSessionEvent::Agent(AgentEvent::ControlsUpdated(
            controls,
        )));
        let mut view_strings = Vec::new();
        for widget in [
            view.composer().widget.clone().upcast::<gtk4::Widget>(),
            view.composer()
                .model_popover()
                .clone()
                .upcast::<gtk4::Widget>(),
            view.composer()
                .thought_popover()
                .clone()
                .upcast::<gtk4::Widget>(),
            view.composer()
                .combined_popover()
                .clone()
                .upcast::<gtk4::Widget>(),
        ] {
            collect_ui_texts_and_tooltips(&widget, &mut view_strings);
        }
        assert!(
            view_strings.iter().all(|s| !s.contains(secret)),
            "ChatSessionView composer leaked secret: {view_strings:?}"
        );
        view.teardown();

        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
    });
}

#[test]
fn xvfb_broken_toml_quoted_secret_redacted_in_backend_start_and_stage_config_error() {
    run_on_test_gtk(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();

        let double_secret = "sk-broken-toml-double-77889900";
        let single_secret = "sk-broken-toml-single-11223344";

        // 1. Direct sanitize_credentials_in_error coverage for quoted keys and broken RHS.
        let s1 = worker::sanitize_credentials_in_error(format!(
            "\"OPENAI_API_KEY\" = \"{double_secret}\" trailing_bad_syntax"
        ));
        assert!(
            !s1.contains(double_secret),
            "double-quoted key leaked secret: {s1}"
        );
        let s2 = worker::sanitize_credentials_in_error(format!(
            "'OPENAI_API_KEY' = '{single_secret}' trailing_bad_syntax"
        ));
        assert!(
            !s2.contains(single_secret),
            "single-quoted key leaked secret: {s2}"
        );

        // 2. Broken config.toml with double-quoted OPENAI_API_KEY under protocol_env.
        let bad_double = root.join("bad-double.toml");
        std::fs::write(
            &bad_double,
            format!(
                r#"
[level1]
id = "daily"
path = "ws"

[engines.primary]
program = "/bin/sh"
protocol = "acp"

[engines.primary.protocol_env]
"OPENAI_API_KEY" = "{double_secret}" trailing_bad_syntax
"#
            ),
        )
        .unwrap();

        let mut backend = worker::Backend::empty();
        let err_double = backend
            .start(bad_double, &home)
            .err()
            .expect("broken TOML must fail Backend::start");
        assert!(
            !err_double.contains(double_secret),
            "Backend::start error leaked double-quoted secret: {err_double}"
        );

        let stage = stage::SessionStage::new();
        stage.show_config_missing(&err_double);
        let tip1 = stage.empty_tooltip().expect("config error tooltip");
        assert!(
            !tip1.contains(double_secret),
            "stage tooltip leaked secret: {tip1}"
        );

        // 3. Broken config.toml with single-quoted OPENAI_API_KEY and direct raw error into stage.
        let bad_single = root.join("bad-single.toml");
        std::fs::write(
            &bad_single,
            format!(
                r#"
[level1]
id = "daily"
path = "ws"

[engines.primary]
program = "/bin/sh"
protocol = "acp"

[engines.primary.protocol_env]
'OPENAI_API_KEY' = '{single_secret}' trailing_bad_syntax
"#
            ),
        )
        .unwrap();
        let err_single = backend
            .start(bad_single.clone(), &home)
            .err()
            .expect("broken single-quoted TOML must fail Backend::start");
        assert!(
            !err_single.contains(single_secret),
            "Backend::start error leaked single-quoted secret: {err_single}"
        );

        // Even if an unredacted Config::load error is passed directly into show_config_missing,
        // SessionStage must scrub all raw config snippet lines and credentials.
        let raw_toml_err = anulus_core::Config::load(&bad_single, &home)
            .unwrap_err()
            .to_string();
        stage.show_config_missing(&raw_toml_err);
        let tip2 = stage.empty_tooltip().expect("raw config error tooltip");
        assert!(
            !tip2.contains(single_secret),
            "stage.show_config_missing leaked raw config error secret: {tip2}"
        );
    });
}

#[test]
fn xvfb_teardown_and_close_surface_transcript_save_failure_without_silent_loss() {
    use anulus_core::{
        HistorySessionStatus, HostSessionEvent, ProtocolKind, Role, SessionHistoryEntry,
        TurnOrigin,
        agent::{AgentEvent, ItemId, TurnId},
        config::Config,
        orchestrator::HostOptions,
    };
    use libadwaita::prelude::{AdwApplicationWindowExt, AdwDialogExt, AlertDialogExt};
    use std::cell::Cell;
    use std::sync::{Arc, Condvar, Mutex};

    run_on_test_gtk(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let ws = root.join("ws");
        let data_dir = root.join("data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();

        let seed_session = |sid: &str| {
            let sdir = data_dir.join("sessions").join(sid);
            std::fs::create_dir_all(&sdir).unwrap();
            let meta = SessionHistoryEntry {
                format: 1,
                session_id: sid.into(),
                workspace: "daily".into(),
                role: Role::L1,
                engine: "primary".into(),
                adapter: ProtocolKind::Acp,
                external_session_id: Some(format!("ext-{sid}")),
                label: None,
                title: "TranscriptTest".into(),
                model: None,
                created_at_ms: 1_700_000_000_000,
                updated_at_ms: 1_700_000_000_000,
                status: HistorySessionStatus::Exited,
                has_transcript: false,
            };
            std::fs::write(
                sdir.join("meta.json"),
                serde_json::to_string_pretty(&meta).unwrap(),
            )
            .unwrap();
            sdir.join("transcript.json")
        };

        let td_transcript = seed_session("sess-td-fail");
        let close_transcript = seed_session("sess-close-fail");

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "ws"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        let cfg = Config::load(&config_path, &home).unwrap();
        let options = HostOptions::new(
            "test-host",
            std::path::PathBuf::from("/bin/true"),
            root.to_path_buf(),
        )
        .with_data_dir(data_dir.clone());
        let host = Arc::new(anulus_core::AnulusHost::new(cfg, options).unwrap());

        // --- Part 1: Direct ChatSessionView::teardown() when transcript.json becomes a directory ---
        let worker = worker::Worker::new();
        let ready = Rc::new(Cell::new(false));
        {
            let host_clone = host.clone();
            let cfg_clone = config_path.clone();
            let ready = ready.clone();
            worker.call(
                move |state| {
                    state.host = Some(host_clone);
                    state.config_path = cfg_clone;
                },
                move |()| ready.set(true),
            );
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            ready.get()
        });

        let view = chat::ChatSessionView::new(
            &worker,
            "sess-td-fail".into(),
            ws.clone(),
            ws.clone(),
            chat::ChatSessionCallbacks::noop(),
        );
        view.apply_event(HostSessionEvent::TurnSubmitted {
            turn: TurnId(1),
            text: "首次成功落盘".into(),
            origin: TurnOrigin::User,
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !view.test_transcript_dirty() && td_transcript.is_file()
        });

        // Replace transcript.json with a directory to force write failure on teardown.
        std::fs::remove_file(&td_transcript).unwrap();
        std::fs::create_dir_all(&td_transcript).unwrap();
        view.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
            turn: TurnId(1),
            item: ItemId(1),
            text: "追加后在 teardown 落盘失败".into(),
        }));
        assert!(view.test_transcript_dirty());

        view.teardown();
        // Wait for worker queue barrier so teardown save definitely finishes.
        let barrier = Arc::new((Mutex::new(false), Condvar::new()));
        let barrier_w = barrier.clone();
        worker.post(move |_| {
            let mut done = barrier_w.0.lock().unwrap();
            *done = true;
            barrier_w.1.notify_all();
        });
        {
            let mut done = barrier.0.lock().unwrap();
            while !*done {
                done = barrier.1.wait(done).unwrap();
            }
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            view.error_banner_visible()
        });
        assert!(
            view.test_transcript_dirty(),
            "teardown transcript save failure must preserve transcript_dirty=true"
        );
        assert_eq!(
            view.error_banner_text(),
            i18n::text(i18n::Key::ChatTranscriptSaveError)
        );

        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });

        // --- Part 2: Window close flow blocks silent exit when final transcript save fails ---
        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestCloseTranscriptFail")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path.clone(),
                home: home.clone(),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });

        // Attach host with data_dir enabled so transcript persistence writes into data_dir.
        let attached = Rc::new(Cell::new(false));
        {
            let host_clone = host.clone();
            let attached = attached.clone();
            window.worker.call(
                move |state| state.host = Some(host_clone),
                move |()| attached.set(true),
            );
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            attached.get()
        });

        std::fs::create_dir_all(&close_transcript).unwrap();
        window.test_stage().open_session_view(
            &window.worker,
            chat::ChatSessionInit {
                session_id: "sess-close-fail".into(),
                engine: "primary".into(),
                cwd: ws.clone(),
                home: home.clone(),
                job_id: None,
                requested_model: None,
                is_resumed: false,
                ui_prefs: window.ui_prefs.clone(),
            },
            chat::ChatSessionCallbacks::noop(),
        );
        window.test_stage().select_session("sess-close-fail");
        let close_view = window
            .test_stage()
            .test_session_view("sess-close-fail")
            .expect("opened session view");
        close_view.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
            turn: TurnId(1),
            item: ItemId(1),
            text: "关窗前未落盘消息".into(),
        }));
        assert!(close_view.test_transcript_dirty());

        let stopped: bool = window.widget.emit_by_name("close-request", &[]);
        assert!(stopped);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.widget.visible_dialog().is_some()
        });
        assert!(close_view.test_transcript_dirty());
        assert!(close_view.error_banner_visible());
        assert_eq!(
            close_view.error_banner_text(),
            i18n::text(i18n::Key::ChatTranscriptSaveError)
        );
        let dialog = window
            .widget
            .visible_dialog()
            .unwrap()
            .downcast::<libadwaita::AlertDialog>()
            .expect("close transcript failure dialog");
        assert_eq!(
            dialog.body().as_str(),
            i18n::text(i18n::Key::CloseTranscriptSaveFailedMessage)
        );
        dialog.emit_by_name::<()>("response", &[&"cancel"]);
        dialog.force_close();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.widget.visible_dialog().is_none() && !window.test_is_closing()
        });
        assert!(close_view.test_transcript_dirty());

        let cleared_win = Rc::new(Cell::new(false));
        window.worker.call(|state| state.clear_host(), {
            let cleared_win = cleared_win.clone();
            move |()| cleared_win.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared_win.get()
        });
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn xvfb_submit_current_rejection_restores_raw_whitespace_and_protects_blank_new_draft() {
    use anulus_core::{config::Config, orchestrator::HostOptions};
    use std::cell::Cell;
    use std::sync::{Arc, Condvar, Mutex};

    run_on_test_gtk(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let ws = root.join("ws");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "ws"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        let cfg = Config::load(&config_path, &home).unwrap();
        let options = HostOptions::new(
            "test-host",
            std::path::PathBuf::from("/bin/true"),
            root.to_path_buf(),
        );
        let host = Arc::new(anulus_core::AnulusHost::new(cfg, options).unwrap());

        let worker = worker::Worker::new();
        let ready = Rc::new(Cell::new(false));
        {
            let host_clone = host.clone();
            let cfg_clone = config_path.clone();
            let ready = ready.clone();
            worker.call(
                move |state| {
                    state.host = Some(host_clone);
                    state.config_path = cfg_clone;
                },
                move |()| ready.set(true),
            );
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            ready.get()
        });

        let toasts = Rc::new(RefCell::new(Vec::<String>::new()));
        let mut cbs = chat::ChatSessionCallbacks::noop();
        cbs.on_toast = Rc::new({
            let toasts = toasts.clone();
            move |msg| toasts.borrow_mut().push(msg)
        });
        let view = chat::ChatSessionView::new(
            &worker,
            "sess-missing-for-reject".into(),
            ws.clone(),
            ws.clone(),
            cbs,
        );
        view.composer().set_enabled(true);
        view.composer().set_ready(true);

        // 1. Submitting text with leading/trailing whitespace via ChatComposer::submit_current()
        //    must restore the exact character-for-character raw draft on backend rejection.
        let raw_with_ws = "  \n  保留前后空白与换行 \t\n  ";
        view.composer().set_text_and_focus_end(raw_with_ws);
        assert!(view.composer().submit_current());
        assert_eq!(view.composer().text(), "");
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            view.error_banner_visible() && !view.composer().text().is_empty()
        });
        assert_eq!(view.composer().text(), raw_with_ws);
        assert!(toasts.borrow().is_empty());

        // 2. If user types a whitespace-only new draft (spaces/newlines) before rejection arrives,
        //    rejection MUST NOT overwrite it and MUST emit ChatDraftPreservedToast.
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        {
            let gate_w = gate.clone();
            let entered_w = entered.clone();
            worker.post(move |_| {
                {
                    let mut e = entered_w.0.lock().unwrap();
                    *e = true;
                    entered_w.1.notify_all();
                }
                let mut open = gate_w.0.lock().unwrap();
                while !*open {
                    open = gate_w.1.wait(open).unwrap();
                }
            });
        }
        {
            let mut e = entered.0.lock().unwrap();
            while !*e {
                e = entered.1.wait(e).unwrap();
            }
        }

        view.composer().set_text_and_focus_end("  待拒绝旧草稿  ");
        assert!(view.composer().submit_current());
        assert_eq!(view.composer().text(), "");

        // User starts typing whitespace-only draft while submit is in flight.
        let new_blank_draft = "   \n\t ";
        view.composer()
            .input_view
            .buffer()
            .set_text(new_blank_draft);
        assert_eq!(view.composer().text(), new_blank_draft);

        {
            let mut open = gate.0.lock().unwrap();
            *open = true;
            gate.1.notify_all();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !toasts.borrow().is_empty()
        });
        assert_eq!(
            view.composer().text(),
            new_blank_draft,
            "rejection must not overwrite user's new whitespace draft"
        );
        assert!(
            !view
                .composer()
                .restore_draft_if_empty("  不应覆写空白草稿  "),
            "restore_draft_if_empty must treat whitespace-only buffer as non-empty"
        );
        assert_eq!(view.composer().text(), new_blank_draft);
        assert_eq!(
            toasts.borrow().last().map(String::as_str),
            Some(i18n::text(i18n::Key::ChatDraftPreservedToast))
        );

        // 3. Even if user types and deletes back to empty before rejection returns,
        //    the edit generation changed so the stale rejected draft is not resurrected.
        toasts.borrow_mut().clear();
        let gate2 = Arc::new((Mutex::new(false), Condvar::new()));
        let entered2 = Arc::new((Mutex::new(false), Condvar::new()));
        {
            let gate_w = gate2.clone();
            let entered_w = entered2.clone();
            worker.post(move |_| {
                {
                    let mut e = entered_w.0.lock().unwrap();
                    *e = true;
                    entered_w.1.notify_all();
                }
                let mut open = gate_w.0.lock().unwrap();
                while !*open {
                    open = gate_w.1.wait(open).unwrap();
                }
            });
        }
        {
            let mut e = entered2.0.lock().unwrap();
            while !*e {
                e = entered2.1.wait(e).unwrap();
            }
        }

        view.composer().set_text_and_focus_end("  旧草稿二  ");
        assert!(view.composer().submit_current());
        view.composer().input_view.buffer().set_text("x");
        view.composer().input_view.buffer().set_text("");

        {
            let mut open = gate2.0.lock().unwrap();
            *open = true;
            gate2.1.notify_all();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !toasts.borrow().is_empty()
        });
        assert_eq!(view.composer().text(), "");
        assert_eq!(
            toasts.borrow().last().map(String::as_str),
            Some(i18n::text(i18n::Key::ChatDraftPreservedToast))
        );

        view.teardown();
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
    });
}

#[test]
fn plain_chat_path_preserves_hash_filenames_while_markdown_links_strip_heading_anchors() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let hash_file = base.join("notes#draft.md");
    std::fs::write(&hash_file, "# Draft\n").unwrap();

    // 1. Plain chat path detection & resolution keep `notes#draft.md` intact (never truncated to `notes`).
    let detected = location::find_paths("请查看 notes#draft.md 和 notes#draft.md#L12", Some(base));
    let raws: Vec<&str> = detected.iter().map(|d| d.raw.as_str()).collect();
    assert_eq!(raws, vec!["notes#draft.md", "notes#draft.md#L12"]);

    assert_eq!(
        location::location("notes#draft.md", base, base),
        Some(location::Location {
            path: hash_file.clone(),
            line: None,
            col: None,
        })
    );
    assert_eq!(
        location::location("notes#draft.md#L12", base, base),
        Some(location::Location {
            path: hash_file.clone(),
            line: Some(12),
            col: None,
        })
    );
    assert_eq!(
        location::location("notes#draft.md#l7", base, base),
        Some(location::Location {
            path: hash_file.clone(),
            line: Some(7),
            col: None,
        })
    );
    assert_eq!(
        location::location("notes#draft.md:10:3", base, base),
        Some(location::Location {
            path: hash_file.clone(),
            line: Some(10),
            col: Some(3),
        })
    );

    // Auto-detected plain path embedded in Markdown paragraph also resolves to `notes#draft.md`.
    let encoded_for_md = location::encode_plain_path_for_markdown("notes#draft.md");
    assert_eq!(encoded_for_md, "notes%23draft.md");
    assert_eq!(
        markdown::resolve_link_target(&encoded_for_md, Some(base)),
        Some(markdown::LinkTarget::LocalPath {
            path: hash_file.clone(),
            line: None,
            col: None,
        })
    );
    let encoded_with_line = location::encode_plain_path_for_markdown("notes#draft.md#L12");
    assert_eq!(
        markdown::resolve_link_target(&encoded_with_line, Some(base)),
        Some(markdown::LinkTarget::LocalPath {
            path: hash_file,
            line: Some(12),
            col: None,
        })
    );

    // 2. Markdown local links continue stripping `#heading`, parsing `#L<line>`, and decoding `%23`.
    assert_eq!(
        markdown::resolve_link_target("guide.md#intro", Some(base)),
        Some(markdown::LinkTarget::LocalPath {
            path: base.join("guide.md"),
            line: None,
            col: None,
        })
    );
    assert_eq!(
        markdown::resolve_link_target("guide.md#L12", Some(base)),
        Some(markdown::LinkTarget::LocalPath {
            path: base.join("guide.md"),
            line: Some(12),
            col: None,
        })
    );
    assert_eq!(
        markdown::resolve_link_target("notes%231.md#intro", Some(base)),
        Some(markdown::LinkTarget::LocalPath {
            path: base.join("notes#1.md"),
            line: None,
            col: None,
        })
    );
    assert_eq!(
        markdown::resolve_link_target("notes%231.md#L9", Some(base)),
        Some(markdown::LinkTarget::LocalPath {
            path: base.join("notes#1.md"),
            line: Some(9),
            col: None,
        })
    );
}

fn has_css_class_in_subtree(root: &gtk4::Widget, class_name: &str) -> bool {
    if root.has_css_class(class_name) {
        return true;
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if has_css_class_in_subtree(&widget, class_name) {
            return true;
        }
        child = widget.next_sibling();
    }
    false
}

fn collect_expanders_in_widget(root: &gtk4::Widget, out: &mut Vec<gtk4::Expander>) {
    if let Ok(expander) = root.clone().downcast::<gtk4::Expander>() {
        out.push(expander);
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        collect_expanders_in_widget(&widget, out);
        child = widget.next_sibling();
    }
}

fn collect_combo_rows_in_widget(root: &gtk4::Widget, out: &mut Vec<libadwaita::ComboRow>) {
    if let Ok(row) = root.clone().downcast::<libadwaita::ComboRow>() {
        out.push(row);
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        collect_combo_rows_in_widget(&widget, out);
        child = widget.next_sibling();
    }
}

#[test]
fn xvfb_flat_sidebar_l3_routing_batches_collapse_governance_notices_and_history_dedup() {
    use anulus_core::{
        AccessMode, BatchOverview, HistorySessionStatus, HostOverview, HostSessionEvent,
        ProtocolKind, ProtocolSessionOverview, ReasonCode, Role, SessionHistoryEntry,
        SessionOverview, TaskOverview, TurnOrigin, UndeliveredReceipt, WorkspaceOverview,
        agent::{
            AgentEvent, ItemId, PermissionMode, SessionControls, SessionState, TurnId, TurnStatus,
        },
        guardrails::BriefVersion,
        ledger::{DerivedTaskState, TaskStatus},
    };
    use std::cell::Cell;

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1_dir = root.join("l1");
        let l2_dir = root.join("l2");
        let l3_dir = root.join("l3");
        let reports_dir = l2_dir.join("reports");
        for folder in [&home, &l1_dir, &l2_dir, &l3_dir, &reports_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let plan_file = l2_dir.join("plan.yaml");
        std::fs::write(
            &plan_file,
            "tasks:\n  - id: WAIT-1\n    title: 待执行项\n  - id: SIGN-1\n    title: 人工签收项\n",
        )
        .unwrap();
        let _ = &plan_file;
        let report_file = reports_dir.join("TASK-R-v1.md");
        std::fs::write(&report_file, "# 交付报告\n\n结果通过。\n").unwrap();

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[[level3]]
id = "studio/repo"
path = "l3"
level2 = "studio"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestFlatSidebar")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path,
                home: home.clone(),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });

        let make_protocol = |state: SessionState, access: AccessMode| ProtocolSessionOverview {
            protocol: ProtocolKind::Acp,
            state,
            pending_approvals: Vec::new(),
            pending_inbox_count: 0,
            queued_user_turns: Vec::new(),
            permission_mode: PermissionMode::Interactive,
            access_mode: access,
            permission_locked: access == AccessMode::ReadOnly,
            can_switch_permission_live: true,
            controls: SessionControls::default(),
            active_turn: None,
            capabilities: None,
            engine_session_id: None,
            exit: None,
        };

        let overview = HostOverview {
            workspaces: vec![
                WorkspaceOverview {
                    id: "daily".into(),
                    path: l1_dir.clone(),
                    role: Role::L1,
                    parent: None,
                },
                WorkspaceOverview {
                    id: "studio".into(),
                    path: l2_dir.clone(),
                    role: Role::L2Interactive,
                    parent: None,
                },
                WorkspaceOverview {
                    id: "studio/repo".into(),
                    path: l3_dir.clone(),
                    role: Role::L3,
                    parent: Some("studio".into()),
                },
            ],
            tasks: vec![
                TaskOverview {
                    workspace: "studio".into(),
                    task_id: "WAIT-1".into(),
                    title: "待执行项".into(),
                    derived: DerivedTaskState {
                        status: TaskStatus::Pending,
                        current_brief_version: None,
                        next_brief_version: Some("v1".parse::<BriefVersion>().unwrap()),
                        pending_verify_version: None,
                        awaiting_approval: false,
                    },
                    project: None,
                    plan_path: Some("plan.yaml".into()),
                    plan_line: Some(2),
                },
                TaskOverview {
                    workspace: "studio".into(),
                    task_id: "SIGN-1".into(),
                    title: "人工签收项".into(),
                    derived: DerivedTaskState {
                        status: TaskStatus::NeedsHuman,
                        current_brief_version: None,
                        next_brief_version: Some("v1".parse::<BriefVersion>().unwrap()),
                        pending_verify_version: None,
                        awaiting_approval: false,
                    },
                    project: Some("demo".into()),
                    plan_path: Some("plan.yaml".into()),
                    plan_line: Some(4),
                },
            ],
            sessions: vec![
                SessionOverview {
                    session_id: "sess-l2".into(),
                    label: None,
                    title: Some("架构评审".into()),
                    brief_version: None,
                    role: Role::L2Interactive,
                    workspace: "studio".into(),
                    cwd: l2_dir.clone(),
                    engine: "primary".into(),
                    model: None,
                    requested_model: None,
                    job_id: None,
                    task_id: None,
                    governance_workspace: None,
                    parent_session_id: None,
                    parent_job_id: None,
                    handoff_origin: None,
                    batch_id: None,
                    waiting_reply: false,
                    protocol: make_protocol(SessionState::Ready, AccessMode::Write),
                },
                SessionOverview {
                    session_id: "sess-l3-solo".into(),
                    label: None,
                    title: None,
                    brief_version: Some("v2".into()),
                    role: Role::L3,
                    workspace: "studio/repo".into(),
                    cwd: l3_dir.clone(),
                    engine: "primary".into(),
                    model: None,
                    requested_model: None,
                    job_id: Some("job-solo".into()),
                    task_id: Some("TASK-SOLO".into()),
                    governance_workspace: Some("studio".into()),
                    parent_session_id: Some("sess-l2".into()),
                    parent_job_id: None,
                    handoff_origin: None,
                    batch_id: None,
                    waiting_reply: false,
                    protocol: make_protocol(SessionState::Running, AccessMode::Write),
                },
                SessionOverview {
                    session_id: "sess-verify-1".into(),
                    label: None,
                    title: None,
                    brief_version: Some("1".into()),
                    role: Role::Verify,
                    workspace: "studio/repo".into(),
                    cwd: l3_dir.clone(),
                    engine: "primary".into(),
                    model: None,
                    requested_model: None,
                    job_id: Some("job-v1".into()),
                    task_id: Some("TASK-BATCH".into()),
                    governance_workspace: Some("studio".into()),
                    parent_session_id: Some("sess-l2".into()),
                    parent_job_id: None,
                    handoff_origin: None,
                    batch_id: Some("batch-v".into()),
                    waiting_reply: false,
                    protocol: make_protocol(SessionState::Ready, AccessMode::ReadOnly),
                },
                SessionOverview {
                    session_id: "sess-verify-2".into(),
                    label: None,
                    title: None,
                    brief_version: Some("1".into()),
                    role: Role::Verify,
                    workspace: "studio/repo".into(),
                    cwd: l3_dir.clone(),
                    engine: "secondary".into(),
                    model: None,
                    requested_model: None,
                    job_id: Some("job-v2".into()),
                    task_id: Some("TASK-BATCH".into()),
                    governance_workspace: Some("studio".into()),
                    parent_session_id: Some("sess-l2".into()),
                    parent_job_id: None,
                    handoff_origin: None,
                    batch_id: Some("batch-v".into()),
                    waiting_reply: false,
                    protocol: make_protocol(SessionState::Running, AccessMode::ReadOnly),
                },
            ],
            pending_dispatches: Vec::new(),
            batches: vec![BatchOverview {
                batch_id: "batch-v".into(),
                parent_session_id: "sess-l2".into(),
                workspace: "studio".into(),
                task_id: "TASK-BATCH".into(),
                completed: 1,
                total: 2,
            }],
            locks: Vec::new(),
            undelivered_receipts: vec![UndeliveredReceipt {
                receipt_id: "rcpt-1".into(),
                workspace: "studio".into(),
                caller_session_id: "sess-l2".into(),
                job_id: "job-r".into(),
                batch_id: None,
                role: Role::L3,
                task_id: "TASK-R".into(),
                brief_version: Some("v1".parse::<BriefVersion>().unwrap()),
                status: "delivered".into(),
                reason_code: ReasonCode::Ok,
                engine: "primary".into(),
                model: None,
                report_path: Some(report_file.clone()),
                artifact_version: Some("rev-1".into()),
                execution_cwd: l3_dir.clone(),
                summary: "报告已就绪".into(),
                envelope: "[ANULUS OUTCOME]".into(),
                created_at: "2026-12-21T00:00:00+00:00".parse().unwrap(),
            }],
            diagnostics: std::collections::BTreeMap::new(),
        };

        window.test_render_overview(overview.clone());
        pump_gtk_for(std::time::Duration::from_millis(40));

        // 1. Flat sidebar: no legacy `.task-group` or L2 nested `.child-sessions-group`.
        assert!(!has_css_class_in_subtree(
            window.tree.upcast_ref(),
            "task-group"
        ));
        assert!(!has_css_class_in_subtree(
            window.tree.upcast_ref(),
            "child-sessions-group"
        ));

        let mut labels = Vec::new();
        collect_labels_in_widget(window.tree.upcast_ref(), &mut labels);
        let texts: Vec<String> = labels.iter().map(|l| l.text().to_string()).collect();
        assert!(
            texts.iter().any(|t| t == "架构评审"),
            "manual title missing: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "TASK-SOLO · primary (v2)"),
            "L3 session display name missing: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|t| t == &format!("{} · TASK-BATCH", text(Key::VerifyLabel))),
            "L3 parallel verify batch title missing: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "1/2"),
            "batch progress missing: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|t| { t == &format!("{} · TASK-R", text(Key::ReceiptUndeliveredTitle)) }),
            "undelivered receipt strip missing: {texts:?}"
        );
        assert!(
            !has_css_class_in_subtree(window.tree.upcast_ref(), "notice-signoff"),
            "NeedsHuman sign-off card must not be rendered in sidebar"
        );
        assert!(
            !texts.iter().any(|t| t == "人工签收项"),
            "NeedsHuman task should not appear as a permanent sidebar card: {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == "待执行项"),
            "non-NeedsHuman task should not appear in flat sidebar: {texts:?}"
        );

        let mut expanders = Vec::new();
        collect_expanders_in_widget(window.tree.upcast_ref(), &mut expanders);
        assert_eq!(expanders.len(), 1, "expected 1 L3 batch expander");
        assert!(!expanders[0].is_expanded());
        expanders[0].set_expanded(true);
        let mut batch_labels = Vec::new();
        collect_labels_in_widget(expanders[0].upcast_ref(), &mut batch_labels);
        let batch_texts: Vec<String> = batch_labels.iter().map(|l| l.text().to_string()).collect();
        assert!(
            batch_texts.iter().any(|t| {
                t == &format!("{} · TASK-BATCH · primary (v1)", text(Key::VerifyLabel))
            }),
            "verify batch member 1 missing: {batch_texts:?}"
        );

        // 2. Workspace collapse/expand hides and restores sessions.
        window.toggle_workspace_collapsed("studio/repo");
        pump_gtk_for(std::time::Duration::from_millis(20));
        let mut collapsed_labels = Vec::new();
        collect_labels_in_widget(window.tree.upcast_ref(), &mut collapsed_labels);
        assert!(
            !collapsed_labels
                .iter()
                .any(|l| l.text() == "TASK-SOLO · primary (v2)"),
            "collapsing L3 workspace must hide its sessions"
        );
        window.toggle_workspace_collapsed("studio/repo");
        pump_gtk_for(std::time::Duration::from_millis(20));
        let mut expanded_labels = Vec::new();
        collect_labels_in_widget(window.tree.upcast_ref(), &mut expanded_labels);
        assert!(
            expanded_labels
                .iter()
                .any(|l| l.text() == "TASK-SOLO · primary (v2)"),
            "expanding L3 workspace must restore its sessions"
        );

        // 3. Undelivered receipt strip: click "查看报告" opens report file in right pane.
        let mut buttons = Vec::new();
        collect_buttons_in_widget(window.tree.upcast_ref(), &mut buttons);
        let view_report_btn = buttons
            .iter()
            .find(|btn| btn.label().as_deref() == Some(i18n::text(i18n::Key::ReceiptViewReportBtn)))
            .expect("ReceiptViewReportBtn button");
        view_report_btn.emit_clicked();
        let expected_report = report_file.canonicalize().unwrap();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_editor().test_document_path().as_deref() == Some(expected_report.as_path())
        });

        // 4. History entry for a live running session switches directly without relaunching.
        let running_entry = SessionHistoryEntry {
            format: 1,
            session_id: "sess-l2".into(),
            workspace: "studio".into(),
            role: Role::L2Interactive,
            engine: "primary".into(),
            adapter: ProtocolKind::Acp,
            external_session_id: None,
            label: None,
            title: "架构评审".into(),
            model: None,
            created_at_ms: 1_700_000_000_000,
            updated_at_ms: 1_700_000_001_000,
            status: HistorySessionStatus::Running,
            has_transcript: false,
        };
        window.test_activate_history_entry(running_entry);
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert_eq!(window.active.borrow().as_deref(), Some("sess-l2"));

        // 6. Overlapping saved transcript + initial ring events must NOT duplicate messages on click.
        let dedup_view = chat::ChatSessionView::new(
            &window.worker,
            "sess-dedup".into(),
            l2_dir.clone(),
            home.clone(),
            chat::ChatSessionCallbacks::noop(),
        );
        let saved_json = chat::transcript::serialize_transcript(&[
            chat::transcript::TranscriptEntry::User {
                text: "只出现一次的问题".into(),
            },
            chat::transcript::TranscriptEntry::Assistant(Box::new(
                chat::transcript::TranscriptAssistant {
                    text: "只出现一次的回复".into(),
                    thoughts: vec![],
                    tools: vec![],
                    approvals: vec![],
                    blocks: vec![],
                    status: TurnStatus::Completed,
                    model: Some("m1".into()),
                    usage: None,
                },
            )),
        ]);
        assert!(dedup_view.restore_from_transcript_json(&saved_json));
        assert_eq!(dedup_view.user_bubble_count(), 1);
        assert_eq!(dedup_view.restored_card_count(), 1);

        dedup_view.apply_initial_events(vec![
            HostSessionEvent::TurnSubmitted {
                turn: TurnId(1),
                text: "只出现一次的问题".into(),
                origin: TurnOrigin::User,
            },
            HostSessionEvent::Agent(AgentEvent::TextDelta {
                turn: TurnId(1),
                item: ItemId(1),
                text: "只出现一次的回复".into(),
            }),
            HostSessionEvent::Agent(AgentEvent::TurnFinished {
                turn: TurnId(1),
                status: TurnStatus::Completed,
                usage: None,
                resolved_model: Some(anulus_core::agent::ModelId("m1".into())),
            }),
        ]);
        assert_eq!(dedup_view.user_bubble_count(), 1);
        assert_eq!(dedup_view.restored_card_count(), 1);
        assert!(dedup_view.turn_card(TurnId(1)).is_none());
        dedup_view.teardown();

        let cleared = Rc::new(Cell::new(false));
        window.worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn xvfb_undelivered_receipt_dismiss_persists_through_host() {
    use anulus_core::{ReasonCode, Role, UndeliveredReceipt, guardrails::BriefVersion};
    use std::cell::Cell;

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1_dir = root.join("l1");
        let l2_dir = root.join("l2");
        let data_dir = root.join("data");
        for folder in [&home, &l1_dir, &l2_dir, &data_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let receipt = UndeliveredReceipt {
            receipt_id: "rcpt-persist-1".into(),
            workspace: "studio".into(),
            caller_session_id: "sess-gone".into(),
            job_id: "job-gone".into(),
            batch_id: None,
            role: Role::L3,
            task_id: "TASK-DISMISS".into(),
            brief_version: Some("v1".parse::<BriefVersion>().unwrap()),
            status: "delivered".into(),
            reason_code: ReasonCode::Ok,
            engine: "primary".into(),
            model: None,
            report_path: None,
            artifact_version: None,
            execution_cwd: l2_dir.clone(),
            summary: "待消单回执".into(),
            envelope: "[ANULUS OUTCOME]".into(),
            created_at: "2026-12-21T00:00:00+00:00".parse().unwrap(),
        };
        std::fs::write(
            data_dir.join("undelivered_receipts.json"),
            serde_json::to_vec(&vec![receipt]).unwrap(),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestDismissReceipt")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path.clone(),
                home: home.clone(),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });

        // Re-bind worker host with explicit data_dir containing our seeded undelivered receipt.
        let cfg = anulus_core::Config::load(&config_path, &home).unwrap();
        let host = std::sync::Arc::new(
            anulus_core::AnulusHost::new(
                cfg,
                anulus_core::orchestrator::HostOptions::new(
                    "test-host",
                    std::path::PathBuf::from("/usr/bin/false"),
                    root.to_path_buf(),
                )
                .with_data_dir(data_dir.clone()),
            )
            .unwrap(),
        );
        let ready = Rc::new(Cell::new(false));
        window.worker.call(
            move |state| {
                state.host = Some(host);
            },
            {
                let ready = ready.clone();
                move |()| ready.set(true)
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            ready.get()
        });
        window.test_trigger_refresh();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window
                .test_overview()
                .is_some_and(|ov| ov.undelivered_receipts.len() == 1)
        });

        let mut buttons = Vec::new();
        collect_buttons_in_widget(window.tree.upcast_ref(), &mut buttons);
        let dismiss_btn = buttons
            .iter()
            .find(|btn| btn.label().as_deref() == Some(i18n::text(i18n::Key::ReceiptDismissBtn)))
            .expect("ReceiptDismissBtn");
        dismiss_btn.emit_clicked();

        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window
                .test_overview()
                .is_some_and(|ov| ov.undelivered_receipts.is_empty())
        });
        let stored: Vec<UndeliveredReceipt> = serde_json::from_slice(
            &std::fs::read(data_dir.join("undelivered_receipts.json")).unwrap(),
        )
        .unwrap();
        assert!(stored.is_empty());

        let cleared = Rc::new(Cell::new(false));
        window.worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn xvfb_new_session_deprofiled_and_per_engine_control_preferences() {
    use anulus_core::{
        AccessMode, ProtocolKind, ProtocolSessionOverview, Role, SessionOverview,
        WorkspaceOverview,
        agent::{PermissionMode, SessionState},
        orchestrator::{HostOptions, SessionRequest},
        routing::StackCandidate,
    };
    use libadwaita::prelude::*;
    use std::{cell::Cell, os::unix::fs::PermissionsExt};

    // 1. UiPrefsStore resolves XDG_DATA_HOME/anulus/ui-prefs.json with atomic 0o600 permissions.
    let dir = tempfile::tempdir().unwrap();
    let xdg_data = dir.path().join("xdg-data");
    let launch_env = worker::LaunchEnv {
        home: dir.path().join("home"),
        cwd: dir.path().to_path_buf(),
        current_exe: dir.path().join("anulus-gtk"),
        anulus_cli: None,
        anulus_skills: None,
        anulus_data_dir: None,
        xdg_data_home: Some(xdg_data.as_os_str().to_os_string()),
        xdg_data_dirs: None,
        xdg_config_home: None,
        path: None,
        isolated_test: true,
    };
    let prefs_path = prefs::resolve_ui_prefs_path(&launch_env, true).unwrap();
    assert_eq!(prefs_path, xdg_data.join("anulus").join("ui-prefs.json"));

    let store = prefs::UiPrefsStore::open_path(Some(prefs_path.clone()));
    assert_eq!(store.path(), Some(prefs_path.as_path()));
    store.set_last_manual_engine("beta");
    store.save_engine_model("acp-mock", "sample-pro", Some("high"), false);
    let file_mode = std::fs::metadata(&prefs_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        file_mode, 0o600,
        "ui-prefs.json must have 0o600 permissions"
    );
    let reloaded = prefs::UiPrefsStore::open_path(Some(prefs_path.clone()));
    assert_eq!(reloaded.last_manual_engine().as_deref(), Some("beta"));
    let engine_pref = reloaded.engine_controls("acp-mock").unwrap();
    assert_eq!(engine_pref.model_id.as_deref(), Some("sample-pro"));
    assert_eq!(engine_pref.thought_level_id.as_deref(), Some("high"));

    run_on_test_gtk(move || {
        install_test_css_once();
        let root = dir.path();
        let home = root.join("home");
        let l1_dir = root.join("l1");
        let l2_dir = root.join("l2");
        let reports_dir = l2_dir.join("reports");
        for folder in [&home, &l1_dir, &l2_dir, &reports_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let mock_sh = root.join("mock-acp.sh");
        std::fs::write(
            &mock_sh,
            r#"#!/bin/sh
model="sample-v2"
thought="medium"
while IFS= read -r line; do
  rest=${line#*\"id\":}
  id=${rest%%,*}
  id=${id%%\}*}
  case "$line" in
    *\"method\":\"initialize\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":false}}}\n' "$id"
      ;;
    *\"method\":\"session/new\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sh-acp-1","models":{"currentModelId":"%s"},"configOptions":[{"id":"model","category":"model","currentValue":"%s","options":[{"value":"sample-v2","name":"sample-v2"},{"value":"sample-pro","name":"sample-pro"}]},{"id":"thought_level","category":"thought_level","currentValue":"%s","options":[{"value":"low","name":"low"},{"value":"medium","name":"medium"},{"value":"high","name":"high"}]}]}}\n' "$id" "$model" "$model" "$thought"
      ;;
    *\"method\":\"session/set_config_option\"*)
      case "$line" in
        *\"sample-pro\"*) model="sample-pro" ;;
        *\"sample-v2\"*) model="sample-v2" ;;
      esac
      case "$line" in
        *\"high\"*) thought="high" ;;
        *\"low\"*) thought="low" ;;
        *\"medium\"*) thought="medium" ;;
      esac
      printf '{"jsonrpc":"2.0","id":%s,"result":{"configOptions":[{"id":"model","category":"model","currentValue":"%s","options":[{"value":"sample-v2","name":"sample-v2"},{"value":"sample-pro","name":"sample-pro"}]},{"id":"thought_level","category":"thought_level","currentValue":"%s","options":[{"value":"low","name":"low"},{"value":"medium","name":"medium"},{"value":"high","name":"high"}]}]}}\n' "$id" "$model" "$thought"
      ;;
    *\"method\":\"session/close\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      exit 0
      ;;
  esac
done
"#,
        )
        .unwrap();
        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[engines.acp-mock]
program = "/bin/sh"
protocol = "acp"
protocol_args = [{mock_sh:?}]

[engines.beta]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{{ engine = "acp-mock" }}]
code = [{{ engine = "beta" }}]
"#
            ),
        )
        .unwrap();

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestNewSessionPrefs")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path.clone(),
                home: home.clone(),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });

        // 2. De-profiled New Session dialog: no Profile ComboRow, direct engine list, remembers last engine.
        window.ui_prefs.set_last_manual_engine("beta");
        let ws = WorkspaceOverview {
            id: "studio".into(),
            path: l2_dir.clone(),
            role: Role::L2Interactive,
            parent: None,
        };
        let dialog = window
            .test_build_new_session_dialog(ws)
            .expect("new session dialog");
        let mut combos = Vec::new();
        collect_combo_rows_in_widget(dialog.child().unwrap().upcast_ref(), &mut combos);
        let titles: Vec<String> = combos.iter().map(|c| c.title().to_string()).collect();
        assert!(
            !titles.iter().any(|t| t == "画像"),
            "New Session dialog must not contain Profile selector: {titles:?}"
        );
        let engine_combo = combos
            .iter()
            .find(|c| c.title() == i18n::text(i18n::Key::EngineLabel))
            .expect("EngineLabel ComboRow");
        let model = engine_combo
            .model()
            .unwrap()
            .downcast::<gtk4::StringList>()
            .unwrap();
        let items: Vec<String> = (0..model.n_items())
            .filter_map(|i| model.string(i).map(|s| s.to_string()))
            .collect();
        assert_eq!(items, vec!["acp-mock", "beta"]);
        assert_eq!(
            engine_combo.selected(),
            1,
            "last manually selected engine 'beta' must be preselected"
        );

        // 3. Per-engine control preference auto-restores for manual sessions and NEVER overrides dispatched jobs.
        let cfg = anulus_core::Config::load(&config_path, &home).unwrap();
        let host = std::sync::Arc::new(
            anulus_core::AnulusHost::new(
                cfg,
                HostOptions::new(
                    "prefs-test-host",
                    PathBuf::from("/usr/bin/false"),
                    repo_root.join("workflow/skills"),
                ),
            )
            .unwrap(),
        );
        let mut req1 = SessionRequest::new(Role::L2Interactive, "studio", "general");
        req1.stack_override.push(StackCandidate {
            engine: "acp-mock".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let sid1 = host.open_session(req1).unwrap();
        let mut req2 = SessionRequest::new(Role::L2Interactive, "studio", "general");
        req2.stack_override.push(StackCandidate {
            engine: "acp-mock".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let sid2 = host.open_session(req2).unwrap();
        let mut req3 = SessionRequest::new(Role::L2Interactive, "studio", "general");
        req3.stack_override.push(StackCandidate {
            engine: "acp-mock".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let sid3 = host.open_session(req3).unwrap();

        let worker = worker::Worker::new();
        let attached = Rc::new(Cell::new(false));
        worker.call(
            {
                let host = host.clone();
                move |state| {
                    state.host = Some(host);
                }
            },
            {
                let attached = attached.clone();
                move |()| attached.set(true)
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            attached.get()
        });

        let isolated_prefs = Rc::new(prefs::UiPrefsStore::open_path(Some(
            root.join("isolated-ui-prefs.json"),
        )));

        // First manual session: user picks sample-pro + high -> persisted to isolated-ui-prefs.json (0o600).
        let view1 = chat::ChatSessionView::new_with_init(
            &worker,
            chat::ChatSessionInit {
                session_id: sid1.clone(),
                engine: "acp-mock".into(),
                cwd: l2_dir.clone(),
                home: home.clone(),
                job_id: None,
                requested_model: None,
                is_resumed: false,
                ui_prefs: isolated_prefs.clone(),
            },
            chat::ChatSessionCallbacks::noop(),
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            view1.test_session_state() == SessionState::Ready
                && view1.composer().model_label_text() == "sample-v2"
        });
        view1.select_model("sample-pro".into());
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            view1.composer().model_label_text() == "sample-pro"
        });
        view1.select_thought_level("high".into());
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            view1.composer().thought_label_text() == "high"
        });
        let saved = isolated_prefs.engine_controls("acp-mock").unwrap();
        assert_eq!(saved.model_id.as_deref(), Some("sample-pro"));
        assert_eq!(saved.thought_level_id.as_deref(), Some("high"));
        let mode = std::fs::metadata(root.join("isolated-ui-prefs.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        // Second manual session on same engine: automatically restores sample-pro + high on Ready!
        let view2 = chat::ChatSessionView::new_with_init(
            &worker,
            chat::ChatSessionInit {
                session_id: sid2.clone(),
                engine: "acp-mock".into(),
                cwd: l2_dir.clone(),
                home: home.clone(),
                job_id: None,
                requested_model: None,
                is_resumed: false,
                ui_prefs: isolated_prefs.clone(),
            },
            chat::ChatSessionCallbacks::noop(),
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            view2.composer().model_label_text() == "sample-pro"
                && view2.composer().thought_label_text() == "high"
        });

        // Dispatched job session (job_id.is_some()) MUST NOT have its model/thought overwritten!
        let view3 = chat::ChatSessionView::new_with_init(
            &worker,
            chat::ChatSessionInit {
                session_id: sid3.clone(),
                engine: "acp-mock".into(),
                cwd: l2_dir.clone(),
                home: home.clone(),
                job_id: Some("job-dispatched-1".into()),
                requested_model: None,
                is_resumed: false,
                ui_prefs: isolated_prefs.clone(),
            },
            chat::ChatSessionCallbacks::noop(),
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            view3.test_session_state() == SessionState::Ready
                && view3.composer().model_label_text() == "sample-v2"
        });
        // Sync overview confirming job_id and pump to ensure no delayed restore fires.
        view3.sync_overview(&SessionOverview {
            session_id: sid3.clone(),
            label: None,
            title: None,
            brief_version: Some("v1".into()),
            role: Role::L3,
            workspace: "studio".into(),
            cwd: l2_dir.clone(),
            engine: "acp-mock".into(),
            model: Some("sample-v2".into()),
            requested_model: None,
            job_id: Some("job-dispatched-1".into()),
            task_id: Some("TASK-1".into()),
            governance_workspace: Some("studio".into()),
            parent_session_id: Some(sid1.clone()),
            parent_job_id: None,
            handoff_origin: None,
            batch_id: None,
            waiting_reply: false,
            protocol: ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state: SessionState::Ready,
                pending_approvals: Vec::new(),
                pending_inbox_count: 0,
                queued_user_turns: Vec::new(),
                permission_mode: PermissionMode::Interactive,
                access_mode: AccessMode::Write,
                permission_locked: false,
                can_switch_permission_live: true,
                controls: host.session_controls(&sid3).unwrap_or_default(),
                active_turn: None,
                capabilities: None,
                engine_session_id: None,
                exit: None,
            },
        });
        pump_gtk_for(std::time::Duration::from_millis(160));
        assert_eq!(view3.composer().model_label_text(), "sample-v2");
        assert_eq!(view3.composer().thought_label_text(), "medium");

        view1.teardown();
        view2.teardown();
        view3.teardown();
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        let win_cleared = Rc::new(Cell::new(false));
        window.worker.call(|state| state.clear_host(), {
            let win_cleared = win_cleared.clone();
            move |()| win_cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get() && win_cleared.get()
        });
        drop(host);
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn xvfb_interleaved_turn_blocks_plan_checklist_subagent_and_v1_transcript() {
    use anulus_core::{
        HostSessionEvent,
        agent::{
            AgentEvent, ApprovalDisposition, ApprovalId, ApprovalOption, ApprovalOptionKind,
            ApprovalRequest, ItemId, PlanEntry, PlanEntryStatus, ReplayedEntry, ReplayedEntryKind,
            StructuredContent, SubagentInfo, ToolUpdate, TurnId, TurnStatus,
        },
    };
    use chat::{
        cards::{ToolStatusTone, localize_tool_status},
        transcript::{
            TranscriptBlock, TranscriptEntry, deserialize_transcript, serialize_transcript,
            transcript_is_truncated,
        },
    };

    // 1. ToolStatusLocalizer coverage.
    assert_eq!(
        localize_tool_status("completed").label,
        text(Key::CompletedLabel)
    );
    assert_eq!(
        localize_tool_status("in_progress").tone,
        ToolStatusTone::Running
    );
    assert_eq!(
        localize_tool_status("pending").label,
        text(Key::PendingLabel)
    );
    assert_eq!(localize_tool_status("failed").tone, ToolStatusTone::Error);
    assert_eq!(
        localize_tool_status("declined").label,
        text(Key::ChatApprovalDeniedLabel)
    );
    assert_eq!(
        localize_tool_status("cancelled").label,
        text(Key::ChatTurnCancelledLabel)
    );
    assert_eq!(
        localize_tool_status("timeout").label,
        text(Key::StatusTimedOutLabel)
    );
    assert_eq!(
        localize_tool_status("expired").label,
        text(Key::ChatApprovalExpiredLabel)
    );

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let worker = worker::Worker::new();

        // 2. Interleaved sequence: Thought -> Tool -> Text(item1) -> Subagent -> Approval(AllowAlways only) -> Text(item2).
        let card = chat::cards::AssistantTurnCard::new(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            false,
            560.0,
            Rc::new(|_| {}),
            Rc::new(|_, _| {}),
        );

        card.append_thought(ItemId(1), "先梳理依赖关系");
        let trace = card.trace_group().expect("initial trace group");
        assert_eq!(trace.step_count(), 1);
        assert!(
            !trace.shows_group_header(),
            "single-step TraceGroup must omit redundant group header"
        );

        card.upsert_tool(&ToolUpdate {
            turn: TurnId(1),
            item: ItemId(2),
            kind: Some("command".into()),
            title: Some("cargo test --workspace".into()),
            status: Some("in_progress".into()),
            structured_content: Vec::new(),
            content: vec!["running...".into()],
            subagent: None,
        });
        assert_eq!(trace.step_count(), 2);
        assert!(trace.shows_group_header());
        assert!(trace.is_expanded());
        assert!(
            trace.summary_text().contains(&i18n::colon_pair(
                Key::ChatTraceRunningPrefix,
                "cargo test --workspace"
            )),
            "active multi-step TraceGroup should display latest step: {}",
            trace.summary_text()
        );

        // First text segment auto-collapses the preceding multi-step TraceGroup!
        card.append_text_item(ItemId(10), "第一段结论。");
        assert!(!trace.is_expanded());
        assert_eq!(
            trace.summary_text(),
            format!(
                "{} 2 {}",
                text(Key::ChatTraceCompletedPrefix),
                text(Key::ChatStepUnit)
            )
        );

        // Subagent tool update renders standalone SubagentCard (not inside TraceGroup).
        card.upsert_tool(&ToolUpdate {
            turn: TurnId(1),
            item: ItemId(3),
            kind: Some("other".into()),
            title: Some("invoke_subagent".into()),
            status: Some("completed".into()),
            structured_content: vec![StructuredContent("\"review ok\"".into())],
            content: Vec::new(),
            subagent: Some(SubagentInfo {
                action: "invoke_subagent".into(),
                role: Some("Code Reviewer".into()),
                agent_type: Some("research".into()),
                agent_id: Some("sub-1".into()),
                prompt: Some("检查边界条件".into()),
                agent_status: Some("completed".into()),
            }),
        });
        let subagents = card.subagent_cards();
        assert_eq!(subagents.len(), 1);
        assert_eq!(subagents[0].title_text(), "Code Reviewer");
        assert_eq!(subagents[0].status_text(), text(Key::CompletedLabel));
        assert_eq!(subagents[0].prompt_text(), "检查边界条件");
        assert_eq!(subagents[0].output_text(), "review ok");
        assert!(!subagents[0].is_expanded());
        subagents[0].toggle_button().emit_clicked();
        assert!(subagents[0].is_expanded());

        // Approval offering AllowAlways + RejectOnce only (no AllowOnce) + Expired resolution.
        card.add_approval(&ApprovalRequest {
            id: ApprovalId(44),
            turn: TurnId(1),
            item: None,
            title: Some("apply patch".into()),
            options: vec![
                ApprovalOption {
                    kind: ApprovalOptionKind::AllowAlways,
                    label: "Always".into(),
                },
                ApprovalOption {
                    kind: ApprovalOptionKind::RejectOnce,
                    label: "Deny".into(),
                },
            ],
        });
        let appr = card.approval_row(ApprovalId(44)).expect("approval row");
        assert!(!appr.offers_allow_once());
        assert!(appr.offers_allow_always());
        assert_eq!(appr.buttons().len(), 2);
        assert!(card.resolve_approval(ApprovalId(44), ApprovalDisposition::Expired));
        assert!(
            appr.label_text()
                .contains(text(Key::ChatApprovalExpiredLabel))
        );

        // Second text segment with distinct ItemId stays separated from ItemId(10).
        card.append_text_item(ItemId(20), "第二段结论。");
        assert_eq!(
            card.block_kinds(),
            vec!["trace", "text", "subagent", "approval", "text"]
        );
        let segs = card.text_segments();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].text(), "第一段结论。");
        assert_eq!(segs[1].text(), "第二段结论。");

        card.finalize(TurnStatus::Completed, Some("model-x"), None);

        // 3. Respect manual toggle on TraceGroup (user expands/toggles -> TextDelta/finalize must NOT collapse).
        let manual_card = chat::cards::AssistantTurnCard::new(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            false,
            560.0,
            Rc::new(|_| {}),
            Rc::new(|_, _| {}),
        );
        manual_card.append_thought(ItemId(1), "思考一");
        manual_card.upsert_tool(&ToolUpdate {
            turn: TurnId(2),
            item: ItemId(2),
            kind: Some("command".into()),
            title: Some("ls".into()),
            status: Some("completed".into()),
            structured_content: Vec::new(),
            content: Vec::new(),
            subagent: None,
        });
        let manual_trace = manual_card.trace_groups()[0].clone();
        // User collapses then re-expands manually -> user_toggled == true, expanded == true.
        manual_trace.toggle_button().emit_clicked();
        assert!(!manual_trace.is_expanded());
        manual_trace.toggle_button().emit_clicked();
        assert!(manual_trace.is_expanded());
        manual_card.append_text_item(ItemId(30), "正文到达后保持手动展开");
        manual_card.finalize(TurnStatus::Completed, None, None);
        assert!(
            manual_trace.is_expanded(),
            "manual TraceGroup toggle must be respected on text arrival and finalize"
        );
        manual_card.teardown();

        // 4. Transcript v1 compatibility: interleaved round-trip preserves exact block order & subagent,
        //    legacy flat JSON loads cleanly, and truncated: true shows top notice banner.
        let snap = card.snapshot();
        let encoded = serialize_transcript(&[TranscriptEntry::Assistant(Box::new(snap))]);
        let decoded = deserialize_transcript(&encoded);
        assert_eq!(decoded.len(), 1);
        let TranscriptEntry::Assistant(restored_item) = &decoded[0] else {
            panic!("expected assistant transcript entry");
        };
        assert_eq!(restored_item.blocks.len(), 6);
        assert!(matches!(
            restored_item.blocks[0],
            TranscriptBlock::Thought { .. }
        ));
        assert!(matches!(
            &restored_item.blocks[1],
            TranscriptBlock::Tool(tool) if tool.subagent.is_none()
        ));
        assert!(matches!(
            &restored_item.blocks[2],
            TranscriptBlock::Text { text, .. } if text == "第一段结论。"
        ));
        assert!(matches!(
            &restored_item.blocks[3],
            TranscriptBlock::Tool(tool) if tool.subagent.is_some()
        ));
        assert!(matches!(
            restored_item.blocks[4],
            TranscriptBlock::Approval(_)
        ));
        assert!(matches!(
            &restored_item.blocks[5],
            TranscriptBlock::Text { text, .. } if text == "第二段结论。"
        ));
        let replayed_card = chat::cards::AssistantTurnCard::new(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            false,
            560.0,
            Rc::new(|_| {}),
            Rc::new(|_, _| {}),
        );
        replayed_card.populate_from_transcript(restored_item);
        assert_eq!(
            replayed_card.block_kinds(),
            vec!["trace", "text", "subagent", "approval", "text"]
        );
        replayed_card.teardown();
        card.teardown();

        let legacy_flat_truncated = r#"{
            "version": 1,
            "truncated": true,
            "entries": [
                {
                    "kind": "assistant",
                    "text": "旧版平铺正文",
                    "thoughts": ["旧版思考"],
                    "tools": [{"title": "old_tool", "kind": "command", "status": "completed", "output": "ok"}],
                    "approvals": [{"title": "old_cmd", "disposition": "allowed"}],
                    "status": "completed"
                }
            ]
        }"#;
        assert!(transcript_is_truncated(legacy_flat_truncated));
        let legacy_entries = deserialize_transcript(legacy_flat_truncated);
        assert_eq!(legacy_entries.len(), 1);

        // 5. ChatSessionView: PlanUpdated checklist bar (with redaction & empty hide), truncated banner,
        //    and ReplayedEntry.subagent rendering.
        let view = chat::ChatSessionView::new(
            &worker,
            "sess-plan-subagent".into(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            chat::ChatSessionCallbacks::noop(),
        );
        assert!(!view.truncated_strip_visible());
        assert!(view.restore_from_transcript_json(legacy_flat_truncated));
        assert!(view.truncated_strip_visible());

        assert!(!view.plan_bar().is_visible());
        view.apply_event(HostSessionEvent::Agent(AgentEvent::PlanUpdated {
            turn: TurnId(5),
            explanation: Some("验证令牌 Authorization: Bearer secret-plan-token".into()),
            entries: vec![
                PlanEntry {
                    content: "步骤一：完成检查".into(),
                    status: PlanEntryStatus::Completed,
                },
                PlanEntry {
                    content: "步骤二：核对 api_key=sk-supersecret123".into(),
                    status: PlanEntryStatus::InProgress,
                },
                PlanEntry {
                    content: "步骤三：跳过旧项".into(),
                    status: PlanEntryStatus::Skipped,
                },
            ],
        }));
        assert!(view.plan_bar().is_visible());
        assert_eq!(view.plan_bar().count_text(), "1/3");
        assert_eq!(view.plan_bar().step_count(), 3);
        assert!(
            !view
                .plan_bar()
                .explanation_text()
                .contains("secret-plan-token")
        );
        assert!(
            view.plan_bar()
                .step_texts()
                .iter()
                .all(|text| !text.contains("sk-supersecret123"))
        );
        assert!(view.plan_bar().current_step_text().contains("步骤二"));
        assert!(!view.plan_bar().is_expanded());
        view.plan_bar().toggle_button().emit_clicked();
        assert!(view.plan_bar().is_expanded());

        // Empty plan hides bar.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::PlanUpdated {
            turn: TurnId(5),
            explanation: None,
            entries: Vec::new(),
        }));
        assert!(!view.plan_bar().is_visible());

        // Live ToolUpdate.subagent redacts credentials before displaying.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::ToolUpdated(
            ToolUpdate {
                turn: TurnId(6),
                item: ItemId(99),
                kind: Some("other".into()),
                title: Some("invoke_subagent".into()),
                status: Some("running".into()),
                structured_content: Vec::new(),
                content: vec!["Bearer subagent-leak-token".into()],
                subagent: Some(SubagentInfo {
                    action: "invoke_subagent".into(),
                    role: Some("Explorer".into()),
                    agent_type: Some("research".into()),
                    agent_id: None,
                    prompt: Some("inspect password=my-secret-pass".into()),
                    agent_status: Some("running".into()),
                }),
            },
        )));
        let live_card = view.turn_card(TurnId(6)).expect("live turn card");
        let live_sub = live_card.subagent_cards();
        assert_eq!(live_sub.len(), 1);
        assert!(!live_sub[0].prompt_text().contains("my-secret-pass"));
        assert!(!live_sub[0].output_text().contains("subagent-leak-token"));
        view.teardown();

        // ReplayedEntry.subagent renders standalone SubagentCard on replay.
        let replay_view = chat::ChatSessionView::new(
            &worker,
            "sess-replay-sub".into(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            chat::ChatSessionCallbacks::noop(),
        );
        assert!(replay_view.apply_acp_replay(&[ReplayedEntry {
            kind: ReplayedEntryKind::Tool,
            id: "sub-replay-1".into(),
            text: None,
            tool_kind: Some("other".into()),
            title: Some("invoke_subagent".into()),
            status: Some("completed".into()),
            content: vec!["replay result".into()],
            subagent: Some(SubagentInfo {
                action: "invoke_subagent".into(),
                role: Some("Verifier".into()),
                agent_type: Some("research".into()),
                agent_id: Some("agent-7".into()),
                prompt: Some("verify token=secret-replay-val".into()),
                agent_status: Some("completed".into()),
            }),
        },]));
        let restored = replay_view.restored_cards();
        assert_eq!(restored.len(), 1);
        let replayed_subs = restored[0].subagent_cards();
        assert_eq!(replayed_subs.len(), 1);
        assert_eq!(replayed_subs[0].title_text(), "Verifier");
        assert!(!replayed_subs[0].prompt_text().contains("secret-replay-val"));
        replay_view.teardown();
    });
}

#[test]
fn xvfb_sticky_bottom_error_detail_dispatched_retry_guard_and_clipboard_paste() {
    use anulus_core::{
        HostSessionEvent,
        agent::{AgentEvent, ErrorCode, ExitOutcome, RuntimeError},
    };
    use std::os::unix::fs::PermissionsExt;

    // 1. TimelineBottomTracking state machine: growth & collapse keep sticky, scroll-up disengages, bottom/force re-engages.
    let mut tracker = chat::session_view::TimelineBottomTracking::default();
    assert!(tracker.is_sticky());
    tracker.on_programmatic_scroll(600.0, 1000.0);
    // Streaming grows upper from 1000 -> 1400 while val stays 600: must remain sticky!
    tracker.on_value_changed(600.0, 400.0, 1400.0);
    assert!(tracker.is_sticky());
    tracker.on_programmatic_scroll(1000.0, 1400.0);
    // Collapsing a TraceGroup shrinks upper from 1400 -> 1100 and clamps val to 700 (700 + 400 == 1100): must remain sticky!
    tracker.on_value_changed(700.0, 400.0, 1100.0);
    assert!(tracker.is_sticky());
    // User actively scrolls upward from 700 -> 200 away from bottom: disengages sticky!
    tracker.on_value_changed(200.0, 400.0, 1100.0);
    assert!(!tracker.is_sticky());
    // User scrolls back to bottom: re-engages sticky!
    tracker.on_value_changed(700.0, 400.0, 1100.0);
    assert!(tracker.is_sticky());
    tracker.on_value_changed(100.0, 400.0, 1100.0);
    assert!(!tracker.is_sticky());
    tracker.on_force_bottom();
    assert!(tracker.is_sticky());

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let worker = worker::Worker::new();

        // 2. Inline sanitized detail in error banner + tooltip + dispatched subsession retry guard.
        let dispatched_view = chat::ChatSessionView::new_with_init(
            &worker,
            chat::ChatSessionInit {
                session_id: "sess-job-child".into(),
                engine: "primary".into(),
                cwd: dir.path().to_path_buf(),
                home: dir.path().to_path_buf(),
                job_id: Some("job-99".into()),
                requested_model: None,
                is_resumed: false,
                ui_prefs: Rc::new(prefs::UiPrefsStore::in_memory()),
            },
            chat::ChatSessionCallbacks::noop(),
        );
        let detailed_err = RuntimeError::new(ErrorCode::TransportClosed, "turn")
            .with_detail("Upstream 429 quota exceeded: Bearer sk-secret-token-xyz");
        dispatched_view.apply_event(HostSessionEvent::Agent(AgentEvent::Error(detailed_err)));
        assert!(dispatched_view.error_banner_visible());
        let banner_text = dispatched_view.error_banner_text();
        assert!(
            banner_text.contains("Upstream 429 quota exceeded"),
            "error banner should surface compact inline detail: {banner_text}"
        );
        assert!(
            !banner_text.contains("sk-secret-token-xyz"),
            "error banner leaked credential: {banner_text}"
        );
        assert!(dispatched_view.error_banner_tooltip().is_some_and(|tip| {
            tip.contains("Upstream 429") && !tip.contains("sk-secret-token-xyz")
        }));
        // Dispatched job sessions MUST NOT expose Retry Connect in error banner or exited bar!
        assert!(!dispatched_view.retry_banner_button().is_visible());
        dispatched_view.apply_event(HostSessionEvent::Agent(AgentEvent::Exited(ExitOutcome {
            code: Some(1),
            signal: None,
            requested: false,
            group_reaped: true,
        })));
        assert!(dispatched_view.exited_bar_visible());
        assert!(!dispatched_view.retry_exited_button().is_visible());
        assert!(!dispatched_view.resume_button_visible());
        dispatched_view.teardown();

        // Manual session abnormal exit retains Retry Connect.
        let manual_view = chat::ChatSessionView::new(
            &worker,
            "sess-manual-exit".into(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            chat::ChatSessionCallbacks::noop(),
        );
        manual_view.apply_event(HostSessionEvent::Agent(AgentEvent::Exited(ExitOutcome {
            code: Some(1),
            signal: None,
            requested: false,
            group_reaped: true,
        })));
        assert!(manual_view.exited_bar_visible());
        assert!(manual_view.retry_exited_button().is_visible());
        manual_view.teardown();

        // 3. ChatComposer clipboard paste: FileList, Texture (0o600 PNG), and plain text passthrough.
        let composer = chat::composer::ChatComposer::new(chat::composer::ComposerCallbacks::basic(
            Rc::new(|_| {}),
            Rc::new(|| {}),
        ));
        let win = gtk4::Window::builder()
            .default_width(600)
            .default_height(200)
            .child(&composer.widget)
            .build();
        win.present();
        pump_gtk_for(std::time::Duration::from_millis(30));

        // 3a. Texture saved to private temp dir (0o700 dir, 0o600 PNG file) & path quoted into composer.
        let pixels = glib::Bytes::from_owned(vec![255u8; 4 * 2 * 2]);
        let texture =
            gtk4::gdk::MemoryTexture::new(2, 2, gtk4::gdk::MemoryFormat::R8g8b8a8, &pixels, 8);
        let pasted_path = composer
            .insert_pasted_texture(texture.upcast_ref(), dir.path())
            .expect("save pasted texture");
        assert!(pasted_path.is_file());
        let file_mode = std::fs::metadata(&pasted_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600, "pasted PNG must be 0o600");
        let parent_mode = std::fs::metadata(pasted_path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(parent_mode, 0o700, "pasted image dir must be 0o700");
        assert!(composer.text().contains(pasted_path.to_str().unwrap()));

        // 3b. Clipboard FileList paste inserts shell-quoted path.
        composer.input_view.buffer().set_text("");
        let clipboard = composer.input_view.clipboard();
        let files = gtk4::gdk::FileList::from_array(&[gio::File::for_path("/tmp/clip ' file.md")]);
        clipboard.set(&files);
        assert!(composer.paste_from_clipboard(&clipboard));
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            !composer.text().is_empty()
        });
        assert_eq!(
            shell_words::split(&composer.text()).unwrap(),
            ["/tmp/clip ' file.md"]
        );

        // 3c. Plain text clipboard returns false so native GTK paste handles text without regression.
        clipboard.set_text("普通粘贴文本");
        assert!(!composer.paste_from_clipboard(&clipboard));

        win.close();
    });
}

#[test]
fn xvfb_truncated_transcript_dedup_merges_offset_backlog_without_duplicates() {
    use anulus_core::{
        HostSessionEvent, TurnOrigin,
        agent::{
            AgentEvent, ApprovalDisposition, ApprovalId, ApprovalOption, ApprovalOptionKind,
            ApprovalRequest, ItemId, ModelId, PlanEntry, PlanEntryStatus, TurnId, TurnStatus,
        },
    };
    use chat::transcript::{TranscriptEntry, deserialize_transcript};

    let make_truncated_t2_json = || {
        serde_json::json!({
            "version": 1,
            "truncated": true,
            "entries": [
                { "kind": "user", "text": "问题 T2" },
                {
                    "kind": "assistant",
                    "text": "回答 T2",
                    "thoughts": [],
                    "tools": [],
                    "approvals": [{ "title": "cmd-t2", "disposition": "allowed" }],
                    "status": "completed",
                    "model": "m1"
                }
            ]
        })
        .to_string()
    };

    let make_t1_t2_events = || {
        vec![
            HostSessionEvent::TurnSubmitted {
                turn: TurnId(1),
                text: "问题 T1".into(),
                origin: TurnOrigin::User,
            },
            HostSessionEvent::Agent(AgentEvent::TurnStarted { turn: TurnId(1) }),
            HostSessionEvent::Agent(AgentEvent::PlanUpdated {
                turn: TurnId(1),
                explanation: Some("已裁剪回合的旧步骤".into()),
                entries: vec![PlanEntry {
                    content: "旧计划步骤".into(),
                    status: PlanEntryStatus::Completed,
                }],
            }),
            HostSessionEvent::Agent(AgentEvent::ApprovalRequested(ApprovalRequest {
                id: ApprovalId(101),
                turn: TurnId(1),
                item: None,
                title: Some("cmd-t1".into()),
                options: vec![ApprovalOption {
                    kind: ApprovalOptionKind::AllowOnce,
                    label: "Allow".into(),
                }],
            })),
            HostSessionEvent::Agent(AgentEvent::ApprovalResolved {
                id: ApprovalId(101),
                disposition: ApprovalDisposition::Allowed,
            }),
            HostSessionEvent::Agent(AgentEvent::TextDelta {
                turn: TurnId(1),
                item: ItemId(1),
                text: "回答 T1".into(),
            }),
            HostSessionEvent::Agent(AgentEvent::TurnFinished {
                turn: TurnId(1),
                status: TurnStatus::Completed,
                usage: None,
                resolved_model: Some(ModelId("m1".into())),
            }),
            HostSessionEvent::TurnSubmitted {
                turn: TurnId(2),
                text: "问题 T2".into(),
                origin: TurnOrigin::User,
            },
            HostSessionEvent::Agent(AgentEvent::TurnStarted { turn: TurnId(2) }),
            HostSessionEvent::Agent(AgentEvent::ApprovalRequested(ApprovalRequest {
                id: ApprovalId(102),
                turn: TurnId(2),
                item: None,
                title: Some("cmd-t2".into()),
                options: vec![ApprovalOption {
                    kind: ApprovalOptionKind::AllowOnce,
                    label: "Allow".into(),
                }],
            })),
            HostSessionEvent::Agent(AgentEvent::ApprovalResolved {
                id: ApprovalId(102),
                disposition: ApprovalDisposition::Allowed,
            }),
            HostSessionEvent::Agent(AgentEvent::TextDelta {
                turn: TurnId(2),
                item: ItemId(2),
                text: "回答 T2".into(),
            }),
            HostSessionEvent::Agent(AgentEvent::TurnFinished {
                turn: TurnId(2),
                status: TurnStatus::Completed,
                usage: None,
                resolved_model: Some(ModelId("m1".into())),
            }),
        ]
    };

    run_on_test_gtk(move || {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let worker = worker::Worker::new();

        // 1. Truncated [T2] merged with backlog [T1, T2]: T2 strictly once, T1 never appended.
        let view_t1_t2 = chat::ChatSessionView::new(
            &worker,
            "sess-trunc-t1-t2".into(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            chat::ChatSessionCallbacks::noop(),
        );
        assert!(view_t1_t2.restore_from_transcript_json(&make_truncated_t2_json()));
        assert!(view_t1_t2.truncated_strip_visible());
        view_t1_t2.apply_initial_events(make_t1_t2_events());

        assert_eq!(view_t1_t2.user_bubble_count(), 1);
        assert_eq!(view_t1_t2.restored_card_count(), 1);
        assert!(view_t1_t2.turn_card(TurnId(1)).is_none());
        assert!(view_t1_t2.turn_card(TurnId(2)).is_none());
        assert!(!view_t1_t2.plan_bar().is_visible());

        let snap_12 = deserialize_transcript(&view_t1_t2.transcript_json_snapshot());
        assert_eq!(
            snap_12.len(),
            2,
            "expected strictly [User(T2), Assistant(T2)]: {snap_12:?}"
        );
        assert!(matches!(&snap_12[0], TranscriptEntry::User { text } if text == "问题 T2"));
        assert!(
            matches!(&snap_12[1], TranscriptEntry::Assistant(a) if a.text == "回答 T2"),
            "unexpected assistant entry: {:?}",
            snap_12[1]
        );
        view_t1_t2.teardown();

        // 2. Truncated [T2] merged with backlog [T1, T2, T3]: T1 skipped, T2 once, T3 once after T2.
        let view_t1_t2_t3 = chat::ChatSessionView::new(
            &worker,
            "sess-trunc-t1-t2-t3".into(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            chat::ChatSessionCallbacks::noop(),
        );
        assert!(view_t1_t2_t3.restore_from_transcript_json(&make_truncated_t2_json()));
        let mut events_123 = make_t1_t2_events();
        events_123.extend([
            HostSessionEvent::TurnSubmitted {
                turn: TurnId(3),
                text: "问题 T3".into(),
                origin: TurnOrigin::User,
            },
            HostSessionEvent::Agent(AgentEvent::TurnStarted { turn: TurnId(3) }),
            HostSessionEvent::Agent(AgentEvent::TextDelta {
                turn: TurnId(3),
                item: ItemId(3),
                text: "回答 T3".into(),
            }),
            HostSessionEvent::Agent(AgentEvent::TurnFinished {
                turn: TurnId(3),
                status: TurnStatus::Completed,
                usage: None,
                resolved_model: Some(ModelId("m1".into())),
            }),
        ]);
        view_t1_t2_t3.apply_initial_events(events_123);

        assert_eq!(view_t1_t2_t3.user_bubble_count(), 2);
        assert_eq!(view_t1_t2_t3.restored_card_count(), 1);
        assert!(view_t1_t2_t3.turn_card(TurnId(1)).is_none());
        assert!(view_t1_t2_t3.turn_card(TurnId(2)).is_none());
        assert!(view_t1_t2_t3.turn_card(TurnId(3)).is_some());

        let snap_123 = deserialize_transcript(&view_t1_t2_t3.transcript_json_snapshot());
        assert_eq!(
            snap_123.len(),
            4,
            "expected strictly [User(T2), Assistant(T2), User(T3), Assistant(T3)]: {snap_123:?}"
        );
        assert!(matches!(&snap_123[0], TranscriptEntry::User { text } if text == "问题 T2"));
        assert!(matches!(&snap_123[1], TranscriptEntry::Assistant(a) if a.text == "回答 T2"));
        assert!(matches!(&snap_123[2], TranscriptEntry::User { text } if text == "问题 T3"));
        assert!(matches!(&snap_123[3], TranscriptEntry::Assistant(a) if a.text == "回答 T3"));
        view_t1_t2_t3.teardown();

        // 3. Repeated prompt text aligns against the latest offset in backlog so T2 is not duplicated.
        let view_repeat = chat::ChatSessionView::new(
            &worker,
            "sess-trunc-repeat".into(),
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            chat::ChatSessionCallbacks::noop(),
        );
        let repeat_json = serde_json::json!({
            "version": 1,
            "truncated": true,
            "entries": [
                { "kind": "user", "text": "重复提问" },
                {
                    "kind": "assistant",
                    "text": "第二次回复",
                    "thoughts": [],
                    "tools": [],
                    "approvals": [],
                    "status": "completed"
                }
            ]
        })
        .to_string();
        assert!(view_repeat.restore_from_transcript_json(&repeat_json));
        view_repeat.apply_initial_events(vec![
            HostSessionEvent::TurnSubmitted {
                turn: TurnId(1),
                text: "重复提问".into(),
                origin: TurnOrigin::User,
            },
            HostSessionEvent::Agent(AgentEvent::TextDelta {
                turn: TurnId(1),
                item: ItemId(1),
                text: "第一次回复".into(),
            }),
            HostSessionEvent::Agent(AgentEvent::TurnFinished {
                turn: TurnId(1),
                status: TurnStatus::Completed,
                usage: None,
                resolved_model: None,
            }),
            HostSessionEvent::TurnSubmitted {
                turn: TurnId(2),
                text: "重复提问".into(),
                origin: TurnOrigin::User,
            },
            HostSessionEvent::Agent(AgentEvent::TextDelta {
                turn: TurnId(2),
                item: ItemId(2),
                text: "第二次回复".into(),
            }),
            HostSessionEvent::Agent(AgentEvent::TurnFinished {
                turn: TurnId(2),
                status: TurnStatus::Completed,
                usage: None,
                resolved_model: None,
            }),
        ]);
        assert_eq!(view_repeat.user_bubble_count(), 1);
        assert_eq!(view_repeat.restored_card_count(), 1);
        assert!(view_repeat.turn_card(TurnId(1)).is_none());
        assert!(view_repeat.turn_card(TurnId(2)).is_none());
        view_repeat.teardown();
    });
}

#[test]
fn xvfb_resumed_history_session_preserves_explicit_model_over_engine_prefs() {
    use anulus_core::{
        AccessMode, HistorySessionStatus, ProtocolKind, ProtocolSessionOverview, Role,
        SessionOverview,
        agent::{PermissionMode, SessionControls, SessionState},
        orchestrator::{HostOptions, SessionRequest},
        routing::StackCandidate,
    };
    use std::cell::Cell;

    // Verify helper preserves active selected model > observed model > requested model.
    let mut overview_sample = SessionOverview {
        session_id: "sess-model-helper".into(),
        label: None,
        title: None,
        brief_version: None,
        role: Role::L2Interactive,
        workspace: "studio".into(),
        cwd: PathBuf::from("/tmp"),
        engine: "acp-history-mock".into(),
        model: Some("observed-m".into()),
        requested_model: Some("requested-m".into()),
        job_id: None,
        task_id: None,
        governance_workspace: None,
        parent_session_id: None,
        parent_job_id: None,
        handoff_origin: None,
        batch_id: None,
        waiting_reply: false,
        protocol: ProtocolSessionOverview {
            protocol: ProtocolKind::Acp,
            state: SessionState::Ready,
            pending_approvals: Vec::new(),
            pending_inbox_count: 0,
            queued_user_turns: Vec::new(),
            permission_mode: PermissionMode::Interactive,
            access_mode: AccessMode::Write,
            permission_locked: false,
            can_switch_permission_live: true,
            controls: SessionControls {
                current_model_id: Some("live-selected-m".into()),
                ..SessionControls::default()
            },
            active_turn: None,
            capabilities: None,
            engine_session_id: None,
            exit: None,
        },
    };
    assert_eq!(
        window::resolve_session_model_override(&overview_sample).as_deref(),
        Some("live-selected-m")
    );
    overview_sample.protocol.controls.current_model_id = None;
    assert_eq!(
        window::resolve_session_model_override(&overview_sample).as_deref(),
        Some("observed-m")
    );
    overview_sample.model = None;
    assert_eq!(
        window::resolve_session_model_override(&overview_sample).as_deref(),
        Some("requested-m")
    );

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1_dir = root.join("l1");
        let l2_dir = root.join("l2");
        let data_dir = root.join("data");
        for folder in [&home, &l1_dir, &l2_dir, &data_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();

        // Pure /bin/sh ACP mock supporting session/load.
        // Intentionally starts `session/load` on `sample-pro` so only an explicit
        // `model_override` passed by `activate_history_entry` switches it back to `sample-v2`.
        let mock_sh = root.join("mock-acp-history.sh");
        std::fs::write(
            &mock_sh,
            r#"#!/bin/sh
model="sample-v2"
thought="medium"
while IFS= read -r line; do
  rest=${line#*\"id\":}
  id=${rest%%,*}
  id=${id%%\}*}
  case "$line" in
    *\"method\":\"initialize\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}\n' "$id"
      ;;
    *\"method\":\"session/new\"*)
      model="sample-v2"
      thought="medium"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sh-hist-1","models":{"currentModelId":"%s"},"configOptions":[{"id":"model","category":"model","currentValue":"%s","options":[{"value":"sample-v2","name":"sample-v2"},{"value":"sample-pro","name":"sample-pro"}]},{"id":"thought_level","category":"thought_level","currentValue":"%s","options":[{"value":"low","name":"low"},{"value":"medium","name":"medium"},{"value":"high","name":"high"}]}]}}\n' "$id" "$model" "$model" "$thought"
      ;;
    *\"method\":\"session/load\"*)
      model="sample-pro"
      thought="medium"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"models":{"currentModelId":"%s"},"configOptions":[{"id":"model","category":"model","currentValue":"%s","options":[{"value":"sample-v2","name":"sample-v2"},{"value":"sample-pro","name":"sample-pro"}]},{"id":"thought_level","category":"thought_level","currentValue":"%s","options":[{"value":"low","name":"low"},{"value":"medium","name":"medium"},{"value":"high","name":"high"}]}]}}\n' "$id" "$model" "$model" "$thought"
      ;;
    *\"method\":\"session/set_config_option\"*)
      case "$line" in
        *\"sample-pro\"*) model="sample-pro" ;;
        *\"sample-v2\"*) model="sample-v2" ;;
      esac
      case "$line" in
        *\"high\"*) thought="high" ;;
        *\"low\"*) thought="low" ;;
        *\"medium\"*) thought="medium" ;;
      esac
      printf '{"jsonrpc":"2.0","id":%s,"result":{"configOptions":[{"id":"model","category":"model","currentValue":"%s","options":[{"value":"sample-v2","name":"sample-v2"},{"value":"sample-pro","name":"sample-pro"}]},{"id":"thought_level","category":"thought_level","currentValue":"%s","options":[{"value":"low","name":"low"},{"value":"medium","name":"medium"},{"value":"high","name":"high"}]}]}}\n' "$id" "$model" "$thought"
      ;;
    *\"method\":\"session/close\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      exit 0
      ;;
  esac
done
"#,
        )
        .unwrap();

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[engines.acp-history-mock]
program = "/bin/sh"
protocol = "acp"
protocol_args = [{mock_sh:?}]

[profiles]
general = [{{ engine = "acp-history-mock" }}]
"#
            ),
        )
        .unwrap();

        // Pre-seed isolated ui-prefs.json remembering `sample-pro / high` for `acp-history-mock`.
        let prefs_path = root.join("isolated-ui-prefs.json");
        let isolated_prefs = Rc::new(prefs::UiPrefsStore::open_path(Some(prefs_path.clone())));
        isolated_prefs.save_engine_model("acp-history-mock", "sample-pro", Some("high"), false);

        // Phase 1: Launch manual session with explicit model `sample-v2`, persist history, then stop host.
        let cfg1 = anulus_core::Config::load(&config_path, &home).unwrap();
        let host1 = std::sync::Arc::new(
            anulus_core::AnulusHost::new(
                cfg1,
                HostOptions::new(
                    "history-model-host",
                    PathBuf::from("/usr/bin/false"),
                    repo_root.join("workflow/skills"),
                )
                .with_data_dir(data_dir.clone()),
            )
            .unwrap(),
        );
        let mut explicit_req = SessionRequest::new(Role::L2Interactive, "studio", "general");
        explicit_req.model_override = Some("sample-v2".into());
        explicit_req.stack_override.push(StackCandidate {
            engine: "acp-history-mock".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let saved_sid = host1.open_session(explicit_req).unwrap();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            host1.overview_status().ok().is_some_and(|ov| {
                ov.sessions.iter().any(|s| {
                    s.session_id == saved_sid
                        && s.protocol.state == SessionState::Ready
                        && s.model.as_deref() == Some("sample-v2")
                })
            })
        });
        host1.kill_session(&saved_sid).unwrap();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            host1
                .list_session_history(Some("studio"))
                .ok()
                .is_some_and(|entries| {
                    entries.into_iter().any(|entry| {
                        entry.session_id == saved_sid
                            && entry.status != HistorySessionStatus::Running
                            && entry.model.as_deref() == Some("sample-v2")
                            && entry.external_session_id.as_deref() == Some("sh-hist-1")
                    })
                })
        });
        drop(host1);

        // Phase 2: Simulate restart with fresh host + Window carrying seeded engine prefs `sample-pro / high`.
        let cfg2 = anulus_core::Config::load(&config_path, &home).unwrap();
        let host2 = std::sync::Arc::new(
            anulus_core::AnulusHost::new(
                cfg2,
                HostOptions::new(
                    "history-model-host",
                    PathBuf::from("/usr/bin/false"),
                    repo_root.join("workflow/skills"),
                )
                .with_data_dir(data_dir.clone()),
            )
            .unwrap(),
        );
        let history_entry = host2
            .list_session_history(Some("studio"))
            .unwrap()
            .into_iter()
            .find(|entry| entry.session_id == saved_sid)
            .expect("persisted history entry after restart");
        assert_eq!(history_entry.model.as_deref(), Some("sample-v2"));

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestHistoryModelPreserve")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path.clone(),
                home: home.clone(),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });
        window
            .ui_prefs
            .save_engine_model("acp-history-mock", "sample-pro", Some("high"), false);

        let attached_win = Rc::new(Cell::new(false));
        window.worker.call(
            {
                let host = host2.clone();
                move |state| {
                    state.host = Some(host);
                }
            },
            {
                let attached_win = attached_win.clone();
                move |()| attached_win.set(true)
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            attached_win.get()
        });

        window.test_activate_history_entry(history_entry);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            window
                .test_stage()
                .test_session_view(&saved_sid)
                .is_some_and(|v| v.test_session_state() == SessionState::Ready)
                && host2
                    .session_controls(&saved_sid)
                    .is_some_and(|c| !c.models.is_empty())
        });
        // Pump long enough for any post-Ready control restore round-trip to settle.
        pump_gtk_for(std::time::Duration::from_millis(240));

        let resumed_view = window
            .test_stage()
            .test_session_view(&saved_sid)
            .expect("resumed session view");
        assert_eq!(
            resumed_view.composer().model_label_text(),
            "sample-v2",
            "resumed history session must preserve its explicit model sample-v2"
        );
        assert_eq!(
            host2
                .session_controls(&saved_sid)
                .and_then(|c| c.current_model_id)
                .as_deref(),
            Some("sample-v2"),
            "host controls must stay on sample-v2 instead of being overwritten by sample-pro"
        );

        // Phase 3: Fresh manual session WITHOUT explicit model on same engine still restores `sample-pro / high`.
        let reloaded_prefs = Rc::new(prefs::UiPrefsStore::open_path(Some(prefs_path)));
        let mut fresh_req = SessionRequest::new(Role::L2Interactive, "studio", "general");
        fresh_req.stack_override.push(StackCandidate {
            engine: "acp-history-mock".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let fresh_sid = host2.open_session(fresh_req).unwrap();

        let worker = worker::Worker::new();
        let attached = Rc::new(Cell::new(false));
        worker.call(
            {
                let host = host2.clone();
                move |state| {
                    state.host = Some(host);
                }
            },
            {
                let attached = attached.clone();
                move |()| attached.set(true)
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            attached.get()
        });

        let fresh_view = chat::ChatSessionView::new_with_init(
            &worker,
            chat::ChatSessionInit {
                session_id: fresh_sid.clone(),
                engine: "acp-history-mock".into(),
                cwd: l2_dir.clone(),
                home: home.clone(),
                job_id: None,
                requested_model: None,
                is_resumed: false,
                ui_prefs: reloaded_prefs.clone(),
            },
            chat::ChatSessionCallbacks::noop(),
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            fresh_view.composer().model_label_text() == "sample-pro"
                && fresh_view.composer().thought_label_text() == "high"
        });

        // Also verify a resumed view without explicit requested_model still guards against engine model override.
        let mut legacy_req = SessionRequest::new(Role::L2Interactive, "studio", "general");
        legacy_req.stack_override.push(StackCandidate {
            engine: "acp-history-mock".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let legacy_sid = host2.open_session(legacy_req).unwrap();
        let legacy_resumed_view = chat::ChatSessionView::new_with_init(
            &worker,
            chat::ChatSessionInit {
                session_id: legacy_sid.clone(),
                engine: "acp-history-mock".into(),
                cwd: l2_dir,
                home,
                job_id: None,
                requested_model: None,
                is_resumed: true,
                ui_prefs: reloaded_prefs,
            },
            chat::ChatSessionCallbacks::noop(),
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            legacy_resumed_view.test_session_state() == SessionState::Ready
                && legacy_resumed_view.composer().model_label_text() == "sample-v2"
        });
        pump_gtk_for(std::time::Duration::from_millis(220));
        assert_eq!(
            legacy_resumed_view.composer().model_label_text(),
            "sample-v2",
            "is_resumed view must not have its own model overwritten by engine default preference"
        );

        fresh_view.teardown();
        legacy_resumed_view.teardown();
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        let win_cleared = Rc::new(Cell::new(false));
        window.worker.call(|state| state.clear_host(), {
            let win_cleared = win_cleared.clone();
            move |()| win_cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get() && win_cleared.get()
        });
        drop(host2);
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn xvfb_acp_replay_redacts_subagent_and_content_credentials_consistently() {
    use anulus_core::{
        Role,
        agent::{ReplayedEntry, ReplayedEntryKind, SubagentInfo},
        orchestrator::{HostOptions, SessionRequest},
        routing::StackCandidate,
    };
    use std::cell::Cell;

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1_dir = root.join("l1");
        let l2_dir = root.join("l2");
        let data_dir = root.join("data");
        for folder in [&home, &l1_dir, &l2_dir, &data_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "sleep 30"]
protocol_env = { KNOWN_ENGINE_SECRET = "cfg-known-literal-secret-9988" }

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        let cfg = anulus_core::Config::load(&config_path, &home).unwrap();
        let host = std::sync::Arc::new(
            anulus_core::AnulusHost::new(
                cfg,
                HostOptions::new(
                    "replay-redact-host",
                    PathBuf::from("/usr/bin/false"),
                    repo_root.join("workflow/skills"),
                )
                .with_data_dir(data_dir.clone()),
            )
            .unwrap(),
        );
        let mut req = SessionRequest::new(Role::L2Interactive, "studio", "general");
        req.stack_override.push(StackCandidate {
            engine: "primary".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let sid = host.open_session(req).unwrap();

        let worker = worker::Worker::new();
        let attached = Rc::new(Cell::new(false));
        worker.call(
            {
                let host = host.clone();
                move |state| {
                    state.host = Some(host);
                }
            },
            {
                let attached = attached.clone();
                move |()| attached.set(true)
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            attached.get()
        });
        assert!(
            worker.output_filter().is_some(),
            "worker must bind a real RuntimeOutputFilter from AnulusHost"
        );

        let view = chat::ChatSessionView::new(
            &worker,
            sid.clone(),
            l2_dir,
            home,
            chat::ChatSessionCallbacks::noop(),
        );

        let bearer_tok = "synthetic-bearer-tok-7f39a1";
        let api_key_tok = "sk-synthetic-apikey-8821c4";
        let url_secret = "synthetic-url-pass-5519";
        let known_literal = "cfg-known-literal-secret-9988";

        let replayed = vec![
            ReplayedEntry {
                kind: ReplayedEntryKind::Tool,
                id: "sub-replay-cred-1".into(),
                text: None,
                tool_kind: Some("other".into()),
                title: Some(format!("invoke_subagent api_key={api_key_tok}")),
                status: Some("completed".into()),
                content: vec![format!(
                    "Authorization: Bearer {bearer_tok}; api_key={api_key_tok}; endpoint https://svc:{url_secret}@example.com/hook; known {known_literal}"
                )],
                subagent: Some(SubagentInfo {
                    action: "invoke_subagent".into(),
                    role: Some("Security Reviewer".into()),
                    agent_type: Some("research".into()),
                    agent_id: Some("agent-sec-1".into()),
                    prompt: Some(format!(
                        "check Authorization: Bearer {bearer_tok} and {known_literal}"
                    )),
                    agent_status: Some("completed".into()),
                }),
            },
            ReplayedEntry {
                kind: ReplayedEntryKind::AgentMessage,
                id: "msg-replay-plain-1".into(),
                text: Some(
                    "## 结论\n\n普通正文与 [文档链接](https://example.com/docs) 应保持原样。"
                        .into(),
                ),
                tool_kind: None,
                title: None,
                status: None,
                content: Vec::new(),
                subagent: None,
            },
        ];

        assert!(view.apply_acp_replay(&replayed));

        let restored = view.restored_cards();
        assert_eq!(restored.len(), 1);
        let subagents = restored[0].subagent_cards();
        assert_eq!(subagents.len(), 1);

        let prompt_rendered = subagents[0].prompt_text();
        let output_rendered = subagents[0].output_text();
        for leaked in [bearer_tok, api_key_tok, url_secret, known_literal] {
            assert!(
                !prompt_rendered.contains(leaked),
                "SubagentCard prompt leaked `{leaked}`: {prompt_rendered}"
            );
            assert!(
                !output_rendered.contains(leaked),
                "SubagentCard output leaked `{leaked}`: {output_rendered}"
            );
        }
        assert!(prompt_rendered.contains("[redacted]"), "{prompt_rendered}");
        assert!(output_rendered.contains("[redacted]"), "{output_rendered}");
        assert!(
            !prompt_rendered.contains("[redacted]]"),
            "{prompt_rendered}"
        );
        assert!(
            !output_rendered.contains("[redacted]]"),
            "{output_rendered}"
        );

        let snapshot_json = view.transcript_json_snapshot();
        for leaked in [bearer_tok, api_key_tok, url_secret, known_literal] {
            assert!(
                !snapshot_json.contains(leaked),
                "transcript snapshot leaked `{leaked}`: {snapshot_json}"
            );
        }
        assert!(snapshot_json.contains("[redacted]"), "{snapshot_json}");
        assert!(snapshot_json.contains("## 结论"), "{snapshot_json}");
        assert!(
            snapshot_json.contains("https://example.com/docs"),
            "{snapshot_json}"
        );

        let transcript_file = data_dir.join("sessions").join(&sid).join("transcript.json");
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            transcript_file.is_file()
        });
        let persisted = std::fs::read_to_string(&transcript_file).unwrap();
        for leaked in [bearer_tok, api_key_tok, url_secret, known_literal] {
            assert!(
                !persisted.contains(leaked),
                "persisted transcript.json leaked `{leaked}`: {persisted}"
            );
        }
        assert!(persisted.contains("[redacted]"), "{persisted}");

        view.teardown();
        let _ = host.kill_session(&sid);
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
    });
}

#[test]
fn timeline_bottom_tracking_disengages_on_cumulative_subpixel_scroll_up() {
    let mut tracker = chat::session_view::TimelineBottomTracking::default();
    let page = 400.0;
    let upper = 1000.0;
    tracker.on_programmatic_scroll(600.0, upper);
    assert!(tracker.is_sticky());

    // Smooth touchpad upward scroll: 100 x 0.5 px steps (total 50 px away from bottom).
    let mut val = 600.0;
    for step in 1..=100 {
        val -= 0.5;
        tracker.on_value_changed(val, page, upper);
        let distance_from_bottom = upper - (val + page);
        if distance_from_bottom <= 32.0 {
            assert!(
                tracker.is_sticky(),
                "step {step} ({distance_from_bottom}px) within threshold should remain sticky"
            );
        } else if distance_from_bottom >= 33.5 {
            assert!(
                !tracker.is_sticky(),
                "step {step} ({distance_from_bottom}px) beyond 32px threshold must disengage sticky"
            );
        }
    }
    assert!(
        !tracker.is_sticky(),
        "after 50px cumulative 0.5px upward scroll, sticky-bottom must be disengaged"
    );

    // Scrolling back to bottom re-engages sticky.
    tracker.on_value_changed(600.0, page, upper);
    assert!(tracker.is_sticky());

    // Content growth while val stays constant keeps sticky.
    tracker.on_value_changed(600.0, page, 1400.0);
    assert!(tracker.is_sticky());
    tracker.on_programmatic_scroll(1000.0, 1400.0);

    // Collapsing card shrinks upper and clamps val downward without falsely breaking sticky.
    tracker.on_value_changed(700.0, page, 1100.0);
    assert!(tracker.is_sticky());

    // Force-bottom after scrolling away stays sticky even if layout fires at old val before idle scroll.
    tracker.on_value_changed(200.0, page, 1100.0);
    assert!(!tracker.is_sticky());
    tracker.on_force_bottom();
    assert!(tracker.is_sticky());
    tracker.on_value_changed(200.0, page, 1200.0);
    assert!(tracker.is_sticky());
}

#[test]
fn xvfb_streaming_markdown_updates_visibly_inside_unclosed_code_fence() {
    use anulus_core::agent::{ItemId, TurnStatus};
    use std::time::{Duration, Instant};

    // Pure helper unit assertions covering backticks, tildes, lengths, and diagram downgrade.
    assert_eq!(
        chat::cards::streaming_markdown_source("说明\n\n```rust\nlet x = 1;\n"),
        "说明\n\n```rust\nlet x = 1;\n```"
    );
    assert_eq!(
        chat::cards::streaming_markdown_source("~~~~python\nprint(1)"),
        "~~~~python\nprint(1)\n~~~~"
    );
    assert_eq!(
        chat::cards::streaming_markdown_source("````md\n```rust\na\n```\n"),
        "````md\n```rust\na\n```\n````"
    );
    for diagram_lang in ["mermaid", "dot", "graphviz", "d2", "plantuml"] {
        let input = format!("图表：\n\n```{diagram_lang}\nA -> B\n");
        let preview = chat::cards::streaming_markdown_source(&input);
        assert_eq!(preview, "图表：\n\n```\nA -> B\n```");
    }
    let closed_mermaid = "图表：\n\n```mermaid\nflowchart LR\n  A --> B\n```\n";
    assert_eq!(
        chat::cards::streaming_markdown_source(closed_mermaid),
        closed_mermaid
    );

    fn collect_visible_mounted_label_texts(root: &gtk4::Widget, out: &mut Vec<String>) {
        if !root.is_visible() {
            return;
        }
        if let Some(label) = root.downcast_ref::<gtk4::Label>() {
            out.push(label.text().to_string());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            collect_visible_mounted_label_texts(&widget, out);
            child = widget.next_sibling();
        }
    }

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let card = chat::cards::AssistantTurnCard::new(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            false,
            560.0,
            Rc::new(|_| {}),
            Rc::new(|_, _| {}),
        );
        let win = gtk4::Window::builder()
            .default_width(640)
            .default_height(480)
            .child(&card.widget)
            .build();
        win.present();
        pump_gtk_for(Duration::from_millis(20));

        // 1. Stream opening paragraph and wait for first MarkdownSurface mount (which detaches stream_label).
        card.append_text_item(ItemId(1), "第一段说明内容。");
        let start_mount = Instant::now();
        while start_mount.elapsed() < Duration::from_millis(600) {
            pump_gtk_for(Duration::from_millis(20));
            if card.surface().is_some() {
                break;
            }
        }
        assert!(
            card.surface().is_some(),
            "initial MarkdownSurface did not mount"
        );
        assert!(
            card.stream_label().parent().is_none(),
            "stream_label is detached once MarkdownSurface mounts"
        );

        // 2. Append unclosed Rust code fence into the same segment; visible mounted tree MUST show `let x = 1;` within 500 ms.
        card.append_text_item(ItemId(1), "\n\n```rust\nlet x = 1;\n");
        let stream_start = Instant::now();
        let mut saw_x = false;
        while stream_start.elapsed() <= Duration::from_millis(500) {
            pump_gtk_for(Duration::from_millis(20));
            let mut texts = Vec::new();
            collect_visible_mounted_label_texts(card.widget.upcast_ref(), &mut texts);
            if texts.iter().any(|t| t.contains("let x = 1;")) {
                saw_x = true;
                break;
            }
        }
        assert!(
            saw_x,
            "unclosed code fence line `let x = 1;` must visibly render within 500 ms after MarkdownSurface mount"
        );
        assert_eq!(card.surface().unwrap().code_cards().len(), 1);

        // 3. Append closing lines + fence and finalize: full code renders with no stray closing fence artifact.
        card.append_text_item(ItemId(1), "let y = 2;\n```\n");
        card.finalize(TurnStatus::Completed, None, None);
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            let mut texts = Vec::new();
            collect_visible_mounted_label_texts(card.widget.upcast_ref(), &mut texts);
            texts.iter().any(|t| t.contains("let y = 2;"))
        });
        let final_surface = card.surface().expect("finalized surface");
        assert_eq!(final_surface.code_cards().len(), 1);
        let code_text = final_surface.code_cards()[0]
            .code_label()
            .text()
            .to_string();
        assert!(code_text.contains("let x = 1;"), "{code_text}");
        assert!(code_text.contains("let y = 2;"), "{code_text}");
        assert!(
            !code_text.contains("```"),
            "finalized code block must not contain stray fence markers: {code_text}"
        );

        // 4. Unclosed mermaid fence degrades cleanly to plain code card while streaming, then renders DiagramCard on finalize.
        let diagram_card = chat::cards::AssistantTurnCard::new(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            false,
            560.0,
            Rc::new(|_| {}),
            Rc::new(|_, _| {}),
        );
        win.set_child(Some(&diagram_card.widget));
        diagram_card.append_text_item(ItemId(2), "流程说明。");
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            diagram_card.surface().is_some()
        });
        diagram_card.append_text_item(
            ItemId(2),
            "\n\n```mermaid\nflowchart LR\n  A[起] --> B[止]\n",
        );
        let diag_start = Instant::now();
        let mut saw_mermaid_code = false;
        while diag_start.elapsed() <= Duration::from_millis(500) {
            pump_gtk_for(Duration::from_millis(20));
            let mut texts = Vec::new();
            collect_visible_mounted_label_texts(diagram_card.widget.upcast_ref(), &mut texts);
            if texts.iter().any(|t| t.contains("A[起] --> B[止]")) {
                saw_mermaid_code = true;
                break;
            }
        }
        assert!(
            saw_mermaid_code,
            "unclosed mermaid fence must stream visibly as plain code block within 500 ms"
        );
        let mid_surface = diagram_card.surface().unwrap();
        assert!(
            mid_surface.diagrams().is_empty(),
            "unclosed mermaid fence must not render a broken DiagramCard while streaming"
        );
        assert_eq!(mid_surface.code_cards().len(), 1);

        diagram_card.append_text_item(ItemId(2), "```\n");
        diagram_card.finalize(TurnStatus::Completed, None, None);
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            diagram_card
                .surface()
                .is_some_and(|s| s.diagrams().len() == 1)
        });
        let done_surface = diagram_card.surface().unwrap();
        assert_eq!(done_surface.diagrams().len(), 1);
        assert!(done_surface.code_cards().is_empty());

        diagram_card.teardown();
        card.teardown();
        win.close();
    });
}

#[test]
fn settings_4tab_model_workspaces_routing_and_error_classification() {
    use anulus_core::{
        ExecutionWorkspaceConfigEntry, ProtocolKind, ProtocolPermissionMode, WorkspaceConfigEntry,
        WorkspacesConfig,
        config::EngineConfig,
        routing::{Profiles, REQUIRED_PROFILES},
    };
    use settings::model::{
        EngineDraft, RouteCandidateDraft, RouteProfileDraft, RoutingSection, SettingsSubmission,
        SettingsTab, WorkspacesDraft, abbreviate_home_path, classify_host_save_error,
        is_valid_workspace_id, permission_options, suggested_workspace_id_for_dir,
    };
    use std::collections::{BTreeMap, BTreeSet};

    // 1. Permission dropdown has only Interactive and AutoApprove (no redundant Default option).
    assert_eq!(
        permission_options(),
        &[
            ProtocolPermissionMode::Interactive,
            ProtocolPermissionMode::AutoApprove,
        ]
    );
    let default_engine_cfg = EngineConfig {
        program: "/bin/sh".into(),
        adapter: None,
        home_mode: None,
        read_only_args: Vec::new(),
        enforce_landlock: None,
        model_arg: None,
        default_family: None,
        protocol: Some(ProtocolKind::Acp),
        protocol_args: Vec::new(),
        protocol_read_only_args: Vec::new(),
        protocol_model_arg: None,
        protocol_env: BTreeMap::new(),
        protocol_env_unset: Vec::new(),
        protocol_permission_mode: None,
        codex_sandbox: None,
        codex_approval_policy: None,
    };
    let draft_default = EngineDraft::from_existing(1, "acp-a".into(), default_engine_cfg.clone());
    assert_eq!(
        draft_default.permission_mode,
        ProtocolPermissionMode::Interactive
    );
    // Untouched engine preserves None so 3-way merge sees no spurious diff.
    assert_eq!(
        draft_default
            .to_engine_config()
            .unwrap()
            .1
            .protocol_permission_mode,
        None
    );

    // 2. Workspace ID validation, home abbreviation, and suggested IDs.
    assert!(is_valid_workspace_id("daily"));
    assert!(is_valid_workspace_id("studio/repo-1.0"));
    assert!(!is_valid_workspace_id(""));
    assert!(!is_valid_workspace_id("bad space"));
    assert!(!is_valid_workspace_id("a//b"));
    assert!(!is_valid_workspace_id("../escape"));

    let home = Path::new("/tmp/test-home");
    assert_eq!(
        abbreviate_home_path(Path::new("/tmp/test-home/projects/demo"), home),
        "~/projects/demo"
    );
    assert_eq!(abbreviate_home_path(home, home), "~");
    assert_eq!(
        abbreviate_home_path(Path::new("/opt/other"), home),
        "/opt/other"
    );
    let existing = BTreeSet::from(["repo".to_owned()]);
    assert_eq!(
        suggested_workspace_id_for_dir(Path::new("/tmp/org/repo"), &existing),
        "org/repo"
    );

    // 3. Workspaces validation preserves raw ~/ spelling and catches invalid/duplicate/missing L2.
    let base_ws = WorkspacesConfig {
        level1: WorkspaceConfigEntry {
            id: "daily".into(),
            path: "~/daily".into(),
        },
        level2: vec![WorkspaceConfigEntry {
            id: "studio".into(),
            path: "~/studio".into(),
        }],
        level3: vec![ExecutionWorkspaceConfigEntry {
            id: "studio/app".into(),
            path: "~/code/app".into(),
            level2: "studio".into(),
        }],
    };
    let mut seq = 10u64;
    let ws_draft = WorkspacesDraft::from_config(&base_ws, &mut seq);
    let saved_ws = ws_draft.to_workspaces_config().unwrap();
    assert_eq!(saved_ws.level1.path, "~/daily");
    assert_eq!(saved_ws.level3[0].level2, "studio");

    let mut dup_ws = ws_draft.clone();
    dup_ws.level2[0].id = "daily".into();
    assert_eq!(
        dup_ws.to_workspaces_config().unwrap_err().0,
        Key::SettingsWorkspaceDuplicateError
    );

    let mut orphan_l3 = ws_draft.clone();
    orphan_l3.level3[0].level2 = "missing-l2".into();
    assert_eq!(
        orphan_l3.to_workspaces_config().unwrap_err().0,
        Key::SettingsWorkspaceLevel2Error
    );

    // 4. Built-in 6 profiles + custom profiles + candidate validation.
    let engines = vec![
        EngineDraft::from_existing(1, "eng-a".into(), default_engine_cfg.clone()),
        EngineDraft::from_existing(2, "eng-b".into(), default_engine_cfg),
    ];
    let mut raw_profiles = Profiles::new();
    raw_profiles.insert(
        "general".into(),
        vec![anulus_core::StackCandidate {
            engine: "eng-a".into(),
            model: Some("model-1".into()),
            model_family: None,
            thought_level: Some("high".into()),
        }],
    );
    raw_profiles.insert(
        "verify_custom".into(),
        vec![anulus_core::StackCandidate {
            engine: "eng-b".into(),
            model: None,
            model_family: None,
            thought_level: None,
        }],
    );
    let mut route_drafts = RouteProfileDraft::from_profiles(
        &raw_profiles,
        &anulus_core::routing::ProfileDescriptions::new(),
        &engines,
        &mut seq,
    );
    assert_eq!(route_drafts.len(), REQUIRED_PROFILES.len() + 1);
    for (idx, required) in REQUIRED_PROFILES.iter().enumerate() {
        assert_eq!(route_drafts[idx].name, *required);
        assert!(route_drafts[idx].is_required);
    }
    assert_eq!(
        route_drafts.last().unwrap().section(),
        RoutingSection::Verification
    );

    // Empty built-ins are omitted on save; populated profiles preserve thought_level.
    let validated = SettingsSubmission {
        confirm: true,
        skip_auto_verify: false,
        direct: false,
        proxy: String::new(),
        external: String::new(),
        workspaces: ws_draft.clone(),
        drafts: engines.clone(),
        profiles: route_drafts.clone(),
        expected_fingerprint: None,
    }
    .validate()
    .unwrap();
    assert_eq!(validated.profiles.len(), 2);
    assert_eq!(
        validated.profiles["general"][0].thought_level.as_deref(),
        Some("high")
    );
    assert_eq!(validated.profiles["verify_custom"][0].model, None);

    // Empty custom profile fails and routes error to Routing tab.
    route_drafts.push(RouteProfileDraft {
        key: 999,
        name: "empty_custom".into(),
        is_required: false,
        candidates: Vec::new(),
        custom_description: String::new(),
    });
    let err = SettingsSubmission {
        confirm: true,
        skip_auto_verify: false,
        direct: false,
        proxy: String::new(),
        external: String::new(),
        workspaces: ws_draft.clone(),
        drafts: engines.clone(),
        profiles: route_drafts.clone(),
        expected_fingerprint: None,
    }
    .validate()
    .err()
    .unwrap();
    assert_eq!(err.tab, SettingsTab::Routing);
    assert_eq!(err.key, Key::SettingsRouteEmptyError);

    // Candidate with missing engine reference routes to Routing tab with SettingsEngineProfileRefError.
    route_drafts.pop();
    route_drafts[0].candidates.push(RouteCandidateDraft {
        key: 1001,
        engine_key: None,
        dangling_engine: Some("removed".into()),
        model: String::new(),
        thought_level: String::new(),
        model_family: None,
    });
    let ref_err = SettingsSubmission {
        confirm: true,
        skip_auto_verify: false,
        direct: false,
        proxy: String::new(),
        external: String::new(),
        workspaces: ws_draft,
        drafts: engines,
        profiles: route_drafts,
        expected_fingerprint: None,
    }
    .validate()
    .err()
    .unwrap();
    assert_eq!(ref_err.tab, SettingsTab::Routing);
    assert_eq!(ref_err.key, Key::SettingsEngineProfileRefError);

    // 5. Host save error classification covers every tab cleanly.
    assert_eq!(
        classify_host_save_error("workspace studio has an active session and cannot be changed"),
        (SettingsTab::Workspaces, Key::SettingsWorkspaceActiveError)
    );
    assert_eq!(
        classify_host_save_error("configuration conflict: level1 was modified externally"),
        (SettingsTab::General, Key::SettingsDiskConflictError)
    );
    assert_eq!(
        classify_host_save_error("profile general references unknown engine ghost"),
        (SettingsTab::Routing, Key::SettingsEngineProfileRefError)
    );
    assert_eq!(
        classify_host_save_error("proxy rule references unknown engine ghost"),
        (SettingsTab::General, Key::ProxyError)
    );
    assert_eq!(
        classify_host_save_error("engine a: invalid protocol environment"),
        (SettingsTab::Tools, Key::SettingsEngineEnvError)
    );
}

#[test]
fn xvfb_settings_4tab_workspaces_routing_external_reload_and_tab_switch() {
    use anulus_core::{Config, Role, orchestrator::SessionRequest};
    use settings::{
        SettingsTestHandle,
        model::{RoutingSection, SettingsTab},
    };
    use std::{cell::Cell, fs, os::unix::fs::PermissionsExt};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        fs::create_dir_all(home.join("daily-dir/runs")).unwrap();
        fs::create_dir_all(home.join("studio-dir/runs")).unwrap();
        fs::create_dir_all(home.join("extra-l2/runs")).unwrap();
        fs::create_dir_all(home.join("repo-dir")).unwrap();

        // Minimal silent ACP stub that stays alive until terminated so we can lock a workspace!
        let stub = root.join("hold-stub.sh");
        fs::write(
            &stub,
            r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":false}}}\n' "$id"
      ;;
    *'"session/new"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"hold-1","models":{"availableModels":[],"currentModelId":"m1"}}}\n' "$id"
      ;;
  esac
done
"#,
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            format!(
                r#"
confirm_before_dispatch = true

[level1]
id = "daily"
path = "~/daily-dir"

[[level2]]
id = "studio"
path = "~/studio-dir"

[engines.alpha]
program = {:?}
protocol = "acp"

[engines.beta]
program = {:?}
protocol = "acp"

[profiles]
general = [{{ engine = "alpha" }}]
verify = [{{ engine = "beta" }}]
"#,
                stub.display().to_string(),
                stub.display().to_string(),
            ),
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(std::cell::Cell::new(false));
        let cfg_clone = config_path.clone();
        let home_clone = home.clone();
        worker.call::<worker::Outcome<worker::Choices>>(
            move |state| state.start(cfg_clone, &home_clone),
            {
                let started = started.clone();
                move |res| {
                    res.expect("start host");
                    started.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            started.get()
        });

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(960)
            .default_height(720)
            .build();
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            win.is_mapped()
        });

        let load_all = || {
            let loaded = Config::load(&config_path, &home).unwrap();
            (
                loaded.runtime_settings(),
                loaded.configured_workspaces().clone(),
                loaded.engines,
                loaded.profiles,
            )
        };

        // 1. Add L2 & L3 workspaces, edit routing candidates (order + model + thought_level) and custom profile,
        //    save via update_full_settings, verify untouched ~/daily-dir spelling & persisted routing!
        let (runtime, workspaces, engines, profiles) = load_all();
        let saved_choices = Rc::new(RefCell::new(Vec::<(Vec<String>, Vec<String>)>::new()));
        let handle = SettingsTestHandle::open_full_with_host(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            runtime,
            workspaces,
            engines,
            profiles,
            {
                let saved_choices = saved_choices.clone();
                move |choices| {
                    saved_choices
                        .borrow_mut()
                        .push((choices.engines, choices.profiles));
                }
            },
            false,
        );
        pump_gtk_for(std::time::Duration::from_millis(30));

        {
            let ctrl = handle.controller().unwrap();
            assert!(!ctrl.external_banner_visible());
            ctrl.set_visible_page("workspaces");
            assert_eq!(ctrl.active_tab(), SettingsTab::Workspaces);
            ctrl.add_level2_workspace();
            ctrl.add_level3_workspace();
            ctrl.mutate_workspaces(|ws| {
                ws.level2[1].id = "extra".into();
                ws.level2[1].path = "~/extra-l2".into();
                ws.level3[0].id = "extra/repo".into();
                ws.level3[0].level2 = "extra".into();
                ws.level3[0].path = "~/repo-dir".into();
            });

            ctrl.set_visible_page("routing");
            assert_eq!(ctrl.active_tab(), SettingsTab::Routing);
            let general_key = ctrl.find_profile_key_by_name("general").unwrap();
            ctrl.select_profile(general_key);
            ctrl.add_route_candidate(general_key);
            let beta_key = ctrl.find_key_by_id("beta").unwrap();
            ctrl.mutate_profiles(|profs| {
                let general = profs.iter_mut().find(|p| p.key == general_key).unwrap();
                general.candidates[0].model = "m-primary".into();
                general.candidates[0].thought_level = "medium".into();
                general.candidates[1].engine_key = Some(beta_key);
                general.candidates[1].model = "m-fallback".into();
                general.candidates[1].thought_level = "high".into();
            });
            // Move second candidate up so `beta` becomes first!
            let second_cand_key = ctrl
                .profiles_snapshot()
                .into_iter()
                .find(|p| p.key == general_key)
                .unwrap()
                .candidates[1]
                .key;
            ctrl.move_route_candidate(general_key, second_cand_key, -1);

            // Add a custom execution profile
            ctrl.add_route_profile(RoutingSection::Execution);
            assert_eq!(ctrl.selected_profile_name().as_deref(), Some("custom"));

            ctrl.trigger_save();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            handle.controller().is_none() && handle.window().is_none()
        });
        assert_eq!(saved_choices.borrow().len(), 1);
        assert!(saved_choices.borrow()[0].1.contains(&"custom".to_owned()));

        let persisted = Config::load(&config_path, &home).unwrap();
        assert_eq!(persisted.configured_workspaces().level1.path, "~/daily-dir");
        assert_eq!(persisted.configured_workspaces().level2.len(), 2);
        assert_eq!(persisted.configured_workspaces().level3[0].id, "extra/repo");
        assert_eq!(persisted.profiles["general"][0].engine, "beta");
        assert_eq!(
            persisted.profiles["general"][0].thought_level.as_deref(),
            Some("high")
        );
        assert_eq!(persisted.profiles["general"][1].engine, "alpha");
        assert!(persisted.profiles.contains_key("custom"));

        // 2. External config.toml change detection -> banner appears, save blocked until Reload -> Reload updates form!
        let (runtime, workspaces, engines, profiles) = load_all();
        let handle = SettingsTestHandle::open_full_with_host(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            runtime,
            workspaces,
            engines,
            profiles,
            |_| {},
            false,
        );
        pump_gtk_for(std::time::Duration::from_millis(30));

        // Externally flip confirm_before_dispatch = false on disk.
        let disk_before = fs::read_to_string(&config_path).unwrap();
        let disk_modified = disk_before.replace(
            "confirm_before_dispatch = true",
            "confirm_before_dispatch = false",
        );
        assert_ne!(disk_before, disk_modified);
        fs::write(&config_path, &disk_modified).unwrap();

        {
            let ctrl = handle.controller().unwrap();
            assert!(ctrl.confirm_active());
            ctrl.check_external_change();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| c.external_banner_visible())
        });
        // Clicking Save without reloading must NOT silently overwrite external edit!
        {
            let ctrl = handle.controller().unwrap();
            ctrl.trigger_save();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_saving() && c.footer_has_error())
        });
        {
            let ctrl = handle.controller().unwrap();
            assert_eq!(
                ctrl.footer_status_text(),
                text(Key::SettingsDiskConflictError)
            );
            assert_eq!(fs::read_to_string(&config_path).unwrap(), disk_modified);

            // Click Reload -> loads confirm_before_dispatch = false, updates fingerprint, hides banner!
            ctrl.reload_from_disk();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.external_banner_visible() && !c.confirm_active())
        });
        // Now Save succeeds cleanly!
        {
            let ctrl = handle.controller().unwrap();
            ctrl.trigger_save();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            handle.controller().is_none()
        });

        // 3. Active session on `studio` prevents modifying `studio`, returns desensitized error & switches to Workspaces tab!
        let opened_sid = Rc::new(RefCell::new(None::<String>));
        worker.call::<worker::Outcome<String>>(
            |state| {
                let req = SessionRequest::new(Role::L2Interactive, "studio", "general");
                state
                    .host()?
                    .open_session(req)
                    .map_err(|error| state.error(error))
            },
            {
                let opened_sid = opened_sid.clone();
                move |res| {
                    *opened_sid.borrow_mut() = Some(res.expect("open active session"));
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            opened_sid.borrow().is_some()
        });

        let (runtime, workspaces, engines, profiles) = load_all();
        let handle = SettingsTestHandle::open_full_with_host(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            runtime,
            workspaces,
            engines,
            profiles,
            |_| {},
            false,
        );
        pump_gtk_for(std::time::Duration::from_millis(30));
        {
            let ctrl = handle.controller().unwrap();
            ctrl.mutate_workspaces(|ws| {
                ws.level2[0].path = "~/extra-l2".into();
            });
            // Switch away to General tab, then save -> error must auto-switch back to Workspaces tab!
            ctrl.set_visible_page("general");
            assert_eq!(ctrl.active_tab(), SettingsTab::General);
            ctrl.trigger_save();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_saving() && c.footer_has_error())
        });
        {
            let ctrl = handle.controller().unwrap();
            assert_eq!(
                ctrl.footer_status_text(),
                text(Key::SettingsWorkspaceActiveError)
            );
            assert!(
                ctrl.footer_tooltip()
                    .as_deref()
                    .is_some_and(|tip| tip.contains("studio"))
            );
            assert_eq!(ctrl.active_tab(), SettingsTab::Workspaces);
        }
        if let Some(window) = handle.window() {
            window.close();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle.controller().is_none()
        });

        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        win.close();
        pump_gtk_for(std::time::Duration::from_millis(30));
    });
}

#[test]
fn anl_lnx_16_general_skip_auto_verify_switch_save_reload_and_host_runtime() {
    use anulus_core::Config;
    use settings::SettingsTestHandle;
    use std::{cell::Cell, fs, rc::Rc};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1 = root.join("l1");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(root.join("runs")).unwrap();
        fs::create_dir_all(&l1).unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "l1"

[engines.alpha]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "alpha" }]
"#,
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(Cell::new(false));
        let cfg_clone = config_path.clone();
        let home_clone = home.clone();
        worker.call::<worker::Outcome<worker::Choices>>(
            move |state| state.start(cfg_clone, &home_clone),
            {
                let started = started.clone();
                move |res| {
                    res.expect("start host");
                    started.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            started.get()
        });

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(900)
            .default_height(640)
            .build();
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            win.is_mapped()
        });

        let load_all = || {
            let loaded = Config::load(&config_path, &home).unwrap();
            (
                loaded.runtime_settings(),
                loaded.configured_workspaces().clone(),
                loaded.engines,
                loaded.profiles,
            )
        };

        // 1. Default config loads with the switch off, then saving from the UI enables it.
        let (runtime, workspaces, engines, profiles) = load_all();
        assert!(!runtime.skip_auto_verify);
        let handle = SettingsTestHandle::open_full_with_host(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            runtime,
            workspaces,
            engines,
            profiles,
            |_| {},
            false,
        );
        pump_gtk_for(std::time::Duration::from_millis(30));
        {
            let ctrl = handle.controller().unwrap();
            assert!(!ctrl.skip_auto_verify_active());
            ctrl.set_skip_auto_verify_active(true);
            assert!(ctrl.skip_auto_verify_active());
            ctrl.trigger_save();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            handle.controller().is_none() && handle.window().is_none()
        });

        let disk = fs::read_to_string(&config_path).unwrap();
        assert!(
            disk.contains("skip_auto_verify = true"),
            "saved config must persist skip_auto_verify: {disk}"
        );
        let loaded = Config::load(&config_path, &home).unwrap();
        assert!(loaded.runtime_settings().skip_auto_verify);

        let host_enabled = Rc::new(Cell::new(false));
        let checked = Rc::new(Cell::new(false));
        worker.call::<worker::Outcome<bool>>(
            |state| Ok(state.host()?.runtime_settings().skip_auto_verify),
            {
                let host_enabled = host_enabled.clone();
                let checked = checked.clone();
                move |res| {
                    host_enabled.set(res.expect("host runtime settings"));
                    checked.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            checked.get()
        });
        assert!(host_enabled.get());

        // 2. Reopen with skip_auto_verify = true, flip config on disk to false, reload from disk.
        let (runtime, workspaces, engines, profiles) = load_all();
        assert!(runtime.skip_auto_verify);
        let handle = SettingsTestHandle::open_full_with_host(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            runtime,
            workspaces,
            engines,
            profiles,
            |_| {},
            false,
        );
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert!(
            handle
                .controller()
                .is_some_and(|ctrl| ctrl.skip_auto_verify_active())
        );

        let disk_before = fs::read_to_string(&config_path).unwrap();
        let disk_modified =
            disk_before.replace("skip_auto_verify = true", "skip_auto_verify = false");
        assert_ne!(disk_before, disk_modified);
        fs::write(&config_path, &disk_modified).unwrap();
        {
            let ctrl = handle.controller().unwrap();
            ctrl.reload_from_disk();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|ctrl| !ctrl.skip_auto_verify_active())
        });
        assert!(
            !Config::load(&config_path, &home)
                .unwrap()
                .runtime_settings()
                .skip_auto_verify
        );

        if let Some(window) = handle.window() {
            window.close();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle.controller().is_none()
        });

        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        win.close();
        pump_gtk_for(std::time::Duration::from_millis(30));
    });
}

#[test]
fn stats_dashboard_formatting_time_window_and_recent_runs_ordering() {
    use anulus_core::{
        EventKind,
        ledger::Timestamp,
        stats::{CostTotals, Metrics, Run, TokenTotals},
    };
    use stats::{
        StatsTimeRange, cached_tokens, cost_per_million, first_pass_rate, format_compact_tokens,
        format_duration_f64, format_duration_u64, format_percent, format_usd, total_cost_usd,
        total_tokens,
    };
    use stats_analytics::{StatsRunStatusFilter, filtered_runs};

    // Time window start timestamps
    let now_secs = Timestamp::parse_from_rfc3339("2026-12-21T00:00:00Z")
        .unwrap()
        .timestamp();
    assert_eq!(StatsTimeRange::All.start_timestamp(now_secs), None);
    let t7 = StatsTimeRange::Last7Days.start_timestamp(now_secs).unwrap();
    let t15 = StatsTimeRange::Last15Days
        .start_timestamp(now_secs)
        .unwrap();
    let t30 = StatsTimeRange::Last30Days
        .start_timestamp(now_secs)
        .unwrap();
    assert_eq!(
        t7,
        Timestamp::parse_from_rfc3339("2026-12-14T00:00:00Z").unwrap()
    );
    assert_eq!(
        t15,
        Timestamp::parse_from_rfc3339("2026-12-06T00:00:00Z").unwrap()
    );
    assert_eq!(
        t30,
        Timestamp::parse_from_rfc3339("2026-11-21T00:00:00Z").unwrap()
    );

    // First-pass rate & cost/token helpers
    let mut m = Metrics::default();
    assert_eq!(first_pass_rate(&m), None);
    assert_eq!(
        format_percent(first_pass_rate(&m)),
        text(Key::StatsUnavailable)
    );
    m.verify_passed = 4;
    m.verify_rework = 1;
    assert_eq!(first_pass_rate(&m), Some(0.8));
    assert_eq!(format_percent(first_pass_rate(&m)), "80.0%");

    let tokens = TokenTotals {
        input: 1_200_000,
        output: 300_000,
        cache_read: 500_000,
        cache_write: 0,
        reasoning: 15_000,
    };
    assert_eq!(cached_tokens(&tokens), 500_000);
    assert_eq!(total_tokens(&tokens), 2_000_000);
    assert_eq!(format_compact_tokens(950), "950");
    assert_eq!(format_compact_tokens(1_250), "1.25K");
    assert_eq!(format_compact_tokens(2_000_000), "2M");

    m.cost = CostTotals {
        actual_usd: 4.0,
        estimated_usd: 2.0,
        actual_samples: 1,
        estimated_samples: 1,
    };
    let cost = total_cost_usd(&m);
    assert_eq!(cost, Some(6.0));
    assert_eq!(format_usd(cost), "$6.00");
    assert_eq!(format_usd(Some(0.00005)), "<$0.0001");
    assert_eq!(cost_per_million(cost, 2_000_000), Some(3.0));
    assert_eq!(format_duration_f64(Some(42.4)), "42s");
    assert_eq!(format_duration_u64(Some(125)), "2m 5s");
    assert_eq!(format_duration_u64(Some(3_720)), "1h 02m");

    // Recent runs sorted descending by ts
    let make_run = |id: &str, ts: &str| Run {
        workspace: "daily".into(),
        host: "h1".into(),
        task_id: id.into(),
        job_id: None,
        brief_version: None,
        event_id: format!("evt-{id}"),
        ts: Timestamp::parse_from_rfc3339(ts).unwrap(),
        latest_event: EventKind::Delivered,
        role: anulus_core::Role::L3,
        engine: Some("acp".into()),
        model: Some("m1".into()),
        model_family: Some("fam".into()),
        profile: Some("general".into()),
        duration_sec: Some(10),
        reason_code: None,
        usage: None,
        summary: None,
    };
    let runs = vec![
        make_run("OLD", "2026-12-01T00:00:00Z"),
        make_run("NEW", "2026-12-20T00:00:00Z"),
        make_run("MID", "2026-12-10T00:00:00Z"),
    ];
    let sorted = filtered_runs(&runs, StatsRunStatusFilter::All, "");
    assert_eq!(
        sorted
            .iter()
            .map(|r| r.task_id.as_str())
            .collect::<Vec<_>>(),
        vec!["NEW", "MID", "OLD"]
    );
}

#[test]
fn xvfb_stats_dashboard_time_window_filters_kpis_breakdowns_and_export() {
    use anulus_core::ledger::Timestamp;
    use stats::{BreakdownTab, ExportFormat, StatsSection, StatsTestHandle, StatsTimeRange};
    use std::{cell::Cell, fs};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        fs::create_dir_all(home.join("root/runs")).unwrap();
        fs::create_dir_all(home.join("area/runs")).unwrap();

        let secret = "STATS_SECRET_TOKEN_998877";
        let ledger_daily = [
            serde_json::json!({
                "ts": "2026-12-19T12:00:00Z", "event_id": "e1", "host": "host-a",
                "task_id": "T-2D", "job_id": "j1", "event": "delivered", "role": "L3",
                "engine": "eng-a", "model": "model-alpha", "model_family": "alpha",
                "profile": "general", "duration_sec": 30,
                "usage": {"input_tokens": 600, "cache_read_tokens": 400, "output_tokens": 200, "reasoning_tokens": 50, "cost_usd": 0.12},
                "summary": format!("ok {secret}")
            }),
            serde_json::json!({
                "ts": "2026-12-19T12:05:00Z", "event_id": "e2", "host": "host-a",
                "task_id": "T-2D", "job_id": "j2", "parent_job_id": "j1",
                "event": "verify_passed", "role": "VERIFY",
                "engine": "eng-b", "model": "model-beta", "model_family": "beta",
                "profile": "verify", "duration_sec": 12
            }),
            serde_json::json!({
                "ts": "2026-12-10T12:00:00Z", "event_id": "e3", "host": "host-b",
                "task_id": "T-11D", "job_id": "j3", "event": "delivered", "role": "L3",
                "engine": "eng-a", "model": "model-alpha", "model_family": "alpha",
                "profile": "code", "duration_sec": 60,
                "usage": {"input_tokens": 1000, "output_tokens": 500, "cost_usd": 0.20}
            }),
            serde_json::json!({
                "ts": "2026-12-10T12:05:00Z", "event_id": "e4", "host": "host-b",
                "task_id": "T-11D", "job_id": "j4", "parent_job_id": "j3",
                "event": "verify_rework", "role": "VERIFY", "reason_code": "tech_bug",
                "engine": "eng-b", "model": "model-beta", "model_family": "beta",
                "profile": "verify", "duration_sec": 20
            }),
        ];
        fs::write(
            home.join("root/runs/host-a.jsonl"),
            ledger_daily
                .iter()
                .map(|v| format!("{v}\n"))
                .collect::<String>(),
        )
        .unwrap();

        let ledger_studio = [
            serde_json::json!({
                "ts": "2026-11-28T12:00:00Z", "event_id": "e5", "host": "host-a",
                "task_id": "T-23D", "job_id": "j5", "event": "delivered", "role": "L3",
                "engine": "eng-a", "model": "model-trial", "model_family": "alpha",
                "profile": "general", "duration_sec": 45
            }),
            serde_json::json!({
                "ts": "2026-10-01T12:00:00Z", "event_id": "e6", "host": "host-b",
                "task_id": "T-80D", "job_id": "j6", "event": "failed", "role": "L3",
                "reason_code": "env_issue", "engine": "eng-b", "model": "model-old",
                "model_family": "beta", "profile": "deep", "duration_sec": 15
            }),
        ];
        fs::write(
            home.join("area/runs/host-a.jsonl"),
            ledger_studio
                .iter()
                .map(|v| format!("{v}\n"))
                .collect::<String>(),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            format!(
                r#"
trial_min_samples = 2

[level1]
id = "daily"
path = "home/root"

[[level2]]
id = "studio"
path = "home/area"

[engines.eng-a]
program = "/bin/sh"
protocol = "acp"
[engines.eng-a.protocol_env]
SECRET_KEY = "{secret}"

[engines.eng-b]
program = "/bin/sh"
protocol = "acp"

[profiles]
general = [{{ engine = "eng-a" }}]
"#
            ),
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(std::cell::Cell::new(false));
        let cfg_clone = config_path.clone();
        let home_clone = home.clone();
        worker.call::<worker::Outcome<worker::Choices>>(
            move |state| state.start(cfg_clone, &home_clone),
            {
                let started = started.clone();
                move |res| {
                    res.expect("start host");
                    started.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            started.get()
        });

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(980)
            .default_height(740)
            .build();
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            win.is_mapped()
        });

        let now_secs = Timestamp::parse_from_rfc3339("2026-12-21T00:00:00Z")
            .unwrap()
            .timestamp();
        let notices = Rc::new(RefCell::new(Vec::<Key>::new()));
        let handle = StatsTestHandle::open_with_clock(
            worker.clone(),
            vec!["daily".into(), "studio".into()],
            now_secs,
            {
                let notices = notices.clone();
                move |key| notices.borrow_mut().push(key)
            },
        );

        let wait_loaded = || {
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                handle
                    .controller()
                    .is_some_and(|c| !c.is_loading() && c.current_report().is_some())
            });
        };
        wait_loaded();

        let ctrl = handle.controller().unwrap();
        // 1. All Time loads all 6 runs, with cache hit rate, first-pass rate (50.0%), trial badge, and validator tooltip!
        let all_report = ctrl.current_report().unwrap();
        assert_eq!(all_report.overall.total_runs, 6);
        assert!(all_report.overall.cache_hit_rate.is_some());
        let mut labels = Vec::new();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
        let stats_win = handle.window().unwrap();
        stats_win.set_default_size(1600, 1000);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            stats_win
                .surface()
                .is_some_and(|surface| surface.width() == 1600 && surface.height() == 1000)
        });
        for key in [Key::StatsTokenCompositionTitle, Key::StatsRoleShareTitle] {
            let title = labels
                .iter()
                .find(|label| label.text() == text(key))
                .unwrap();
            let card = title.parent().unwrap().parent().unwrap();
            let height = card.height();
            assert!((148..=320).contains(&height), "{}: {height}px", text(key));
        }
        stats_win.set_default_size(1040, 720);
        drop(stats_win);
        let label_texts: Vec<String> = labels.iter().map(|l| l.text().to_string()).collect();
        assert!(label_texts.iter().any(|t| t == "50.0%"), "{label_texts:?}");
        assert!(
            label_texts
                .iter()
                .any(|t| t.contains(text(Key::StatsCacheHitLabel))),
            "cache hit rate badge missing: {label_texts:?}"
        );
        // Secret scrubbed everywhere in UI labels!
        assert!(
            !label_texts.iter().any(|t| t.contains(secret)),
            "secret leaked into stats UI!"
        );
        // Switch to Usage module to verify trial badge, breakdown columns, and validator tooltip!
        ctrl.select_section(StatsSection::Usage);
        pump_gtk_for(std::time::Duration::from_millis(20));
        let mut usage_labels = Vec::new();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut usage_labels);
        let usage_texts: Vec<String> = usage_labels.iter().map(|l| l.text().to_string()).collect();
        assert!(
            usage_texts.iter().any(|t| t == text(Key::TrialLabel)),
            "is_trial badge missing on expanded family: {usage_texts:?}"
        );
        assert!(
            usage_labels.iter().any(|l| {
                l.tooltip_text().as_deref() == Some(text(Key::StatsVerifyReworkTooltip))
            }),
            "validator-scope tooltip missing on breakdown rework column"
        );
        assert!(
            usage_texts
                .iter()
                .any(|t| t == text(Key::StatsUnitCostColumn)),
            "unit cost column missing in breakdown table: {usage_texts:?}"
        );

        // 2. Time window switching: 30d -> 5 runs, 15d -> 4 runs, 7d -> 2 runs, back to All -> 6 runs.
        ctrl.set_time_range(StatsTimeRange::Last30Days);
        wait_loaded();
        assert_eq!(ctrl.current_report().unwrap().overall.total_runs, 5);

        ctrl.set_time_range(StatsTimeRange::Last15Days);
        wait_loaded();
        assert_eq!(ctrl.current_report().unwrap().overall.total_runs, 4);

        ctrl.set_time_range(StatsTimeRange::Last7Days);
        wait_loaded();
        assert_eq!(ctrl.current_report().unwrap().overall.total_runs, 2);

        ctrl.set_time_range(StatsTimeRange::All);
        wait_loaded();
        assert_eq!(ctrl.current_report().unwrap().overall.total_runs, 6);

        // 3. Workspace and Host filters.
        ctrl.select_workspace(Some("studio"));
        wait_loaded();
        assert_eq!(ctrl.current_report().unwrap().overall.total_runs, 2);

        ctrl.select_host(Some("host-b"));
        wait_loaded();
        assert_eq!(ctrl.current_report().unwrap().overall.total_runs, 1);

        ctrl.select_workspace(None);
        ctrl.select_host(None);
        wait_loaded();
        assert_eq!(ctrl.current_report().unwrap().overall.total_runs, 6);

        // 4. 5-dimension breakdown tabs & model family expand/collapse.
        assert!(ctrl.expanded_families().contains("alpha"));
        ctrl.toggle_family("alpha");
        assert!(!ctrl.expanded_families().contains("alpha"));
        ctrl.toggle_family("alpha");
        assert!(ctrl.expanded_families().contains("alpha"));
        for tab in [
            BreakdownTab::Model,
            BreakdownTab::Engine,
            BreakdownTab::Profile,
            BreakdownTab::Workspace,
            BreakdownTab::ModelFamily,
        ] {
            ctrl.set_breakdown_tab(tab);
        }

        // 5. Desensitized JSON/CSV/Markdown export & inline export error banner on bad path.
        let report_for_export = ctrl.current_report().unwrap();
        for (fmt, name) in [
            (ExportFormat::Json, "out.json"),
            (ExportFormat::Csv, "out.csv"),
            (ExportFormat::Markdown, "out.md"),
        ] {
            let dest = root.join(name);
            let before_notices = notices.borrow().len();
            ctrl.export_to_path(report_for_export.clone(), fmt, dest.clone());
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                notices.borrow().len() > before_notices
            });
            let written = fs::read_to_string(&dest).unwrap();
            assert!(!written.is_empty());
            assert!(!written.contains(secret), "{name} leaked secret!");
        }

        // Invalid destination path triggers inline export error banner (never swallowed!).
        let bad_dest = root.join("nonexistent-dir/out.json");
        ctrl.export_to_path(report_for_export, ExportFormat::Json, bad_dest);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            ctrl.export_error_visible()
        });
        assert_eq!(ctrl.export_error_text(), text(Key::StatsExportError));

        drop(ctrl);
        if let Some(stats_win) = handle.window() {
            stats_win.close();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle.controller().is_none()
        });
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        win.close();
        pump_gtk_for(std::time::Duration::from_millis(30));
    });
}

#[test]
fn xvfb_editor_context_menu_insert_path_copy_relative_and_writable_guard() {
    use libadwaita::prelude::AdwApplicationWindowExt;
    use std::{cell::Cell, fs};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let ws = home.join("project");
        let sub = ws.join("sub dir");
        fs::create_dir_all(&sub).unwrap();
        let spaced_file = sub.join("my note.md");
        fs::write(&spaced_file, "# Hello\n").unwrap();

        let worker = worker::Worker::new();
        let win = libadwaita::ApplicationWindow::builder()
            .default_width(800)
            .default_height(600)
            .build();
        let right_toggle = gtk4::ToggleButton::new();
        let editor = editor::Editor::new(&worker, &win, &right_toggle);
        editor.set_home(home.clone());

        let composer = chat::composer::ChatComposer::new(chat::composer::ComposerCallbacks::basic(
            Rc::new(|_| {}),
            Rc::new(|| {}),
        ));
        let container = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        container.append(&composer.widget);
        container.append(&editor.widget);
        win.set_content(Some(&container));
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            win.is_mapped()
        });

        let can_insert = Rc::new(Cell::new(false));
        let toasts = Rc::new(RefCell::new(Vec::<Key>::new()));
        editor.set_callbacks(editor::EditorCallbacks {
            can_insert_path: Rc::new({
                let can_insert = can_insert.clone();
                move || can_insert.get()
            }),
            on_insert_path: Rc::new({
                let composer = composer.clone();
                let toasts = toasts.clone();
                move |path| {
                    let ok = composer.insert_paths(&[path]);
                    if ok {
                        toasts.borrow_mut().push(Key::FilePathInsertedToast);
                    }
                    ok
                }
            }),
            on_toast: Rc::new({
                let toasts = toasts.clone();
                move |key| toasts.borrow_mut().push(key)
            }),
        });

        editor.set_root(ws.clone(), || {});
        pump_gtk_for(std::time::Duration::from_millis(40));

        // 1. Root path hint displays abbreviated ~/project and relative_path_for resolves cleanly.
        assert_eq!(editor.test_root_path_text(), "~/project");
        assert_eq!(
            editor::relative_path_for(Some(&ws), &spaced_file),
            "sub dir/my note.md"
        );

        // 2. When no writable active session, Insert Path item is disabled!
        editor.test_open_entry_context_menu(spaced_file.clone(), false);
        let pop = editor.test_context_popover().expect("context popover open");
        let mut btns = Vec::new();
        collect_buttons_in_widget(&pop.child().unwrap(), &mut btns);
        assert_eq!(btns.len(), 4);
        assert!(
            !btns[0].is_sensitive(),
            "Insert Path must be disabled when no writable session"
        );
        assert!(
            btns[1].is_sensitive(),
            "Copy Relative Path must stay enabled"
        );
        assert!(btns[2].is_sensitive(), "Open Externally must stay enabled");
        assert!(
            btns[3].is_sensitive(),
            "Show in File Manager must stay enabled"
        );

        // Click Copy Relative Path -> closes popover and emits CopiedMessage toast.
        btns[1].emit_clicked();
        pump_gtk_for(std::time::Duration::from_millis(25));
        assert_eq!(toasts.borrow().as_slice(), [Key::CopiedMessage]);
        assert!(editor.test_context_popover().is_none());
        assert!(pop.parent().is_none(), "popover must unparent on close");

        // 3. When writable session exists, Insert Path inserts shell-quoted path with spaces for file & directory!
        can_insert.set(true);
        composer.set_enabled(true);
        editor.test_open_entry_context_menu(spaced_file.clone(), false);
        let pop2 = editor.test_context_popover().expect("second popover");
        let mut btns2 = Vec::new();
        collect_buttons_in_widget(&pop2.child().unwrap(), &mut btns2);
        assert!(btns2[0].is_sensitive());
        btns2[0].emit_clicked();
        pump_gtk_for(std::time::Duration::from_millis(25));
        let inserted = composer.text();
        assert_eq!(
            shell_words::split(&inserted).unwrap(),
            vec![spaced_file.to_str().unwrap()]
        );
        assert!(inserted.contains('\'') || inserted.contains('\\'));
        assert_eq!(
            toasts.borrow().last().copied(),
            Some(Key::FilePathInsertedToast)
        );
        assert!(pop2.parent().is_none());

        // Also test directory insertion appends with space separator.
        editor.test_open_entry_context_menu(sub.clone(), true);
        let pop3 = editor.test_context_popover().expect("dir popover");
        let mut btns3 = Vec::new();
        collect_buttons_in_widget(&pop3.child().unwrap(), &mut btns3);
        btns3[0].emit_clicked();
        pump_gtk_for(std::time::Duration::from_millis(25));
        assert_eq!(
            shell_words::split(&composer.text()).unwrap(),
            vec![spaced_file.to_str().unwrap(), sub.to_str().unwrap()]
        );

        // Dismissing open popover explicitly leaves no dangling parent.
        editor.test_open_entry_context_menu(spaced_file, false);
        let pop4 = editor.test_context_popover().unwrap();
        editor.dismiss_context_popover();
        assert!(editor.test_context_popover().is_none());
        assert!(pop4.parent().is_none());

        win.close();
        pump_gtk_for(std::time::Duration::from_millis(30));
    });
}

#[test]
fn i18n_locale_env_precedence_cli_parsing_and_raii_guard() {
    use i18n::{Locale, LocaleGuard, current_locale, parse_lang_arg, resolve_locale_from_env};
    use std::{ffi::OsString, path::PathBuf};

    // POSIX precedence: LC_ALL > LC_MESSAGES > LANG > LANGUAGE
    assert_eq!(
        resolve_locale_from_env(
            Some("zh_CN.UTF-8"),
            Some("en_US.UTF-8"),
            Some("en_US.UTF-8"),
            None
        ),
        Locale::ZhHans
    );
    assert_eq!(
        resolve_locale_from_env(Some("C"), Some("zh_CN.UTF-8"), Some("zh_CN.UTF-8"), None),
        Locale::En
    );
    assert_eq!(
        resolve_locale_from_env(Some(""), Some("zh_CN.UTF-8"), Some("en_US.UTF-8"), None),
        Locale::ZhHans
    );
    assert_eq!(
        resolve_locale_from_env(None, None, Some("zh_TW.UTF-8"), Some("en_US")),
        Locale::ZhHans
    );
    assert_eq!(
        resolve_locale_from_env(None, None, None, Some("zh_CN:en_US")),
        Locale::ZhHans
    );
    assert_eq!(
        resolve_locale_from_env(None, None, None, Some("en_US:zh_CN")),
        Locale::En
    );
    assert_eq!(
        resolve_locale_from_env(None, None, Some("POSIX"), None),
        Locale::En
    );
    assert_eq!(resolve_locale_from_env(None, None, None, None), Locale::En);

    // CLI --lang parsing
    assert_eq!(parse_lang_arg("zh"), Some(Locale::ZhHans));
    assert_eq!(parse_lang_arg("en"), Some(Locale::En));
    assert_eq!(parse_lang_arg("EN"), Some(Locale::En));
    assert_eq!(parse_lang_arg("fr"), None);

    let os = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();
    let (parsed, parsed_lang) = Options::parse_from_args(
        &os(&[
            "--config",
            "/tmp/c.toml",
            "--color-scheme",
            "dark",
            "--lang",
            "en",
        ]),
        PathBuf::from("/tmp/h"),
        None,
    )
    .unwrap();
    assert_eq!(parsed_lang, Some(Locale::En));
    assert_eq!(parsed.color, libadwaita::ColorScheme::ForceDark);
    assert_eq!(parsed.config, PathBuf::from("/tmp/c.toml"));
    assert!(
        Options::parse_from_args(
            &os(&["--lang", "zh", "--lang", "en"]),
            PathBuf::from("/tmp/h"),
            None,
        )
        .is_none()
    );
    assert!(
        Options::parse_from_args(&os(&["--lang", "de"]), PathBuf::from("/tmp/h"), None).is_none()
    );

    // RAII LocaleGuard isolates and restores cleanly across nested scopes.
    let before = current_locale();
    {
        let _en = LocaleGuard::enter(Locale::En);
        assert_eq!(current_locale(), Locale::En);
        assert_eq!(text(Key::SettingsTitle), "Settings");
        assert_eq!(
            i18n::colon_pair(Key::ChatPermissionLabel, "Ask"),
            "Permission: Ask"
        );
        assert_eq!(i18n::parenthesized("2 sessions"), " (2 sessions)");
        {
            let _zh = LocaleGuard::enter(Locale::ZhHans);
            assert_eq!(current_locale(), Locale::ZhHans);
            assert_eq!(text(Key::SettingsTitle), "设置");
            assert_eq!(
                i18n::colon_pair(Key::ChatPermissionLabel, "询问"),
                "操作权限\u{ff1a}询问"
            );
            assert_eq!(i18n::parenthesized("2 路会话"), "\u{ff08}2 路会话\u{ff09}");
        }
        assert_eq!(current_locale(), Locale::En);
    }
    assert_eq!(current_locale(), before);
}

#[test]
fn xvfb_bilingual_ui_renders_without_cross_language_leakage() {
    use anulus_core::{Config, HostOverview, Role, WorkspaceOverview, ledger::Timestamp};
    use i18n::{Locale, LocaleGuard};
    use libadwaita::prelude::AdwApplicationWindowExt;
    use settings::SettingsTestHandle;
    use stats::StatsTestHandle;
    use std::{cell::Cell, fs};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        fs::create_dir_all(home.join("root/runs")).unwrap();
        fs::create_dir_all(home.join("area")).unwrap();
        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "home/root"
[[level2]]
id = "studio"
path = "home/area"
[engines.acp]
program = "/bin/sh"
protocol = "acp"
[profiles]
general = [{ engine = "acp" }]
"#,
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(std::cell::Cell::new(false));
        let cfg_clone = config_path.clone();
        let home_clone = home.clone();
        worker.call::<worker::Outcome<worker::Choices>>(
            move |state| state.start(cfg_clone, &home_clone),
            {
                let started = started.clone();
                move |res| {
                    res.expect("start host");
                    started.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            started.get()
        });

        let has_cjk = |s: &str| s.chars().any(|ch| ('\u{3400}'..='\u{9fff}').contains(&ch));
        fn collect_visible_labels(widget: &gtk4::Widget, out: &mut Vec<String>) {
            if !widget.is_visible() || widget.is::<gtk4::SearchEntry>() {
                return;
            }
            if let Ok(stack) = widget.clone().downcast::<gtk4::Stack>() {
                if let Some(child) = stack.visible_child() {
                    collect_visible_labels(&child, out);
                }
                return;
            }
            if let Ok(label) = widget.clone().downcast::<gtk4::Label>() {
                let txt = label.text().to_string();
                if !txt.is_empty() {
                    out.push(txt);
                }
            }
            let mut child = widget.first_child();
            while let Some(current) = child {
                if !current.is::<gtk4::Popover>() {
                    collect_visible_labels(&current, out);
                }
                child = current.next_sibling();
            }
        }
        let loaded = Config::load(&config_path, &home).unwrap();
        let now_secs = Timestamp::parse_from_rfc3339("2026-12-21T00:00:00Z")
            .unwrap()
            .timestamp();

        // 1. English mode: ZERO CJK strings in Settings (4 tabs), Stats, and Editor context menu!
        {
            let _en = LocaleGuard::enter(Locale::En);
            let win = libadwaita::ApplicationWindow::builder()
                .default_width(980)
                .default_height(740)
                .build();
            let toggle = gtk4::ToggleButton::new();
            let editor = editor::Editor::new(&worker, &win, &toggle);
            win.set_content(Some(&editor.widget));
            win.present();
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(16));
                win.is_mapped()
            });

            // Editor context menu in English
            editor.set_root(home.join("root"), || {});
            pump_gtk_for(std::time::Duration::from_millis(30));
            editor.test_open_entry_context_menu(home.join("root/runs"), true);
            let pop = editor.test_context_popover().unwrap();
            let mut ctx_texts = Vec::new();
            collect_visible_labels(&pop.child().unwrap(), &mut ctx_texts);
            assert!(
                ctx_texts.iter().any(|t| t == "Insert Path"),
                "{ctx_texts:?}"
            );
            assert!(
                ctx_texts.iter().any(|t| t == "Copy Relative Path"),
                "{ctx_texts:?}"
            );
            assert!(
                !ctx_texts.iter().any(|t| has_cjk(t)),
                "CJK leaked in EN context menu: {ctx_texts:?}"
            );
            editor.dismiss_context_popover();

            // 4-Tab Settings in English
            let s_handle = SettingsTestHandle::open_full_with_host(
                &win,
                worker.clone(),
                home.clone(),
                config_path.clone(),
                loaded.runtime_settings(),
                loaded.configured_workspaces().clone(),
                loaded.engines.clone(),
                loaded.profiles.clone(),
                |_| {},
                false,
            );
            pump_gtk_for(std::time::Duration::from_millis(30));
            {
                let s_ctrl = s_handle.controller().unwrap();
                for (page, expected) in [
                    ("general", "Confirm before dispatch"),
                    ("workspaces", "Add Workspace"),
                    ("tools", "Default Permission"),
                    ("routing", "Execution Profiles"),
                ] {
                    s_ctrl.set_visible_page(page);
                    pump_gtk_for(std::time::Duration::from_millis(15));
                    let mut texts = Vec::new();
                    collect_visible_labels(s_handle.window().unwrap().upcast_ref(), &mut texts);
                    assert!(
                        texts.iter().any(|t| t == expected),
                        "expected '{expected}' in EN Settings ({page}): {texts:?}"
                    );
                    assert!(
                        !texts.iter().any(|t| has_cjk(t)),
                        "CJK leaked in EN Settings ({page}): {texts:?}"
                    );
                }
            }
            if let Some(w) = s_handle.window() {
                w.close();
            }
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(16));
                s_handle.controller().is_none()
            });

            // Stats dashboard in English
            let st_handle = StatsTestHandle::open_with_clock(
                worker.clone(),
                vec!["daily".into()],
                now_secs,
                |_| {},
            );
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                st_handle
                    .controller()
                    .is_some_and(|c| !c.is_loading() && c.current_report().is_some())
            });
            let mut st_texts = Vec::new();
            collect_visible_labels(st_handle.window().unwrap().upcast_ref(), &mut st_texts);
            assert!(st_texts.iter().any(|t| t == "All Time"), "{st_texts:?}");
            assert!(
                st_texts.iter().any(|t| t == "First-Pass Rate"),
                "{st_texts:?}"
            );
            assert!(
                !st_texts.iter().any(|t| has_cjk(t)),
                "CJK leaked in EN Stats: {st_texts:?}"
            );
            if let Some(w) = st_handle.window() {
                w.close();
            }
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(16));
                st_handle.controller().is_none()
            });
            win.close();
            pump_gtk_for(std::time::Duration::from_millis(25));
        }

        // 2. Chinese mode renders Chinese chrome labels cleanly across Settings/Stats/Editor.
        {
            let _zh = LocaleGuard::enter(Locale::ZhHans);
            let win = libadwaita::ApplicationWindow::builder()
                .default_width(980)
                .default_height(740)
                .build();
            let toggle = gtk4::ToggleButton::new();
            let editor = editor::Editor::new(&worker, &win, &toggle);
            win.set_content(Some(&editor.widget));
            win.present();
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(16));
                win.is_mapped()
            });

            editor.set_root(home.join("root"), || {});
            pump_gtk_for(std::time::Duration::from_millis(30));
            editor.test_open_entry_context_menu(home.join("root/runs"), true);
            let pop = editor.test_context_popover().unwrap();
            let mut ctx_texts = Vec::new();
            collect_visible_labels(&pop.child().unwrap(), &mut ctx_texts);
            assert!(ctx_texts.iter().any(|t| t == "插入路径"), "{ctx_texts:?}");
            assert!(
                ctx_texts.iter().any(|t| t == "在文件管理器中显示"),
                "{ctx_texts:?}"
            );
            editor.dismiss_context_popover();

            let s_handle = SettingsTestHandle::open_full_with_host(
                &win,
                worker.clone(),
                home.clone(),
                config_path.clone(),
                loaded.runtime_settings(),
                loaded.configured_workspaces().clone(),
                loaded.engines.clone(),
                loaded.profiles.clone(),
                |_| {},
                false,
            );
            pump_gtk_for(std::time::Duration::from_millis(30));
            {
                let s_ctrl = s_handle.controller().unwrap();
                for (page, expected) in [
                    ("general", "派发前确认"),
                    ("workspaces", "添加工作区"),
                    ("tools", "默认权限"),
                    ("routing", "执行档位"),
                ] {
                    s_ctrl.set_visible_page(page);
                    pump_gtk_for(std::time::Duration::from_millis(15));
                    let mut texts = Vec::new();
                    collect_visible_labels(s_handle.window().unwrap().upcast_ref(), &mut texts);
                    assert!(
                        texts.iter().any(|t| t == expected),
                        "expected '{expected}' in ZH Settings ({page}): {texts:?}"
                    );
                }
            }
            if let Some(w) = s_handle.window() {
                w.close();
            }
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(16));
                s_handle.controller().is_none()
            });

            let st_handle = StatsTestHandle::open_with_clock(
                worker.clone(),
                vec!["daily".into()],
                now_secs,
                |_| {},
            );
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                st_handle
                    .controller()
                    .is_some_and(|c| !c.is_loading() && c.current_report().is_some())
            });
            let mut st_texts = Vec::new();
            collect_visible_labels(st_handle.window().unwrap().upcast_ref(), &mut st_texts);
            assert!(st_texts.iter().any(|t| t == "全部"), "{st_texts:?}");
            assert!(st_texts.iter().any(|t| t == "一次通过率"), "{st_texts:?}");
            if let Some(w) = st_handle.window() {
                w.close();
            }
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(16));
                st_handle.controller().is_none()
            });
            win.close();
            pump_gtk_for(std::time::Duration::from_millis(25));
            let dummy_ws = WorkspaceOverview {
                id: "daily".into(),
                path: home.join("root"),
                role: Role::L1,
                parent: None,
            };
            let _ = HostOverview {
                workspaces: vec![dummy_ws],
                tasks: Vec::new(),
                sessions: Vec::new(),
                pending_dispatches: Vec::new(),
                batches: Vec::new(),
                locks: Vec::new(),
                undelivered_receipts: Vec::new(),
                diagnostics: Default::default(),
            };
        }

        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
    });
}

#[test]
fn sys_env_proxy_priority_kioslaverc_login_shell_timeout_and_redaction() {
    use std::collections::BTreeMap;
    use std::ffi::OsStr;
    use std::process::Command;
    use std::time::{Duration, Instant};

    // 1. GSettings value mapping: mode != manual -> None; manual maps https->http, socks->socks5 + IPv6 brackets.
    assert!(
        sys_env::desktop_proxy_from_gsettings_values(
            "none",
            Some(("127.0.0.1", 18080)),
            None,
            None,
            None,
            &[],
        )
        .is_none()
    );
    let gs = sys_env::desktop_proxy_from_gsettings_values(
        "manual",
        Some(("127.0.0.1", 18080)),
        Some(("127.0.0.1", 18081)),
        Some(("::1", 11080)),
        Some(("proxy.example.test", 2121)),
        &[
            "*.local".into(),
            "LocalHost".into(),
            "dirty\nentry".into(),
            "   ".into(),
        ],
    )
    .expect("manual GSettings proxy");
    assert_eq!(gs.http.as_deref(), Some("http://127.0.0.1:18080"));
    assert_eq!(gs.https.as_deref(), Some("http://127.0.0.1:18081"));
    assert_eq!(gs.socks.as_deref(), Some("socks5://[::1]:11080"));
    assert_eq!(gs.ftp.as_deref(), Some("http://proxy.example.test:2121"));
    assert_eq!(gs.ignore_hosts, vec!["*.local", "LocalHost"]);

    // Invalid host/port rejected cleanly.
    assert!(sys_env::format_host_port_proxy("http", "127.0.0.1", 0).is_none());
    assert!(sys_env::format_host_port_proxy("http", "127.0.0.1", 70000).is_none());
    assert!(sys_env::format_host_port_proxy("http", "bad host", 18080).is_none());
    assert_eq!(
        sys_env::format_host_port_proxy("socks5", "[::1]", 11080).as_deref(),
        Some("socks5://[::1]:11080")
    );

    // SOCKS-only desktop config falls back HTTP_PROXY and HTTPS_PROXY to socks5.
    let socks_only = sys_env::desktop_proxy_from_gsettings_values(
        "manual",
        None,
        None,
        Some(("::1", 11080)),
        None,
        &[],
    )
    .unwrap();
    let empty_map = BTreeMap::new();
    let socks_resolved = sys_env::resolve_proxy_env(Some(&socks_only), &empty_map, &empty_map);
    assert_eq!(
        socks_resolved.get("HTTP_PROXY").map(String::as_str),
        Some("socks5://[::1]:11080")
    );
    assert_eq!(
        socks_resolved.get("http_proxy").map(String::as_str),
        Some("socks5://[::1]:11080")
    );
    assert_eq!(
        socks_resolved.get("HTTPS_PROXY").map(String::as_str),
        Some("socks5://[::1]:11080")
    );
    assert_eq!(
        socks_resolved.get("https_proxy").map(String::as_str),
        Some("socks5://[::1]:11080")
    );
    assert_eq!(
        socks_resolved.get("ALL_PROXY").map(String::as_str),
        Some("socks5://[::1]:11080")
    );
    assert_eq!(
        socks_resolved.get("all_proxy").map(String::as_str),
        Some("socks5://[::1]:11080")
    );

    // 2. KDE kioslaverc fallback parser.
    assert!(
        sys_env::parse_kioslaverc_proxy(
            "[Proxy Settings]\nProxyType=0\nhttpProxy=http://127.0.0.1 18080\n",
        )
        .is_none()
    );
    let kde_text = "\
[Other]
ProxyType=1

[Proxy Settings]
ProxyType=1
httpProxy=http://127.0.0.1 18080
httpsProxy=https://127.0.0.1 18081
socksProxy=socks://::1 11080
ftpProxy=proxy.example.test:2121
NoProxyFor=intranet.test,LOCALHOST,127.0.0.1,.corp.test
";
    let kde = sys_env::parse_kioslaverc_proxy(kde_text).expect("manual KDE proxy");
    assert_eq!(kde.http.as_deref(), Some("http://127.0.0.1:18080"));
    assert_eq!(kde.https.as_deref(), Some("http://127.0.0.1:18081"));
    assert_eq!(kde.socks.as_deref(), Some("socks5://[::1]:11080"));
    assert_eq!(kde.ftp.as_deref(), Some("http://proxy.example.test:2121"));
    assert_eq!(
        kde.ignore_hosts,
        vec!["intranet.test", "LOCALHOST", "127.0.0.1", ".corp.test"]
    );

    assert!(
        sys_env::parse_kioslaverc_proxy(
            "[Proxy Settings]\nProxyType=1\nReversedException=true\nhttpProxy=127.0.0.1 18080\nNoProxyFor=only.example\n",
        )
        .is_none(),
        "KDE ReversedException=true must not invert routing into a global proxy"
    );

    // 3. Precedence: Desktop > Process > Login + NO_PROXY dedup + loopback protection + dirty filtering.
    let desktop_partial = sys_env::DesktopProxyConfig {
        http: Some("http://127.0.0.1:18080".into()),
        https: None,
        socks: None,
        ftp: None,
        ignore_hosts: vec!["Desk.Local".into(), "127.0.0.1".into()],
    };
    let mut process = BTreeMap::new();
    process.insert("HTTP_PROXY".into(), "http://127.0.0.1:19001".into());
    process.insert("https_proxy".into(), "http://127.0.0.1:19002".into());
    process.insert("NO_PROXY".into(), "desk.local,Proc.Local".into());
    process.insert("no_proxy".into(), "bad\0entry".into());

    let mut login = BTreeMap::new();
    login.insert("HTTP_PROXY".into(), "http://127.0.0.1:19991".into());
    login.insert("HTTPS_PROXY".into(), "http://127.0.0.1:19992".into());
    login.insert("FTP_PROXY".into(), "http://127.0.0.1:19993".into());
    login.insert("NO_PROXY".into(), "proc.local,Login.Local,::1".into());

    let merged = sys_env::resolve_proxy_env(Some(&desktop_partial), &process, &login);
    assert_eq!(
        merged.get("HTTP_PROXY").map(String::as_str),
        Some("http://127.0.0.1:18080")
    );
    assert_eq!(
        merged.get("http_proxy").map(String::as_str),
        Some("http://127.0.0.1:18080")
    );
    assert_eq!(
        merged.get("HTTPS_PROXY").map(String::as_str),
        Some("http://127.0.0.1:19002")
    );
    assert_eq!(
        merged.get("https_proxy").map(String::as_str),
        Some("http://127.0.0.1:19002")
    );
    assert_eq!(
        merged.get("FTP_PROXY").map(String::as_str),
        Some("http://127.0.0.1:19993")
    );
    assert_eq!(
        merged.get("ftp_proxy").map(String::as_str),
        Some("http://127.0.0.1:19993")
    );
    assert!(!merged.contains_key("ALL_PROXY"));
    assert_eq!(
        merged.get("NO_PROXY").map(String::as_str),
        Some("Desk.Local,127.0.0.1,Proc.Local,Login.Local,::1,localhost")
    );
    assert_eq!(merged.get("no_proxy"), merged.get("NO_PROXY"));

    // 4. PATH merging preserves process order and appends unique login entries.
    let merged_path = sys_env::merge_path_env(
        Some(OsStr::new("/usr/bin:/bin")),
        Some("/bin:/opt/tools/bin:/opt/bun/bin"),
    )
    .unwrap();
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&merged_path).collect();
    assert_eq!(
        dirs,
        vec![
            std::path::PathBuf::from("/usr/bin"),
            std::path::PathBuf::from("/bin"),
            std::path::PathBuf::from("/opt/tools/bin"),
            std::path::PathBuf::from("/opt/bun/bin"),
        ]
    );

    // 5. Login shell allowlist, fish/POSIX command + sentinel parsing, and timeout reaping.
    assert_eq!(sys_env::resolve_login_shell(Some("/bin/zsh")), "/bin/zsh");
    assert_eq!(
        sys_env::resolve_login_shell(Some("/usr/bin/fish")),
        "/usr/bin/fish"
    );
    assert_eq!(sys_env::resolve_login_shell(Some("bash")), "/bin/sh");
    assert_eq!(
        sys_env::resolve_login_shell(Some("/usr/bin/python3")),
        "/bin/sh"
    );
    assert_eq!(sys_env::resolve_login_shell(None), "/bin/sh");
    assert_eq!(sys_env::resolve_login_shell(Some("/bin/sh\nrm")), "/bin/sh");

    let fish_cmd = sys_env::build_login_shell_command("/usr/bin/fish");
    assert!(fish_cmd.contains("string join : -- $PATH"));
    assert!(fish_cmd.contains("__ANULUS_LOGIN_ENV_BEGIN__"));
    assert!(fish_cmd.contains("__ANULUS_LOGIN_ENV_END__"));

    let noisy_fish_output = "\
motd banner
__ANULUS_LOGIN_ENV_BEGIN__\0PATH=/stale/bin\0__ANULUS_LOGIN_ENV_END__
__ANULUS_LOGIN_ENV_BEGIN__\0PATH=/opt/local/bin:/opt/bun/bin\0HTTP_PROXY=http://127.0.0.1:18080\0no_proxy=localhost\0IGNORED=secret\0__ANULUS_LOGIN_ENV_END__
";
    let parsed_fish = sys_env::parse_login_env_output(noisy_fish_output);
    assert_eq!(
        parsed_fish.path.as_deref(),
        Some("/opt/local/bin:/opt/bun/bin")
    );
    assert_eq!(
        parsed_fish.proxy_env.get("HTTP_PROXY").map(String::as_str),
        Some("http://127.0.0.1:18080")
    );
    assert_eq!(
        parsed_fish.proxy_env.get("no_proxy").map(String::as_str),
        Some("localhost")
    );
    assert!(!parsed_fish.proxy_env.contains_key("IGNORED"));

    // Live /bin/sh sentinel execution.
    let posix_cmd = sys_env::build_login_shell_command("/bin/sh");
    let mut sh_cmd = Command::new("/bin/sh");
    sh_cmd
        .arg("-c")
        .arg(&posix_cmd)
        .env("PATH", "/usr/bin:/opt/custom/bin")
        .env("HTTP_PROXY", "http://127.0.0.1:18082")
        .env("NO_PROXY", "internal.test");
    let live_out = sys_env::probe_command_with_timeout(&mut sh_cmd, Duration::from_secs(2))
        .expect("sh probe output");
    let parsed_posix = sys_env::parse_login_env_output(&live_out);
    assert_eq!(
        parsed_posix.path.as_deref(),
        Some("/usr/bin:/opt/custom/bin")
    );
    assert_eq!(
        parsed_posix.proxy_env.get("HTTP_PROXY").map(String::as_str),
        Some("http://127.0.0.1:18082")
    );
    assert_eq!(
        parsed_posix.proxy_env.get("NO_PROXY").map(String::as_str),
        Some("internal.test")
    );

    // Timeout enforcement kills hung child cleanly without blocking.
    let mut hung = Command::new("/bin/sh");
    hung.arg("-c").arg("sleep 10");
    let start = Instant::now();
    let timed_out = sys_env::probe_command_with_timeout(&mut hung, Duration::from_millis(120));
    assert!(timed_out.is_none());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "timed-out login shell probe took too long: {:?}",
        start.elapsed()
    );

    // 6. Inherited proxy credential URL is redacted by host RuntimeOutputFilter and GTK error sanitizer.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let l1_dir = root.join("l1");
    let l2_dir = root.join("l2");
    std::fs::create_dir_all(&l1_dir).unwrap();
    std::fs::create_dir_all(&l2_dir).unwrap();
    let config_path = root.join("config.toml");
    std::fs::write(
        &config_path,
        r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[engines.dummy]
program = "/bin/true"
protocol = "acp"

[profiles]
general = [{ engine = "dummy" }]
"#,
    )
    .unwrap();
    let cfg = anulus_core::Config::load(&config_path, root).unwrap();
    let host = anulus_core::AnulusHost::new(
        cfg,
        anulus_core::orchestrator::HostOptions::new(
            "proxy-redact-host",
            std::path::PathBuf::from("/bin/true"),
            root.to_path_buf(),
        ),
    )
    .unwrap();
    let cred_proxy = "http://proxyuser:SuperSecretPass99@127.0.0.1:18080";
    let mut cred_env = BTreeMap::new();
    cred_env.insert("HTTP_PROXY".into(), cred_proxy.into());
    cred_env.insert("http_proxy".into(), cred_proxy.into());
    cred_env.insert("NO_PROXY".into(), "127.0.0.1,localhost,::1".into());
    cred_env.insert("no_proxy".into(), "127.0.0.1,localhost,::1".into());
    host.set_inherited_proxy_env(cred_env).unwrap();
    let filter = host.runtime_output_filter();
    let scrubbed = filter.text(format!(
        "proxy failed via {cred_proxy} with password SuperSecretPass99"
    ));
    assert!(!scrubbed.contains("SuperSecretPass99"), "{scrubbed}");
    assert!(!scrubbed.contains("proxyuser"), "{scrubbed}");
    let sanitized = worker::sanitize_credentials_in_error(format!("connect {cred_proxy} failed"));
    assert!(!sanitized.contains("SuperSecretPass99"), "{sanitized}");
    assert!(!sanitized.contains("proxyuser"), "{sanitized}");
}

#[test]
fn prefs_sessions_backward_compat_and_bounded_eviction() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ui-prefs.json");

    // 1. Legacy v1 ui-prefs.json without `sessions` loads cleanly with zero data loss.
    std::fs::write(
        &path,
        r#"{
  "version": 1,
  "last_manual_engine": "alpha",
  "engines": {
    "alpha": {
      "model_id": "model-a",
      "thought_level_id": "high"
    }
  }
}
"#,
    )
    .unwrap();
    let store = prefs::UiPrefsStore::open_path(Some(path.clone()));
    assert_eq!(store.last_manual_engine().as_deref(), Some("alpha"));
    let eng = store.engine_controls("alpha").unwrap();
    assert_eq!(eng.model_id.as_deref(), Some("model-a"));
    assert_eq!(eng.thought_level_id.as_deref(), Some("high"));
    assert_eq!(store.session_controls("sess_legacy"), None);

    // 2. Saving > MAX_SESSION_PREFS evicts oldest entries while keeping newest 200 across reload.
    for idx in 0..(prefs::MAX_SESSION_PREFS + 15) {
        let sid = format!("sess_{idx:03}");
        let model = format!("m-{idx}");
        let thought = if idx % 2 == 0 { "high" } else { "low" };
        store.save_session_controls(&sid, Some(&model), Some(thought));
    }
    assert_eq!(store.session_controls_len(), prefs::MAX_SESSION_PREFS);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let reloaded = prefs::UiPrefsStore::open_path(Some(path));
    assert_eq!(reloaded.last_manual_engine().as_deref(), Some("alpha"));
    assert_eq!(reloaded.session_controls_len(), prefs::MAX_SESSION_PREFS);
    assert_eq!(reloaded.session_controls("sess_000"), None);
    assert_eq!(reloaded.session_controls("sess_014"), None);
    let kept_first = reloaded.session_controls("sess_015").unwrap();
    assert_eq!(kept_first.model_id.as_deref(), Some("m-15"));
    assert_eq!(kept_first.thought_level_id.as_deref(), Some("low"));
    let kept_last = reloaded
        .session_controls(&format!("sess_{:03}", prefs::MAX_SESSION_PREFS + 14))
        .unwrap();
    assert_eq!(
        kept_last.model_id.as_deref(),
        Some(format!("m-{}", prefs::MAX_SESSION_PREFS + 14).as_str())
    );
}

#[test]
fn xvfb_in_place_reconnect_resume_retry_lock_prefs_and_no_duplicate_on_failure() {
    use anulus_core::{
        Role,
        agent::{EngineSessionId, SessionState},
        orchestrator::{HostOptions, SessionRequest},
        routing::StackCandidate,
    };
    use libadwaita::prelude::{AdwApplicationWindowExt, AdwDialogExt};
    use std::cell::Cell;

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1_dir = root.join("l1");
        let l2_dir = root.join("l2");
        let data_dir = root.join("data");
        for folder in [&home, &l1_dir, &l2_dir, &data_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let spawn_log = root.join("spawns.log");
        let fail_load_flag = root.join("fail-load.flag");
        let mock_sh = root.join("mock-acp-inplace.sh");
        std::fs::write(
            &mock_sh,
            format!(
                r#"#!/bin/sh
echo "spawn" >> {spawn_log:?}
model="sample-v2"
thought="medium"
while IFS= read -r line; do
  rest=${{line#*\"id\":}}
  id=${{rest%%,*}}
  id=${{id%%\}}*}}
  case "$line" in
    *\"method\":\"initialize\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true}}}}}}\n' "$id"
      ;;
    *\"method\":\"session/new\"*)
      model="sample-v2"
      thought="medium"
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"sh-inplace-1","models":{{"currentModelId":"%s"}},"configOptions":[{{"id":"model","category":"model","currentValue":"%s","options":[{{"value":"sample-v2","name":"sample-v2"}},{{"value":"sample-pro","name":"sample-pro"}}]}},{{"id":"thought_level","category":"thought_level","currentValue":"%s","options":[{{"value":"low","name":"low"}},{{"value":"medium","name":"medium"}},{{"value":"high","name":"high"}}]}}]}}}}\n' "$id" "$model" "$model" "$thought"
      ;;
    *\"method\":\"session/load\"*)
      if [ -f {fail_load_flag:?} ]; then
        printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32000,"message":"simulated load failure"}}}}\n' "$id"
        continue
      fi
      model="sample-v2"
      thought="medium"
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"models":{{"currentModelId":"%s"}},"configOptions":[{{"id":"model","category":"model","currentValue":"%s","options":[{{"value":"sample-v2","name":"sample-v2"}},{{"value":"sample-pro","name":"sample-pro"}}]}},{{"id":"thought_level","category":"thought_level","currentValue":"%s","options":[{{"value":"low","name":"low"}},{{"value":"medium","name":"medium"}},{{"value":"high","name":"high"}}]}}]}}}}\n' "$id" "$model" "$model" "$thought"
      ;;
    *\"method\":\"session/set_config_option\"*)
      case "$line" in
        *\"sample-pro\"*) model="sample-pro" ;;
        *\"sample-v2\"*) model="sample-v2" ;;
      esac
      case "$line" in
        *\"high\"*) thought="high" ;;
        *\"low\"*) thought="low" ;;
        *\"medium\"*) thought="medium" ;;
      esac
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"configOptions":[{{"id":"model","category":"model","currentValue":"%s","options":[{{"value":"sample-v2","name":"sample-v2"}},{{"value":"sample-pro","name":"sample-pro"}}]}},{{"id":"thought_level","category":"thought_level","currentValue":"%s","options":[{{"value":"low","name":"low"}},{{"value":"medium","name":"medium"}},{{"value":"high","name":"high"}}]}}]}}}}\n' "$id" "$model" "$thought"
      ;;
    *\"method\":\"session/close\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      exit 0
      ;;
  esac
done
"#
            ),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[engines.acp-inplace]
program = "/bin/sh"
protocol = "acp"
protocol_args = [{mock_sh:?}]

[profiles]
general = [{{ engine = "acp-inplace" }}]
"#
            ),
        )
        .unwrap();

        let cfg = anulus_core::Config::load(&config_path, &home).unwrap();
        let host = std::sync::Arc::new(
            anulus_core::AnulusHost::new(
                cfg,
                HostOptions::new(
                    "inplace-host",
                    PathBuf::from("/usr/bin/false"),
                    repo_root.join("workflow/skills"),
                )
                .with_data_dir(data_dir),
            )
            .unwrap(),
        );

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestInPlaceReconnect")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path.clone(),
                home: home.clone(),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });

        let attached = Rc::new(Cell::new(false));
        window.worker.call(
            {
                let host = host.clone();
                move |state| {
                    state.host = Some(host);
                }
            },
            {
                let attached = attached.clone();
                move |()| attached.set(true)
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            attached.get()
        });

        // Open initial live session and switch it to sample-pro / high.
        let mut req = SessionRequest::new(Role::L2Interactive, "studio", "general");
        req.stack_override.push(StackCandidate {
            engine: "acp-inplace".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let sid = host.open_session(req).unwrap();
        window.test_trigger_refresh();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some_and(|ov| {
                ov.sessions
                    .iter()
                    .any(|s| s.session_id == sid && s.protocol.state == SessionState::Ready)
            })
        });
        window.select(&sid);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window
                .test_stage()
                .test_session_view(&sid)
                .is_some_and(|v| v.test_session_state() == SessionState::Ready)
        });
        let initial_view = window.test_stage().test_session_view(&sid).unwrap();
        initial_view.select_model("sample-pro".into());
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            initial_view.composer().model_label_text() == "sample-pro"
        });
        initial_view.select_thought_level("high".into());
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            initial_view.composer().thought_label_text() == "high"
        });
        // Mutate global engine prefs as if another session chose sample-v2 / low.
        window
            .ui_prefs
            .save_engine_model("acp-inplace", "sample-v2", Some("low"), false);
        assert_eq!(
            window.ui_prefs.session_controls(&sid),
            Some(prefs::EngineControlPref {
                model_id: Some("sample-pro".into()),
                thought_level_id: Some("high".into()),
            })
        );

        // A. Retry while STILL RUNNING with external_id=None (tests list_session_history fallback,
        //    close_for_resume + resume_after_exit, double-click lock, and session prefs carry-over).
        let live_ov = host
            .overview_status()
            .unwrap()
            .sessions
            .into_iter()
            .find(|s| s.session_id == sid)
            .unwrap();
        let spawns_before = std::fs::read_to_string(&spawn_log)
            .unwrap_or_default()
            .lines()
            .count();
        window.test_retry_session(
            &live_ov,
            chat::RetryTarget {
                session_id: sid.clone(),
                external_id: None,
                can_resume: true,
            },
        );
        assert!(
            window.test_is_restarting(&sid),
            "restarting_sessions lock must be held immediately"
        );
        // Immediate duplicate click must be ignored by restarting_sessions lock.
        window.test_retry_session(
            &live_ov,
            chat::RetryTarget {
                session_id: sid.clone(),
                external_id: None,
                can_resume: true,
            },
        );

        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            !window.test_is_restarting(&sid)
                && window
                    .test_stage()
                    .test_session_view(&sid)
                    .is_some_and(|v| {
                        v.test_session_state() == SessionState::Ready
                            && v.composer().model_label_text() == "sample-pro"
                            && v.composer().thought_label_text() == "high"
                    })
        });
        let spawns_after_retry = std::fs::read_to_string(&spawn_log)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(
            spawns_after_retry,
            spawns_before + 1,
            "double-click lock must prevent duplicate restarts"
        );
        let all_sessions_after_retry = host.overview_status().unwrap().sessions;
        assert_eq!(
            all_sessions_after_retry.len(),
            1,
            "in-place retry must never create a duplicate session"
        );
        assert_eq!(all_sessions_after_retry[0].session_id, sid);

        // B. Kill session, then click Resume -> reuses exact same session_id and keeps sample-pro / high.
        host.kill_session(&sid).unwrap();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            host.session_protocol(&sid)
                .is_none_or(|p| p.state == SessionState::Exited || p.exit.is_some())
        });
        let exited_ov = host
            .overview_status()
            .unwrap()
            .sessions
            .into_iter()
            .find(|s| s.session_id == sid)
            .unwrap();
        window.test_resume_session(&exited_ov, EngineSessionId("sh-inplace-1".into()));
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            !window.test_is_restarting(&sid)
                && window
                    .test_stage()
                    .test_session_view(&sid)
                    .is_some_and(|v| {
                        v.test_session_state() == SessionState::Ready
                            && v.composer().model_label_text() == "sample-pro"
                            && v.composer().thought_label_text() == "high"
                    })
        });
        let all_sessions_after_resume = host.overview_status().unwrap().sessions;
        assert_eq!(all_sessions_after_resume.len(), 1);
        assert_eq!(all_sessions_after_resume[0].session_id, sid);

        // B2. Directly exercise resume_after_exit_with_timeout retrying "history session is already running".
        let kill_host = host.clone();
        let kill_sid = sid.clone();
        let delayed_kill = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            let _ = kill_host.kill_session(&kill_sid);
        });
        let resumed_after_retry_id = window::resume_after_exit_with_timeout(
            &host,
            &sid,
            || {
                let mut r = SessionRequest::new(Role::L2Interactive, "studio", "general");
                r.model_override = Some("sample-pro".into());
                r.stack_override.push(StackCandidate {
                    engine: "acp-inplace".into(),
                    model: Some("sample-pro".into()),
                    model_family: None,
                    thought_level: Some("high".into()),
                });
                r
            },
            std::time::Duration::from_secs(6),
        )
        .expect(
            "resume_after_exit_with_timeout must retry past 'history session is already running'",
        );
        delayed_kill.join().unwrap();
        assert_eq!(resumed_after_retry_id, sid);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            host.session_protocol(&sid)
                .is_some_and(|p| p.state == SessionState::Ready)
        });

        // C1. When session/load fails asynchronously, reuse same session_id and surface error banner (zero duplicate sess_...).
        std::fs::write(&fail_load_flag, "1").unwrap();
        let before_fail_ov = host
            .overview_status()
            .unwrap()
            .sessions
            .into_iter()
            .find(|s| s.session_id == sid)
            .unwrap();
        window.test_retry_session(
            &before_fail_ov,
            chat::RetryTarget {
                session_id: sid.clone(),
                external_id: Some(EngineSessionId("sh-inplace-1".into())),
                can_resume: true,
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            !window.test_is_restarting(&sid)
                && window
                    .test_stage()
                    .test_session_view(&sid)
                    .is_some_and(|v| v.error_banner_visible())
        });
        let sessions_after_async_failure = host.overview_status().unwrap().sessions;
        assert!(
            sessions_after_async_failure
                .iter()
                .all(|s| s.session_id == sid),
            "failed load must never create a duplicate session: {:?}",
            sessions_after_async_failure
                .iter()
                .map(|s| &s.session_id)
                .collect::<Vec<_>>()
        );

        // C2. When resume_history_session fails synchronously, NEVER fall back to resume_session to create a duplicate sess_...
        let mut stale_history_entry = host
            .list_session_history(Some("studio"))
            .unwrap()
            .into_iter()
            .find(|entry| entry.session_id == sid)
            .expect("existing history entry for template");
        stale_history_entry.session_id = "sess_missing_from_store".into();
        stale_history_entry.status = anulus_core::HistorySessionStatus::Exited;
        stale_history_entry.external_session_id = Some("sh-inplace-1".into());
        window.test_activate_history_entry(stale_history_entry);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            !window.test_is_restarting("sess_missing_from_store")
                && window.widget.visible_dialog().is_some()
        });
        let sessions_after_sync_failure = host.overview_status().unwrap().sessions;
        assert!(
            sessions_after_sync_failure
                .iter()
                .all(|s| s.session_id == sid),
            "synchronous resume_history_session error must never create a duplicate session: {:?}",
            sessions_after_sync_failure
                .iter()
                .map(|s| &s.session_id)
                .collect::<Vec<_>>()
        );
        if let Some(dialog) = window.widget.visible_dialog() {
            dialog.force_close();
        }

        let cleared = Rc::new(Cell::new(false));
        window.worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn xvfb_missing_overview_sessions_marked_exited_stopped_and_evicted() {
    use anulus_core::{
        AccessMode, HostOverview, ProtocolKind, ProtocolSessionOverview, Role, SessionOverview,
        WorkspaceOverview,
        agent::{PermissionMode, SessionControls, SessionState},
        orchestrator::{HostOptions, SessionRequest},
        routing::StackCandidate,
    };
    use std::cell::Cell;

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1_dir = root.join("l1");
        let l2_dir = root.join("l2");
        for folder in [&home, &l1_dir, &l2_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let mock_sh = root.join("mock-acp-evict.sh");
        std::fs::write(
            &mock_sh,
            r#"#!/bin/sh
while IFS= read -r line; do
  rest=${line#*\"id\":}
  id=${rest%%,*}
  id=${id%%\}*}
  case "$line" in
    *\"method\":\"initialize\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":false}}}\n' "$id"
      ;;
    *\"method\":\"session/new\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"evict-ext","models":{"currentModelId":"m1"}}}\n' "$id"
      ;;
    *\"method\":\"session/close\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      exit 0
      ;;
  esac
done
"#,
        )
        .unwrap();

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[engines.acp-evict]
program = "/bin/sh"
protocol = "acp"
protocol_args = [{mock_sh:?}]

[profiles]
general = [{{ engine = "acp-evict" }}]
"#
            ),
        )
        .unwrap();

        let cfg = anulus_core::Config::load(&config_path, &home).unwrap();
        let host = std::sync::Arc::new(
            anulus_core::AnulusHost::new(
                cfg,
                HostOptions::new(
                    "evict-host",
                    PathBuf::from("/usr/bin/false"),
                    repo_root.join("workflow/skills"),
                ),
            )
            .unwrap(),
        );

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestMissingOverviewCleanup")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path.clone(),
                home: home.clone(),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });

        let attached = Rc::new(Cell::new(false));
        window.worker.call(
            {
                let host = host.clone();
                move |state| {
                    state.host = Some(host);
                }
            },
            {
                let attached = attached.clone();
                move |()| attached.set(true)
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            attached.get()
        });

        let open_one = || {
            let mut req = SessionRequest::new(Role::L2Interactive, "studio", "general");
            req.stack_override.push(StackCandidate {
                engine: "acp-evict".into(),
                model: None,
                model_family: None,
                thought_level: None,
            });
            host.open_session(req).unwrap()
        };
        let sid_active = open_one();
        let sid_inactive = open_one();
        window.test_trigger_refresh();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some_and(|ov| {
                ov.sessions.iter().any(|s| s.session_id == sid_active)
                    && ov.sessions.iter().any(|s| s.session_id == sid_inactive)
            })
        });
        window.select(&sid_inactive);
        window.select(&sid_active);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window
                .test_stage()
                .test_session_view(&sid_active)
                .is_some_and(|v| v.test_has_poll_source())
                && window
                    .test_stage()
                    .test_session_view(&sid_inactive)
                    .is_some_and(|v| v.test_has_poll_source())
        });

        // Render an overview where both sid_active and sid_inactive disappeared and only sess-survivor exists.
        let survivor = SessionOverview {
            session_id: "sess-survivor".into(),
            label: Some("Survivor".into()),
            title: None,
            brief_version: None,
            role: Role::L2Interactive,
            workspace: "studio".into(),
            cwd: l2_dir.clone(),
            engine: "acp-evict".into(),
            model: Some("m1".into()),
            requested_model: None,
            job_id: None,
            task_id: None,
            governance_workspace: None,
            parent_session_id: None,
            parent_job_id: None,
            handoff_origin: None,
            batch_id: None,
            waiting_reply: false,
            protocol: ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state: SessionState::Ready,
                pending_approvals: Vec::new(),
                pending_inbox_count: 0,
                queued_user_turns: Vec::new(),
                permission_mode: PermissionMode::Interactive,
                access_mode: AccessMode::Write,
                permission_locked: false,
                can_switch_permission_live: true,
                controls: SessionControls::default(),
                active_turn: None,
                capabilities: None,
                engine_session_id: None,
                exit: None,
            },
        };
        window.test_render_overview(HostOverview {
            workspaces: vec![
                WorkspaceOverview {
                    id: "daily".into(),
                    path: l1_dir,
                    role: Role::L1,
                    parent: None,
                },
                WorkspaceOverview {
                    id: "studio".into(),
                    path: l2_dir,
                    role: Role::L2Interactive,
                    parent: None,
                },
            ],
            tasks: Vec::new(),
            sessions: vec![survivor],
            pending_dispatches: Vec::new(),
            batches: Vec::new(),
            locks: Vec::new(),
            undelivered_receipts: Vec::new(),
            diagnostics: Default::default(),
        });

        assert!(
            window
                .test_stage()
                .test_session_view(&sid_inactive)
                .is_none(),
            "disappeared non-active session view must be torn down and removed"
        );
        let active_view = window
            .test_stage()
            .test_session_view(&sid_active)
            .expect("disappeared active view stays readable until deselected");
        assert!(
            active_view.test_is_exited(),
            "disappeared active view must be marked exited"
        );
        assert!(
            !active_view.test_has_poll_source(),
            "disappeared active view must stop polling"
        );

        // Switching to survivor immediately evicts the previously active disappeared view.
        window.select("sess-survivor");
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            window.test_stage().test_session_view(&sid_active).is_none()
        });

        let cleared = Rc::new(Cell::new(false));
        window.worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn xvfb_auto_approve_hidden_approvals_and_session_usage_isolation() {
    use anulus_core::{
        AccessMode, HostSessionEvent, ProtocolKind, ProtocolSessionOverview, Role, SessionOverview,
        agent::{
            AgentEvent, ApprovalDisposition, ApprovalId, ApprovalOption, ApprovalOptionKind,
            ApprovalRequest, PermissionMode, SessionControls, SessionState, TurnId, TurnStatus,
            TurnUsage, UsageScope,
        },
    };

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let worker = worker::Worker::new();

        let view = chat::ChatSessionView::new(
            &worker,
            "sess-auto-usage".into(),
            ws.clone(),
            ws.clone(),
            chat::ChatSessionCallbacks::noop(),
        );
        let auto_overview = SessionOverview {
            session_id: "sess-auto-usage".into(),
            label: None,
            title: None,
            brief_version: None,
            role: Role::L2Interactive,
            workspace: "studio".into(),
            cwd: ws,
            engine: "acp-mock".into(),
            model: Some("m1".into()),
            requested_model: None,
            job_id: None,
            task_id: None,
            governance_workspace: None,
            parent_session_id: None,
            parent_job_id: None,
            handoff_origin: None,
            batch_id: None,
            waiting_reply: false,
            protocol: ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state: SessionState::Ready,
                pending_approvals: Vec::new(),
                pending_inbox_count: 0,
                queued_user_turns: Vec::new(),
                permission_mode: PermissionMode::AutoApprove,
                access_mode: AccessMode::Write,
                permission_locked: false,
                can_switch_permission_live: true,
                controls: SessionControls::default(),
                active_turn: None,
                capabilities: None,
                engine_session_id: None,
                exit: None,
            },
        };
        view.sync_overview(&auto_overview);
        assert_eq!(view.test_permission_mode(), PermissionMode::AutoApprove);

        // 1. AutoApprove + AllowOnce: hidden silently, does not enter AwaitingApproval, Allowed leaves no row or dirty transcript.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnStarted {
            turn: TurnId(1),
        }));
        assert!(!view.test_transcript_dirty());
        view.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalRequested(
            ApprovalRequest {
                id: ApprovalId(101),
                turn: TurnId(1),
                item: None,
                title: Some("run echo ok".into()),
                options: vec![
                    ApprovalOption {
                        kind: ApprovalOptionKind::AllowOnce,
                        label: "Allow once".into(),
                    },
                    ApprovalOption {
                        kind: ApprovalOptionKind::RejectOnce,
                        label: "Deny".into(),
                    },
                ],
            },
        )));
        assert_eq!(
            view.test_session_state(),
            SessionState::Running,
            "AutoApprove AllowOnce request must not enter AwaitingApproval"
        );
        assert!(
            view.turn_card(TurnId(1))
                .unwrap()
                .approval_row(ApprovalId(101))
                .is_none()
        );
        assert!(!view.test_transcript_dirty());

        view.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalResolved {
            id: ApprovalId(101),
            disposition: ApprovalDisposition::Allowed,
        }));
        assert!(
            view.turn_card(TurnId(1))
                .unwrap()
                .approval_row(ApprovalId(101))
                .is_none()
        );
        assert!(!view.test_transcript_dirty());

        // 2. AutoApprove + AllowOnce resolved as Denied: reveals resolved terminal row and marks transcript dirty.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalRequested(
            ApprovalRequest {
                id: ApprovalId(102),
                turn: TurnId(1),
                item: None,
                title: Some("blocked tool".into()),
                options: vec![ApprovalOption {
                    kind: ApprovalOptionKind::AllowOnce,
                    label: "Allow once".into(),
                }],
            },
        )));
        assert!(
            view.turn_card(TurnId(1))
                .unwrap()
                .approval_row(ApprovalId(102))
                .is_none()
        );
        view.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalResolved {
            id: ApprovalId(102),
            disposition: ApprovalDisposition::Denied,
        }));
        assert!(
            view.turn_card(TurnId(1))
                .unwrap()
                .approval_row(ApprovalId(102))
                .is_some(),
            "non-Allowed terminal disposition must reveal approval row"
        );
        assert!(view.test_transcript_dirty());
        assert!(view.transcript_json_snapshot().contains("blocked tool"));

        // 3. AutoApprove + ONLY AllowAlways (no AllowOnce): shown visibly and enters AwaitingApproval.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalRequested(
            ApprovalRequest {
                id: ApprovalId(103),
                turn: TurnId(1),
                item: None,
                title: Some("permanent permission".into()),
                options: vec![ApprovalOption {
                    kind: ApprovalOptionKind::AllowAlways,
                    label: "Always allow".into(),
                }],
            },
        )));
        assert_eq!(view.test_session_state(), SessionState::AwaitingApproval);
        assert!(
            view.turn_card(TurnId(1))
                .unwrap()
                .approval_row(ApprovalId(103))
                .is_some()
        );
        view.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalResolved {
            id: ApprovalId(103),
            disposition: ApprovalDisposition::Allowed,
        }));
        assert_eq!(view.test_session_state(), SessionState::Running);

        // 4. UsageScope::Session must NOT overwrite per-turn usage in UsageUpdated or TurnFinished.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::UsageUpdated {
            turn: Some(TurnId(1)),
            usage: TurnUsage {
                input: Some(100),
                output: Some(50),
                cache_read: None,
                cache_write: None,
                reasoning: None,
                total: Some(150),
                cost: None,
                scope: UsageScope::Turn,
            },
        }));
        view.apply_event(HostSessionEvent::Agent(AgentEvent::UsageUpdated {
            turn: Some(TurnId(1)),
            usage: TurnUsage {
                input: Some(90_000),
                output: Some(8_765),
                cache_read: None,
                cache_write: None,
                reasoning: None,
                total: Some(98_765),
                cost: None,
                scope: UsageScope::Session,
            },
        }));
        view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnFinished {
            turn: TurnId(1),
            status: TurnStatus::Completed,
            usage: Some(TurnUsage {
                input: Some(91_000),
                output: Some(8_999),
                cache_read: None,
                cache_write: None,
                reasoning: None,
                total: Some(99_999),
                cost: None,
                scope: UsageScope::Session,
            }),
            resolved_model: Some(anulus_core::agent::ModelId("m1".into())),
        }));
        let snap1 = view.turn_card(TurnId(1)).unwrap().snapshot();
        assert_eq!(snap1.usage.as_ref().and_then(|u| u.total), Some(150));

        // Turn 2 with ONLY Session-scoped usage keeps per-turn footer usage empty.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnStarted {
            turn: TurnId(2),
        }));
        view.apply_event(HostSessionEvent::Agent(AgentEvent::UsageUpdated {
            turn: Some(TurnId(2)),
            usage: TurnUsage {
                input: Some(50_000),
                output: Some(5_555),
                cache_read: None,
                cache_write: None,
                reasoning: None,
                total: Some(55_555),
                cost: None,
                scope: UsageScope::Session,
            },
        }));
        view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnFinished {
            turn: TurnId(2),
            status: TurnStatus::Completed,
            usage: Some(TurnUsage {
                input: Some(50_000),
                output: Some(5_555),
                cache_read: None,
                cache_write: None,
                reasoning: None,
                total: Some(55_555),
                cost: None,
                scope: UsageScope::Session,
            }),
            resolved_model: Some(anulus_core::agent::ModelId("m1".into())),
        }));
        let snap2 = view.turn_card(TurnId(2)).unwrap().snapshot();
        assert!(
            snap2.usage.is_none(),
            "session-scoped cumulative usage must not populate per-turn footer"
        );

        view.teardown();
    });
}

#[test]
fn xvfb_control_restore_and_permission_switch_serialize_before_submit_turn() {
    use anulus_core::{
        HostSessionEvent, ProtocolPermissionMode, Role,
        agent::{AgentEvent, ExitOutcome, PermissionMode, SessionState},
        orchestrator::{HostOptions, SessionRequest},
        routing::StackCandidate,
    };
    use std::cell::Cell;
    use std::sync::{Arc, Condvar, Mutex};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1_dir = root.join("l1");
        let l2_dir = root.join("l2");
        for folder in [&home, &l1_dir, &l2_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let rpc_log = root.join("rpc-order.log");
        let mock_sh = root.join("mock-acp-serial.sh");
        std::fs::write(
            &mock_sh,
            format!(
                r#"#!/bin/sh
model="sample-v2"
thought="medium"
while IFS= read -r line; do
  rest=${{line#*\"id\":}}
  id=${{rest%%,*}}
  id=${{id%%\}}*}}
  case "$line" in
    *\"method\":\"initialize\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":false}}}}}}\n' "$id"
      ;;
    *\"method\":\"session/new\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"sh-serial-1","models":{{"currentModelId":"%s"}},"configOptions":[{{"id":"model","category":"model","currentValue":"%s","options":[{{"value":"sample-v2","name":"sample-v2"}},{{"value":"sample-pro","name":"sample-pro"}}]}},{{"id":"thought_level","category":"thought_level","currentValue":"%s","options":[{{"value":"low","name":"low"}},{{"value":"medium","name":"medium"}},{{"value":"high","name":"high"}}]}}]}}}}\n' "$id" "$model" "$model" "$thought"
      ;;
    *\"method\":\"session/set_config_option\"*)
      sleep 0.12
      case "$line" in
        *\"sample-pro\"*) model="sample-pro"; echo "set_model:sample-pro" >> {rpc_log:?} ;;
        *\"sample-v2\"*) model="sample-v2"; echo "set_model:sample-v2" >> {rpc_log:?} ;;
      esac
      case "$line" in
        *\"high\"*) thought="high"; echo "set_thought:high" >> {rpc_log:?} ;;
        *\"low\"*) thought="low"; echo "set_thought:low" >> {rpc_log:?} ;;
        *\"medium\"*) thought="medium"; echo "set_thought:medium" >> {rpc_log:?} ;;
      esac
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"configOptions":[{{"id":"model","category":"model","currentValue":"%s","options":[{{"value":"sample-v2","name":"sample-v2"}},{{"value":"sample-pro","name":"sample-pro"}}]}},{{"id":"thought_level","category":"thought_level","currentValue":"%s","options":[{{"value":"low","name":"low"}},{{"value":"medium","name":"medium"}},{{"value":"high","name":"high"}}]}}]}}}}\n' "$id" "$model" "$thought"
      ;;
    *\"method\":\"session/prompt\"*)
      echo "prompt:$model:$thought" >> {rpc_log:?}
      printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"sh-serial-1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"ack"}}}}}}}}\n'
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$id"
      ;;
    *\"method\":\"session/close\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      exit 0
      ;;
  esac
done
"#
            ),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[engines.acp-serial]
program = "/bin/sh"
protocol = "acp"
protocol_args = [{mock_sh:?}]

[profiles]
general = [{{ engine = "acp-serial" }}]
"#
            ),
        )
        .unwrap();

        let cfg = anulus_core::Config::load(&config_path, &home).unwrap();
        let host = Arc::new(
            anulus_core::AnulusHost::new(
                cfg,
                HostOptions::new(
                    "serial-host",
                    PathBuf::from("/usr/bin/false"),
                    repo_root.join("workflow/skills"),
                ),
            )
            .unwrap(),
        );
        let worker = worker::Worker::new();
        let attached = Rc::new(Cell::new(false));
        worker.call(
            {
                let host = host.clone();
                move |state| {
                    state.host = Some(host);
                }
            },
            {
                let attached = attached.clone();
                move |()| attached.set(true)
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            attached.get()
        });

        let prefs_store = Rc::new(prefs::UiPrefsStore::in_memory());
        prefs_store.save_engine_model("acp-serial", "sample-pro", Some("high"), false);

        let mut req = SessionRequest::new(Role::L2Interactive, "studio", "general");
        req.stack_override.push(StackCandidate {
            engine: "acp-serial".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let sid = host.open_session(req).unwrap();

        let view = chat::ChatSessionView::new_with_init(
            &worker,
            chat::ChatSessionInit {
                session_id: sid.clone(),
                engine: "acp-serial".into(),
                cwd: l2_dir,
                home,
                job_id: None,
                requested_model: None,
                is_resumed: false,
                ui_prefs: prefs_store,
            },
            chat::ChatSessionCallbacks::noop(),
        );

        // Wait until model preference restoration is actively in flight, then submit immediately.
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(10));
            view.test_restoring_prefs_in_flight()
        });
        view.composer().set_text_and_focus_end("hello serialized");
        assert!(view.composer().submit_current());
        assert_eq!(
            view.test_pending_submit_count(),
            1,
            "submit while control restore is in flight must queue in pending_submits"
        );

        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            std::fs::read_to_string(&rpc_log)
                .unwrap_or_default()
                .lines()
                .any(|line| line.starts_with("prompt:"))
                && view.test_session_state() == SessionState::Ready
        });
        let lines: Vec<String> = std::fs::read_to_string(&rpc_log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            lines,
            vec![
                "set_model:sample-pro",
                "set_thought:high",
                "prompt:sample-pro:high",
            ],
            "model and thought restore must strictly complete before submit_turn"
        );

        // B. Rapid ordered permission switching + submit serialization while worker is temporarily gated.
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        {
            let gate = gate.clone();
            let entered = entered.clone();
            worker.post(move |_| {
                {
                    let mut e = entered.0.lock().unwrap();
                    *e = true;
                    entered.1.notify_all();
                }
                let mut open = gate.0.lock().unwrap();
                while !*open {
                    open = gate.1.wait(open).unwrap();
                }
            });
        }
        {
            let mut e = entered.0.lock().unwrap();
            while !*e {
                e = entered.1.wait(e).unwrap();
            }
        }
        view.select_permission_mode(ProtocolPermissionMode::AutoApprove);
        view.select_permission_mode(ProtocolPermissionMode::Interactive);
        view.select_permission_mode(ProtocolPermissionMode::AutoApprove);
        assert!(view.test_permission_in_flight());
        view.composer().set_text_and_focus_end("after perm queue");
        assert!(view.composer().submit_current());
        assert_eq!(view.test_pending_submit_count(), 1);
        {
            let mut open = gate.0.lock().unwrap();
            *open = true;
            gate.1.notify_all();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !view.test_permission_in_flight()
                && view.test_pending_submit_count() == 0
                && std::fs::read_to_string(&rpc_log)
                    .unwrap_or_default()
                    .lines()
                    .filter(|l| l.starts_with("prompt:"))
                    .count()
                    == 2
                && view.test_session_state() == SessionState::Ready
        });
        assert_eq!(
            view.test_permission_mode(),
            PermissionMode::AutoApprove,
            "ordered permission queue must settle on final requested mode"
        );
        assert_eq!(
            host.session_protocol(&sid).unwrap().permission_mode,
            PermissionMode::AutoApprove
        );

        // C. Session exit while a submit is queued recovers draft and shows error banner.
        let gate2 = Arc::new((Mutex::new(false), Condvar::new()));
        let entered2 = Arc::new((Mutex::new(false), Condvar::new()));
        {
            let gate2 = gate2.clone();
            let entered2 = entered2.clone();
            worker.post(move |_| {
                {
                    let mut e = entered2.0.lock().unwrap();
                    *e = true;
                    entered2.1.notify_all();
                }
                let mut open = gate2.0.lock().unwrap();
                while !*open {
                    open = gate2.1.wait(open).unwrap();
                }
            });
        }
        {
            let mut e = entered2.0.lock().unwrap();
            while !*e {
                e = entered2.1.wait(e).unwrap();
            }
        }
        view.select_permission_mode(ProtocolPermissionMode::Interactive);
        assert!(view.test_permission_in_flight());
        view.composer()
            .set_text_and_focus_end("recover pending draft on exit");
        assert!(view.composer().submit_current());
        assert_eq!(view.test_pending_submit_count(), 1);
        assert!(view.composer().text().is_empty());

        view.apply_event(HostSessionEvent::Agent(AgentEvent::Exited(ExitOutcome {
            code: Some(1),
            signal: None,
            requested: false,
            group_reaped: false,
        })));
        assert_eq!(view.test_pending_submit_count(), 0);
        assert!(view.error_banner_visible());
        assert_eq!(
            view.composer().text(),
            "recover pending draft on exit",
            "exiting while submit is queued must recover unedited draft"
        );
        {
            let mut open = gate2.0.lock().unwrap();
            *open = true;
            gate2.1.notify_all();
        }

        view.teardown();
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
    });
}

#[test]
fn sys_env_relocatable_gsettings_truncated_sentinel_and_kde_reversed_exception() {
    use std::{collections::BTreeMap, process::Command};

    // 1. R3-2: Truncated login shell frames missing LOGIN_ENV_END must be discarded completely.
    let truncated_only =
        "__ANULUS_LOGIN_ENV_BEGIN__\0PATH=/opt/trunc/bin\0HTTP_PROXY=http://127.0.0.1:18080\0";
    assert_eq!(
        sys_env::parse_login_env_output(truncated_only),
        sys_env::LoginEnvSnapshot::default(),
        "truncated frame without LOGIN_ENV_END must return default empty snapshot"
    );
    let trailing_truncated = "\
__ANULUS_LOGIN_ENV_BEGIN__\0PATH=/opt/old/bin\0__ANULUS_LOGIN_ENV_END__
__ANULUS_LOGIN_ENV_BEGIN__\0PATH=/opt/cut/bin\0HTTP_PROXY=http://127.0.0.1:18081\0";
    assert_eq!(
        sys_env::parse_login_env_output(trailing_truncated),
        sys_env::LoginEnvSnapshot::default(),
        "latest begin marker without matching end marker must be rejected"
    );

    // 2. R3-3: KDE kioslaverc ReversedException=true (or 1) must return None to preserve routing semantics.
    for reversed_flag in ["true", "True", "1"] {
        let cfg = format!(
            "[Proxy Settings]\nProxyType=1\nReversedException={reversed_flag}\nhttpProxy=http://127.0.0.1 18080\nhttpsProxy=https://127.0.0.1 18081\nNoProxyFor=only-proxy.example\n"
        );
        assert!(
            sys_env::parse_kioslaverc_proxy(&cfg).is_none(),
            "ReversedException={reversed_flag} must return None instead of global proxy"
        );
    }
    let normal_kde = sys_env::parse_kioslaverc_proxy(
        "[Proxy Settings]\nProxyType=1\nReversedException=false\nhttpProxy=http://127.0.0.1 18080\nNoProxyFor=bypass.example\n",
    )
    .expect("ReversedException=false keeps standard manual proxy");
    assert_eq!(normal_kde.http.as_deref(), Some("http://127.0.0.1:18080"));
    assert_eq!(normal_kde.ignore_hosts, vec!["bypass.example"]);

    // Verify fallback precedence when desktop proxy is rejected due to ReversedException=true.
    let mut process_env = BTreeMap::new();
    process_env.insert("HTTP_PROXY".into(), "http://127.0.0.1:19001".into());
    let resolved = sys_env::resolve_proxy_env(None, &process_env, &BTreeMap::new());
    assert_eq!(
        resolved.get("HTTP_PROXY").map(String::as_str),
        Some("http://127.0.0.1:19001")
    );

    // 3. R3-1: Relocatable GSettings schemas (missing `path`) must never trigger GLib SIGABRT.
    let compiler_available = Command::new("glib-compile-schemas")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    if compiler_available {
        let dir = tempfile::tempdir().unwrap();

        // 3a. Relocatable root schema (`org.gnome.system.proxy` without `path` attribute).
        let reloc_root_dir = dir.path().join("reloc-root");
        std::fs::create_dir_all(&reloc_root_dir).unwrap();
        std::fs::write(
            reloc_root_dir.join("org.gnome.system.proxy.gschema.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<schemalist>
  <schema id="org.gnome.system.proxy">
    <key name="mode" type="s">
      <default>'manual'</default>
    </key>
    <key name="ignore-hosts" type="as">
      <default>['localhost']</default>
    </key>
  </schema>
</schemalist>
"#,
        )
        .unwrap();
        let compile_root = Command::new("glib-compile-schemas")
            .arg(&reloc_root_dir)
            .output()
            .expect("invoke glib-compile-schemas on relocatable root schema");
        assert!(
            compile_root.status.success(),
            "glib-compile-schemas failed: {}",
            String::from_utf8_lossy(&compile_root.stderr)
        );
        let reloc_source = gio::SettingsSchemaSource::from_directory(&reloc_root_dir, None, false)
            .expect("load compiled relocatable root schema source");
        let looked_up = reloc_source
            .lookup("org.gnome.system.proxy", true)
            .expect("relocatable schema present in source");
        assert!(
            looked_up.path().is_none(),
            "test schema must be relocatable (no fixed path)"
        );
        assert!(
            sys_env::read_gnome_gsettings_proxy_from_source(&reloc_source).is_none(),
            "relocatable root schema must return None without crashing"
        );

        // 3b. Fixed-path root (`mode = 'manual'`) with a relocatable `http` child and a fixed-path `https` child.
        let mixed_dir = dir.path().join("mixed-children");
        std::fs::create_dir_all(&mixed_dir).unwrap();
        std::fs::write(
            mixed_dir.join("org.gnome.system.proxy.gschema.xml"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<schemalist>
  <schema id="org.gnome.system.proxy" path="/org/gnome/system/proxy/">
    <key name="mode" type="s">
      <default>'manual'</default>
    </key>
    <key name="ignore-hosts" type="as">
      <default>['*.corp.test']</default>
    </key>
  </schema>
  <schema id="org.gnome.system.proxy.http">
    <key name="host" type="s">
      <default>'127.0.0.1'</default>
    </key>
    <key name="port" type="i">
      <default>18080</default>
    </key>
  </schema>
  <schema id="org.gnome.system.proxy.https" path="/org/gnome/system/proxy/https/">
    <key name="host" type="s">
      <default>'127.0.0.1'</default>
    </key>
    <key name="port" type="i">
      <default>18081</default>
    </key>
  </schema>
</schemalist>
"#,
        )
        .unwrap();
        let compile_mixed = Command::new("glib-compile-schemas")
            .arg(&mixed_dir)
            .output()
            .expect("invoke glib-compile-schemas on mixed schemas");
        assert!(
            compile_mixed.status.success(),
            "glib-compile-schemas failed: {}",
            String::from_utf8_lossy(&compile_mixed.stderr)
        );
        let mixed_source = gio::SettingsSchemaSource::from_directory(&mixed_dir, None, false)
            .expect("load compiled mixed schema source");
        assert!(
            mixed_source
                .lookup("org.gnome.system.proxy.http", true)
                .expect("relocatable http child")
                .path()
                .is_none()
        );
        let parsed =
            sys_env::read_gnome_gsettings_proxy_from_source_with_memory_backend(&mixed_source)
                .expect("fixed-path root must succeed while skipping relocatable child");
        assert!(
            parsed.http.is_none(),
            "relocatable http child schema must be skipped safely"
        );
        assert_eq!(parsed.https.as_deref(), Some("http://127.0.0.1:18081"));
        assert_eq!(parsed.ignore_hosts, vec!["*.corp.test"]);
    }
}

#[test]
fn xvfb_retry_with_known_external_id_never_creates_duplicate_session() {
    use anulus_core::{
        Role,
        agent::{EngineSessionId, SessionState},
        orchestrator::{HostOptions, SessionRequest},
        routing::StackCandidate,
    };
    use libadwaita::prelude::{AdwApplicationWindowExt, AdwDialogExt, AlertDialogExt};
    use std::cell::Cell;

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1_dir = root.join("l1");
        let l2_dir = root.join("l2");
        let data_dir = root.join("data");
        for folder in [&home, &l1_dir, &l2_dir, &data_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();

        let mock_no_resume = root.join("mock-acp-no-resume.sh");
        std::fs::write(
            &mock_no_resume,
            r#"#!/bin/sh
while IFS= read -r line; do
  rest=${line#*\"id\":}
  id=${rest%%,*}
  id=${id%%\}*}
  case "$line" in
    *\"method\":\"initialize\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":false}}}\n' "$id"
      ;;
    *\"method\":\"session/new\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"ext-no-resume-1","models":{"currentModelId":"m1"}}}\n' "$id"
      ;;
    *\"method\":\"session/close\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      exit 0
      ;;
  esac
done
"#,
        )
        .unwrap();

        let mock_resumable = root.join("mock-acp-resumable.sh");
        std::fs::write(
            &mock_resumable,
            r#"#!/bin/sh
while IFS= read -r line; do
  rest=${line#*\"id\":}
  id=${rest%%,*}
  id=${id%%\}*}
  case "$line" in
    *\"method\":\"initialize\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}\n' "$id"
      ;;
    *\"method\":\"session/new\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"ext-mem-only-1","models":{"currentModelId":"m1"}}}\n' "$id"
      ;;
    *\"method\":\"session/close\"*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      exit 0
      ;;
  esac
done
"#,
        )
        .unwrap();

        let mock_fail_first = root.join("mock-acp-fail-first.sh");
        let fail_first_flag = root.join("fail-first.flag");
        std::fs::write(&fail_first_flag, "1").unwrap();
        std::fs::write(
            &mock_fail_first,
            format!(
                r#"#!/bin/sh
if [ -f {fail_first_flag:?} ]; then
  rm -f {fail_first_flag:?}
  exit 1
fi
while IFS= read -r line; do
  rest=${{line#*\"id\":}}
  id=${{rest%%,*}}
  id=${{id%%\}}*}}
  case "$line" in
    *\"method\":\"initialize\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true}}}}}}\n' "$id"
      ;;
    *\"method\":\"session/new\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"ext-reopened-1","models":{{"currentModelId":"m1"}}}}}}\n' "$id"
      ;;
    *\"method\":\"session/close\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      exit 0
      ;;
  esac
done
"#
            ),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[engines.acp-no-resume]
program = "/bin/sh"
protocol = "acp"
protocol_args = [{mock_no_resume:?}]

[engines.acp-resumable]
program = "/bin/sh"
protocol = "acp"
protocol_args = [{mock_resumable:?}]

[engines.acp-fail-first]
program = "/bin/sh"
protocol = "acp"
protocol_args = [{mock_fail_first:?}]

[profiles]
general = [{{ engine = "acp-no-resume" }}]
"#
            ),
        )
        .unwrap();

        // Case 1 (R2-1a): Session has external ID in memory & history, but engine declares
        // load_session=false && resume_session=false -> retry MUST NOT open a duplicate session.
        let cfg1 = anulus_core::Config::load(&config_path, &home).unwrap();
        let host_with_history = std::sync::Arc::new(
            anulus_core::AnulusHost::new(
                cfg1,
                HostOptions::new(
                    "r2-1a-host",
                    PathBuf::from("/usr/bin/false"),
                    repo_root.join("workflow/skills"),
                )
                .with_data_dir(data_dir),
            )
            .unwrap(),
        );
        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestR2NoDuplicate")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path.clone(),
                home: home.clone(),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });
        let attached = Rc::new(Cell::new(false));
        window.worker.call(
            {
                let host = host_with_history.clone();
                move |state| state.host = Some(host)
            },
            {
                let attached = attached.clone();
                move |()| attached.set(true)
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            attached.get()
        });

        let mut req1 = SessionRequest::new(Role::L2Interactive, "studio", "general");
        req1.stack_override.push(StackCandidate {
            engine: "acp-no-resume".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let sid_no_resume = host_with_history.open_session(req1).unwrap();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            host_with_history
                .session_protocol(&sid_no_resume)
                .is_some_and(|p| p.state == SessionState::Ready && p.engine_session_id.is_some())
        });
        let ov_no_resume = host_with_history
            .overview_status()
            .unwrap()
            .sessions
            .into_iter()
            .find(|s| s.session_id == sid_no_resume)
            .unwrap();
        assert!(
            ov_no_resume
                .protocol
                .capabilities
                .as_ref()
                .is_some_and(|cap| !cap.load_session && !cap.resume_session)
        );
        window.test_retry_session(
            &ov_no_resume,
            chat::RetryTarget {
                session_id: sid_no_resume.clone(),
                external_id: Some(EngineSessionId("ext-no-resume-1".into())),
                can_resume: false,
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !window.test_is_restarting(&sid_no_resume) && window.widget.visible_dialog().is_some()
        });
        let alert1 = window
            .widget
            .visible_dialog()
            .unwrap()
            .downcast::<libadwaita::AlertDialog>()
            .expect("resume unavailable alert dialog");
        assert_eq!(
            alert1.heading().as_deref(),
            Some(i18n::text(i18n::Key::GenericError))
        );
        assert_eq!(
            alert1.body().as_str(),
            i18n::text(i18n::Key::ChatErrResumeUnavailable)
        );
        alert1.force_close();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            window.widget.visible_dialog().is_none()
        });
        let sessions_1a = host_with_history.overview_status().unwrap().sessions;
        assert_eq!(
            sessions_1a.len(),
            1,
            "known external ID with unsupported resume capability must create zero new sessions"
        );
        assert_eq!(sessions_1a[0].session_id, sid_no_resume);

        // Positive control: a session that NEVER obtained an external_session_id (failed before Ready)
        // is still allowed to reopen via open_session.
        let mut req_fail = SessionRequest::new(Role::L2Interactive, "studio", "general");
        req_fail.stack_override.push(StackCandidate {
            engine: "acp-fail-first".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let sid_never_ready = host_with_history.open_session(req_fail).unwrap();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            host_with_history
                .session_protocol(&sid_never_ready)
                .is_some_and(|p| p.state == SessionState::Exited || p.exit.is_some())
        });
        let ov_never_ready = host_with_history
            .overview_status()
            .unwrap()
            .sessions
            .into_iter()
            .find(|s| s.session_id == sid_never_ready)
            .unwrap();
        assert!(ov_never_ready.protocol.engine_session_id.is_none());
        window.test_retry_session(
            &ov_never_ready,
            chat::RetryTarget {
                session_id: sid_never_ready.clone(),
                external_id: None,
                can_resume: false,
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            !window.test_is_restarting(&sid_never_ready)
                && host_with_history
                    .overview_status()
                    .unwrap()
                    .sessions
                    .iter()
                    .any(|s| {
                        s.engine == "acp-fail-first"
                            && s.session_id != sid_never_ready
                            && s.protocol.state == SessionState::Ready
                    })
        });

        // Case 2 (R2-1b): Engine supports resume & session has external ID in memory, but host has
        // NO history store (list_session_history returns empty) -> retry MUST NOT open duplicate session.
        let cfg2 = anulus_core::Config::load(&config_path, &home).unwrap();
        let host_no_history = std::sync::Arc::new(
            anulus_core::AnulusHost::new(
                cfg2,
                HostOptions::new(
                    "r2-1b-host",
                    PathBuf::from("/usr/bin/false"),
                    repo_root.join("workflow/skills"),
                ),
            )
            .unwrap(),
        );
        let attached2 = Rc::new(Cell::new(false));
        window.worker.call(
            {
                let host = host_no_history.clone();
                move |state| state.host = Some(host)
            },
            {
                let attached2 = attached2.clone();
                move |()| attached2.set(true)
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            attached2.get()
        });

        let mut req2 = SessionRequest::new(Role::L2Interactive, "studio", "general");
        req2.stack_override.push(StackCandidate {
            engine: "acp-resumable".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let sid_no_hist = host_no_history.open_session(req2).unwrap();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            host_no_history
                .session_protocol(&sid_no_hist)
                .is_some_and(|p| p.state == SessionState::Ready && p.engine_session_id.is_some())
        });
        assert!(
            host_no_history
                .list_session_history(Some("studio"))
                .unwrap()
                .is_empty()
        );
        let ov_no_hist = host_no_history
            .overview_status()
            .unwrap()
            .sessions
            .into_iter()
            .find(|s| s.session_id == sid_no_hist)
            .unwrap();
        window.test_retry_session(
            &ov_no_hist,
            chat::RetryTarget {
                session_id: sid_no_hist.clone(),
                external_id: Some(EngineSessionId("ext-mem-only-1".into())),
                can_resume: true,
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !window.test_is_restarting(&sid_no_hist) && window.widget.visible_dialog().is_some()
        });
        let alert2 = window
            .widget
            .visible_dialog()
            .unwrap()
            .downcast::<libadwaita::AlertDialog>()
            .expect("history unavailable alert dialog");
        assert_eq!(
            alert2.heading().as_deref(),
            Some(i18n::text(i18n::Key::GenericError))
        );
        assert_eq!(
            alert2.body().as_str(),
            i18n::text(i18n::Key::ChatErrResumeUnavailable)
        );
        alert2.force_close();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            window.widget.visible_dialog().is_none()
        });
        let sessions_1b = host_no_history.overview_status().unwrap().sessions;
        assert_eq!(
            sessions_1b.len(),
            1,
            "known memory external ID with empty history must create zero new sessions"
        );
        assert_eq!(sessions_1b[0].session_id, sid_no_hist);

        // Also test when RetryTarget.external_id is None but session.protocol.engine_session_id is Some.
        assert!(ov_no_hist.protocol.engine_session_id.is_some());
        window.test_retry_session(
            &ov_no_hist,
            chat::RetryTarget {
                session_id: sid_no_hist.clone(),
                external_id: None,
                can_resume: true,
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !window.test_is_restarting(&sid_no_hist) && window.widget.visible_dialog().is_some()
        });
        let alert2b = window
            .widget
            .visible_dialog()
            .unwrap()
            .downcast::<libadwaita::AlertDialog>()
            .expect("protocol external ID history unavailable alert dialog");
        assert_eq!(
            alert2b.heading().as_deref(),
            Some(i18n::text(i18n::Key::GenericError))
        );
        assert_eq!(
            alert2b.body().as_str(),
            i18n::text(i18n::Key::ChatErrResumeUnavailable)
        );
        alert2b.force_close();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            window.widget.visible_dialog().is_none()
        });
        let sessions_1b_proto = host_no_history.overview_status().unwrap().sessions;
        assert_eq!(
            sessions_1b_proto.len(),
            1,
            "protocol.engine_session_id with empty history must create zero new sessions"
        );
        assert_eq!(sessions_1b_proto[0].session_id, sid_no_hist);

        let cleared = Rc::new(Cell::new(false));
        window.worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        drop(host_no_history);
        drop(host_with_history);
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn xvfb_dirty_transcript_save_failure_aborts_resume_and_preserves_view() {
    use anulus_core::{
        HostSessionEvent, Role, TurnOrigin,
        agent::{AgentEvent, EngineSessionId, ItemId, SessionState, TurnId},
        orchestrator::{HostOptions, SessionRequest},
        routing::StackCandidate,
    };
    use libadwaita::prelude::{AdwApplicationWindowExt, AdwDialogExt, AlertDialogExt};
    use std::cell::Cell;

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1_dir = root.join("l1");
        let l2_dir = root.join("l2");
        let data_dir = root.join("data");
        for folder in [&home, &l1_dir, &l2_dir, &data_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let spawn_log = root.join("spawns.log");
        let load_seen_file = root.join("load-seen.txt");
        let sessions_root = data_dir.join("sessions");
        let mock_sh = root.join("mock-acp-flush.sh");
        std::fs::write(
            &mock_sh,
            format!(
                r#"#!/bin/sh
echo "spawn" >> {spawn_log:?}
while IFS= read -r line; do
  rest=${{line#*\"id\":}}
  id=${{rest%%,*}}
  id=${{id%%\}}*}}
  case "$line" in
    *\"method\":\"initialize\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true}}}}}}\n' "$id"
      ;;
    *\"method\":\"session/new\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"ext-flush-1","models":{{"currentModelId":"m1"}}}}}}\n' "$id"
      ;;
    *\"method\":\"session/load\"*)
      cat {sessions_root:?}/*/transcript.json > {load_seen_file:?} 2>/dev/null || true
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"models":{{"currentModelId":"m1"}}}}}}\n' "$id"
      ;;
    *\"method\":\"session/close\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      exit 0
      ;;
  esac
done
"#
            ),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[engines.acp-flush]
program = "/bin/sh"
protocol = "acp"
protocol_args = [{mock_sh:?}]

[profiles]
general = [{{ engine = "acp-flush" }}]
"#
            ),
        )
        .unwrap();

        let cfg = anulus_core::Config::load(&config_path, &home).unwrap();
        let host = std::sync::Arc::new(
            anulus_core::AnulusHost::new(
                cfg,
                HostOptions::new(
                    "flush-host",
                    PathBuf::from("/usr/bin/false"),
                    repo_root.join("workflow/skills"),
                )
                .with_data_dir(data_dir.clone()),
            )
            .unwrap(),
        );
        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestFlushAbort")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path.clone(),
                home: home.clone(),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });
        let attached = Rc::new(Cell::new(false));
        window.worker.call(
            {
                let host = host.clone();
                move |state| state.host = Some(host)
            },
            {
                let attached = attached.clone();
                move |()| attached.set(true)
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            attached.get()
        });

        let mut req = SessionRequest::new(Role::L2Interactive, "studio", "general");
        req.stack_override.push(StackCandidate {
            engine: "acp-flush".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let sid = host.open_session(req).unwrap();
        window.test_trigger_refresh();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some_and(|ov| {
                ov.sessions
                    .iter()
                    .any(|s| s.session_id == sid && s.protocol.state == SessionState::Ready)
            })
        });
        window.select(&sid);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window
                .test_stage()
                .test_session_view(&sid)
                .is_some_and(|v| v.test_session_state() == SessionState::Ready)
        });

        let old_view = window.test_stage().test_session_view(&sid).unwrap();
        old_view.apply_event(HostSessionEvent::TurnSubmitted {
            turn: TurnId(1),
            text: "initial saved prompt".into(),
            origin: TurnOrigin::User,
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !old_view.test_transcript_dirty()
        });

        // Replace transcript.json with a directory so saving the next dirty fragment fails.
        let transcript_path = data_dir.join("sessions").join(&sid).join("transcript.json");
        let _ = std::fs::remove_file(&transcript_path);
        std::fs::create_dir_all(&transcript_path).unwrap();

        old_view.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
            turn: TurnId(1),
            item: ItemId(1),
            text: "UNSAVED_DIRTY_FRAGMENT".into(),
        }));
        assert!(old_view.test_transcript_dirty());
        let spawns_before = std::fs::read_to_string(&spawn_log)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(spawns_before, 1);

        let live_ov = host
            .overview_status()
            .unwrap()
            .sessions
            .into_iter()
            .find(|s| s.session_id == sid)
            .unwrap();
        window.test_retry_session(
            &live_ov,
            chat::RetryTarget {
                session_id: sid.clone(),
                external_id: Some(EngineSessionId("ext-flush-1".into())),
                can_resume: true,
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !window.test_is_restarting(&sid) && window.widget.visible_dialog().is_some()
        });

        // Verify resume aborted, old view stayed mounted & dirty with error banner, and zero new engine spawned.
        let retained_view = window
            .test_stage()
            .test_session_view(&sid)
            .expect("old view must remain mounted after transcript save failure");
        assert!(
            Rc::ptr_eq(&old_view, &retained_view),
            "must preserve the exact same old ChatSessionView instance"
        );
        assert!(
            retained_view.test_transcript_dirty(),
            "dirty flag must stay set after save failure"
        );
        assert!(retained_view.error_banner_visible());
        assert_eq!(
            retained_view.error_banner_text(),
            i18n::text(i18n::Key::ChatTranscriptSaveError)
        );
        let save_err_dialog = window
            .widget
            .visible_dialog()
            .unwrap()
            .downcast::<libadwaita::AlertDialog>()
            .expect("transcript save error dialog");
        assert_eq!(
            save_err_dialog.heading().as_deref(),
            Some(i18n::text(i18n::Key::GenericError))
        );
        assert_eq!(
            save_err_dialog.body().as_str(),
            i18n::text(i18n::Key::ChatTranscriptSaveError)
        );
        save_err_dialog.force_close();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            window.widget.visible_dialog().is_none()
        });
        let spawns_after_abort = std::fs::read_to_string(&spawn_log)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(
            spawns_after_abort, 1,
            "failed transcript save must prevent launching a new engine process"
        );

        // Now clear the blocking directory and retry again: flush succeeds BEFORE new engine handles session/load.
        std::fs::remove_dir_all(&transcript_path).unwrap();
        window.test_retry_session(
            &live_ov,
            chat::RetryTarget {
                session_id: sid.clone(),
                external_id: Some(EngineSessionId("ext-flush-1".into())),
                can_resume: true,
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            !window.test_is_restarting(&sid)
                && std::fs::read_to_string(&spawn_log)
                    .unwrap_or_default()
                    .lines()
                    .count()
                    == 2
                && window
                    .test_stage()
                    .test_session_view(&sid)
                    .is_some_and(|v| {
                        !Rc::ptr_eq(&old_view, &v) && v.test_session_state() == SessionState::Ready
                    })
        });
        let seen_by_new_engine = std::fs::read_to_string(&load_seen_file).unwrap_or_default();
        assert!(
            seen_by_new_engine.contains("UNSAVED_DIRTY_FRAGMENT"),
            "flushed transcript must be on disk before new engine responds to session/load: {seen_by_new_engine}"
        );
        assert_eq!(host.overview_status().unwrap().sessions.len(), 1);
        assert_eq!(host.overview_status().unwrap().sessions[0].session_id, sid);

        let cleared = Rc::new(Cell::new(false));
        window.worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn xvfb_auto_approve_hidden_overview_preserves_non_awaiting_state() {
    use anulus_core::{
        AccessMode, HostSessionEvent, ProtocolKind, ProtocolSessionOverview, Role, SessionOverview,
        agent::{
            AgentEvent, ApprovalDisposition, ApprovalId, ApprovalOption, ApprovalOptionKind,
            ApprovalRequest, PermissionMode, SessionControls, SessionState, TurnId,
        },
    };

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let worker = worker::Worker::new();

        let view = chat::ChatSessionView::new(
            &worker,
            "sess-auto-overview".into(),
            ws.clone(),
            ws.clone(),
            chat::ChatSessionCallbacks::noop(),
        );

        let make_overview = |state: SessionState, pending_approvals: Vec<u64>| SessionOverview {
            session_id: "sess-auto-overview".into(),
            label: None,
            title: None,
            brief_version: None,
            role: Role::L2Interactive,
            workspace: "studio".into(),
            cwd: ws.clone(),
            engine: "acp-mock".into(),
            model: Some("m1".into()),
            requested_model: None,
            job_id: None,
            task_id: None,
            governance_workspace: None,
            parent_session_id: None,
            parent_job_id: None,
            handoff_origin: None,
            batch_id: None,
            waiting_reply: false,
            protocol: ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state,
                pending_approvals,
                pending_inbox_count: 0,
                queued_user_turns: Vec::new(),
                permission_mode: PermissionMode::AutoApprove,
                access_mode: AccessMode::Write,
                permission_locked: false,
                can_switch_permission_live: true,
                controls: SessionControls::default(),
                active_turn: Some(1),
                capabilities: None,
                engine_session_id: None,
                exit: None,
            },
        };

        view.sync_overview(&make_overview(SessionState::Ready, Vec::new()));
        assert_eq!(view.test_permission_mode(), PermissionMode::AutoApprove);

        // 1. Active turn + hidden AllowOnce -> overview AwaitingApproval must keep Running (never AwaitingApproval).
        view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnStarted {
            turn: TurnId(1),
        }));
        view.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalRequested(
            ApprovalRequest {
                id: ApprovalId(201),
                turn: TurnId(1),
                item: None,
                title: Some("auto-approved command".into()),
                options: vec![ApprovalOption {
                    kind: ApprovalOptionKind::AllowOnce,
                    label: "Allow once".into(),
                }],
            },
        )));
        assert_eq!(view.test_session_state(), SessionState::Running);
        view.sync_overview(&make_overview(SessionState::AwaitingApproval, vec![201]));
        assert_eq!(
            view.test_session_state(),
            SessionState::Running,
            "overview snapshot for hidden AutoApprove request must not overwrite Running with AwaitingApproval"
        );
        assert!(
            view.turn_card(TurnId(1))
                .unwrap()
                .approval_row(ApprovalId(201))
                .is_none()
        );

        // 2. If an unhidden approval ID is also present in overview pending_approvals, AwaitingApproval is respected.
        view.sync_overview(&make_overview(
            SessionState::AwaitingApproval,
            vec![201, 202],
        ));
        assert_eq!(view.test_session_state(), SessionState::AwaitingApproval);

        // 3. Resolving the hidden approval with Allowed corrects stale AwaitingApproval when no visible pending approvals exist.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalResolved {
            id: ApprovalId(201),
            disposition: ApprovalDisposition::Allowed,
        }));
        assert_eq!(
            view.test_session_state(),
            SessionState::Running,
            "hidden ApprovalResolved(Allowed) must restore Running when no visible approvals remain"
        );

        // 4. Without an active turn, overview AwaitingApproval for a hidden approval maps back to Ready.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnFinished {
            turn: TurnId(1),
            status: anulus_core::agent::TurnStatus::Completed,
            usage: None,
            resolved_model: None,
        }));
        assert_eq!(view.test_session_state(), SessionState::Ready);
        view.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalRequested(
            ApprovalRequest {
                id: ApprovalId(203),
                turn: TurnId(2),
                item: None,
                title: Some("idle auto-approved".into()),
                options: vec![ApprovalOption {
                    kind: ApprovalOptionKind::AllowOnce,
                    label: "Allow once".into(),
                }],
            },
        )));
        view.sync_overview(&make_overview(SessionState::AwaitingApproval, vec![203]));
        assert_eq!(
            view.test_session_state(),
            SessionState::Ready,
            "overview snapshot for hidden approval without active turn must map to Ready"
        );

        view.teardown();
    });
}

#[test]
fn xvfb_ready_queued_submit_cancelled_by_escape_and_stop_button() {
    use anulus_core::{
        ProtocolPermissionMode, Role,
        agent::SessionState,
        orchestrator::{HostOptions, SessionRequest},
        routing::StackCandidate,
    };
    use gtk4::gdk;
    use std::cell::Cell;
    use std::sync::{Arc, Condvar, Mutex};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1_dir = root.join("l1");
        let l2_dir = root.join("l2");
        for folder in [&home, &l1_dir, &l2_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let prompt_log = root.join("prompts.log");
        let mock_sh = root.join("mock-acp-cancel-queued.sh");
        std::fs::write(
            &mock_sh,
            format!(
                r#"#!/bin/sh
while IFS= read -r line; do
  rest=${{line#*\"id\":}}
  id=${{rest%%,*}}
  id=${{id%%\}}*}}
  case "$line" in
    *\"method\":\"initialize\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":false}}}}}}\n' "$id"
      ;;
    *\"method\":\"session/new\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"ext-qcancel-1","models":{{"currentModelId":"m1"}}}}}}\n' "$id"
      ;;
    *\"method\":\"session/prompt\"*)
      echo "prompt" >> {prompt_log:?}
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$id"
      ;;
    *\"method\":\"session/close\"*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      exit 0
      ;;
  esac
done
"#
            ),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[engines.acp-qcancel]
program = "/bin/sh"
protocol = "acp"
protocol_args = [{mock_sh:?}]

[profiles]
general = [{{ engine = "acp-qcancel" }}]
"#
            ),
        )
        .unwrap();

        let cfg = anulus_core::Config::load(&config_path, &home).unwrap();
        let host = Arc::new(
            anulus_core::AnulusHost::new(
                cfg,
                HostOptions::new(
                    "qcancel-host",
                    PathBuf::from("/usr/bin/false"),
                    repo_root.join("workflow/skills"),
                ),
            )
            .unwrap(),
        );
        let worker = worker::Worker::new();
        let attached = Rc::new(Cell::new(false));
        worker.call(
            {
                let host = host.clone();
                move |state| state.host = Some(host)
            },
            {
                let attached = attached.clone();
                move |()| attached.set(true)
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            attached.get()
        });

        let mut req = SessionRequest::new(Role::L2Interactive, "studio", "general");
        req.stack_override.push(StackCandidate {
            engine: "acp-qcancel".into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        let sid = host.open_session(req).unwrap();

        let toasts = Rc::new(RefCell::new(Vec::<String>::new()));
        let mut cbs = chat::ChatSessionCallbacks::noop();
        cbs.on_toast = Rc::new({
            let toasts = toasts.clone();
            move |msg| toasts.borrow_mut().push(msg)
        });
        let view = chat::ChatSessionView::new_with_init(
            &worker,
            chat::ChatSessionInit {
                session_id: sid.clone(),
                engine: "acp-qcancel".into(),
                cwd: l2_dir,
                home,
                job_id: None,
                requested_model: None,
                is_resumed: false,
                ui_prefs: Rc::new(prefs::UiPrefsStore::in_memory()),
            },
            cbs,
        );
        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestReadyQueueCancel")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let win = libadwaita::ApplicationWindow::builder()
            .application(&app)
            .default_width(820)
            .default_height(600)
            .content(&view.widget)
            .build();
        win.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            view.test_session_state() == SessionState::Ready
        });

        let block_worker = |w: &worker::Worker| -> Arc<(Mutex<bool>, Condvar)> {
            let gate = Arc::new((Mutex::new(false), Condvar::new()));
            let entered = Arc::new((Mutex::new(false), Condvar::new()));
            let gate_w = gate.clone();
            let entered_w = entered.clone();
            w.post(move |_| {
                {
                    let mut e = entered_w.0.lock().unwrap();
                    *e = true;
                    entered_w.1.notify_all();
                }
                let mut open = gate_w.0.lock().unwrap();
                while !*open {
                    open = gate_w.1.wait(open).unwrap();
                }
            });
            let mut e = entered.0.lock().unwrap();
            while !*e {
                e = entered.1.wait(e).unwrap();
            }
            gate
        };

        // 1. Block permission RPC while Ready, enqueue draft, verify busy + overview resilience, cancel via Esc.
        let gate1 = block_worker(&worker);
        view.select_permission_mode(ProtocolPermissionMode::AutoApprove);
        assert!(view.test_permission_in_flight());
        view.composer()
            .set_text_and_focus_end("queued draft via escape");
        assert!(view.composer().submit_current());
        assert_eq!(view.test_session_state(), SessionState::Ready);
        assert_eq!(view.test_pending_submit_count(), 1);
        assert!(view.can_cancel_with_escape());
        assert!(
            view.composer().is_busy(),
            "composer must enter busy/stop state while local pending_submits is non-empty"
        );
        assert!(view.composer().send_stop_btn.is_sensitive());

        // An intermediate Ready overview refresh must NOT clear the Stop button state while queued.
        let ready_ov = host
            .overview_status()
            .unwrap()
            .sessions
            .into_iter()
            .find(|s| s.session_id == sid)
            .unwrap();
        view.sync_overview(&ready_ov);
        assert!(view.composer().is_busy());

        assert_eq!(
            view.handle_escape_key(gdk::Key::Escape, gdk::ModifierType::empty()),
            glib::Propagation::Stop
        );
        assert_eq!(view.test_pending_submit_count(), 0);
        assert!(!view.composer().is_busy());
        assert_eq!(view.composer().text(), "queued draft via escape");
        assert!(
            !view.error_banner_visible(),
            "cancelling local queued submit in Ready must not show error banner or call idle cancel_turn"
        );
        {
            let mut open = gate1.0.lock().unwrap();
            *open = true;
            gate1.1.notify_all();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !view.test_permission_in_flight()
        });
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert!(!view.error_banner_visible());
        assert!(
            std::fs::read_to_string(&prompt_log)
                .unwrap_or_default()
                .trim()
                .is_empty(),
            "cancelled queued draft must never reach engine session/prompt"
        );

        // 2. Block permission RPC while Ready, enqueue draft, cancel via Stop button click.
        let gate2 = block_worker(&worker);
        view.select_permission_mode(ProtocolPermissionMode::Interactive);
        assert!(view.test_permission_in_flight());
        view.composer()
            .set_text_and_focus_end("queued draft via stop button");
        assert!(view.composer().submit_current());
        assert_eq!(view.test_pending_submit_count(), 1);
        assert!(view.composer().is_busy());

        view.composer().send_stop_btn.emit_clicked();
        assert_eq!(view.test_pending_submit_count(), 0);
        assert!(!view.composer().is_busy());
        assert_eq!(view.composer().text(), "queued draft via stop button");
        assert!(!view.error_banner_visible());
        {
            let mut open = gate2.0.lock().unwrap();
            *open = true;
            gate2.1.notify_all();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !view.test_permission_in_flight()
        });
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert!(!view.error_banner_visible());
        assert!(
            std::fs::read_to_string(&prompt_log)
                .unwrap_or_default()
                .trim()
                .is_empty()
        );

        // 3. User begins typing a newer draft while first draft is queued -> Esc preserves new draft + emits toast.
        let gate3 = block_worker(&worker);
        view.select_permission_mode(ProtocolPermissionMode::AutoApprove);
        view.composer().set_text_and_focus_end("older queued draft");
        assert!(view.composer().submit_current());
        view.composer().set_text_and_focus_end("newer edited draft");
        assert_eq!(
            view.handle_escape_key(gdk::Key::Escape, gdk::ModifierType::empty()),
            glib::Propagation::Stop
        );
        assert_eq!(view.test_pending_submit_count(), 0);
        assert!(!view.composer().is_busy());
        assert_eq!(view.composer().text(), "newer edited draft");
        assert_eq!(
            toasts.borrow().last().map(String::as_str),
            Some(i18n::text(i18n::Key::ChatDraftPreservedToast))
        );
        assert!(!view.error_banner_visible());
        {
            let mut open = gate3.0.lock().unwrap();
            *open = true;
            gate3.1.notify_all();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !view.test_permission_in_flight()
        });

        view.teardown();
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
        win.destroy();
        pump_gtk_for(std::time::Duration::from_millis(40));
    });
}

#[test]
fn anl_lnx_03b_routing_descriptions_catalog_lookup_and_svg_gradient() {
    use anulus_core::{
        EngineCatalogEntry, EventKind,
        agent::{ModelOption, ThoughtLevelOption},
        orchestrator::RuntimeOutputFilter,
        routing::{
            MAX_PROFILE_DESCRIPTION_CHARS, ProfileDescriptions, Profiles, REQUIRED_PROFILES,
        },
    };
    use i18n::{Key, Locale, LocaleGuard, text};
    use settings::model::{
        EngineDraft, RouteProfileDraft, RoutingSection, SettingsSubmission, SettingsTab,
        WorkspaceDraft, WorkspacesDraft, cached_models_for_engine,
        cached_thought_levels_for_engine, classify_catalog_probe_error, classify_host_save_error,
    };
    use std::collections::BTreeMap;

    // 1. Built-in 6 profiles display localized defaults, custom overrides win, and newline normalization works.
    let mut seq = 1u64;
    let agy_preset = anulus_core::protocol_agent_presets()
        .iter()
        .find(|p| p.id == "agy")
        .unwrap();
    let engines = vec![EngineDraft::from_protocol_preset(
        1,
        "alpha".into(),
        agy_preset,
    )];
    let mut raw_profiles = Profiles::new();
    raw_profiles.insert(
        "fast".into(),
        vec![anulus_core::StackCandidate {
            engine: "alpha".into(),
            model: None,
            model_family: None,
            thought_level: None,
        }],
    );
    raw_profiles.insert(
        "code".into(),
        vec![anulus_core::StackCandidate {
            engine: "alpha".into(),
            model: None,
            model_family: None,
            thought_level: None,
        }],
    );
    raw_profiles.insert(
        "general".into(),
        vec![anulus_core::StackCandidate {
            engine: "alpha".into(),
            model: None,
            model_family: None,
            thought_level: None,
        }],
    );
    let mut custom_descs = ProfileDescriptions::new();
    custom_descs.insert("code".into(), "Backend Rust changes".into());

    let mut drafts =
        RouteProfileDraft::from_profiles(&raw_profiles, &custom_descs, &engines, &mut seq);
    assert_eq!(drafts.len(), REQUIRED_PROFILES.len() + 2);
    {
        let _zh = LocaleGuard::enter(Locale::ZhHans);
        let fast = drafts.iter().find(|p| p.name == "fast").unwrap();
        assert_eq!(
            fast.display_description().as_deref(),
            Some(text(Key::SettingsRouteDescFast))
        );
        let code = drafts.iter().find(|p| p.name == "code").unwrap();
        assert_eq!(
            code.display_description().as_deref(),
            Some("Backend Rust changes")
        );
    }
    {
        let _en = LocaleGuard::enter(Locale::En);
        let verify = drafts.iter().find(|p| p.name == "verify").unwrap();
        assert_eq!(
            verify.display_description().as_deref(),
            Some(text(Key::SettingsRouteDescVerify))
        );
    }
    assert_eq!(
        RouteProfileDraft::normalize_single_line_description("a\r\nb\nc\rd"),
        "a b c d"
    );

    // 2. Description length & character validation routes errors to Routing tab.
    let ws_draft = WorkspacesDraft {
        level1: WorkspaceDraft {
            key: 100,
            id: "root".into(),
            path: "~/root".into(),
        },
        level2: Vec::new(),
        level3: Vec::new(),
    };
    let ok_280 = "中".repeat(MAX_PROFILE_DESCRIPTION_CHARS);
    let bad_281 = "中".repeat(MAX_PROFILE_DESCRIPTION_CHARS + 1);
    let general_idx = drafts.iter().position(|p| p.name == "general").unwrap();
    drafts[general_idx].custom_description = ok_280.clone();
    assert_eq!(
        drafts[general_idx]
            .validate_description()
            .unwrap()
            .as_deref(),
        Some(ok_280.as_str())
    );
    drafts[general_idx].custom_description = bad_281;
    let err = SettingsSubmission {
        confirm: false,
        skip_auto_verify: false,
        direct: false,
        proxy: String::new(),
        external: String::new(),
        workspaces: ws_draft.clone(),
        drafts: engines.clone(),
        profiles: drafts.clone(),
        expected_fingerprint: None,
    }
    .validate()
    .err()
    .unwrap();
    assert_eq!(err.tab, SettingsTab::Routing);
    assert_eq!(err.key, Key::SettingsRouteDescriptionError);
    assert_eq!(err.profile_key, Some(drafts[general_idx].key));

    drafts[general_idx].custom_description = "bad\0nul".into();
    assert!(drafts[general_idx].validate_description().is_err());

    drafts[general_idx].custom_description = "   ".into();
    let validated = SettingsSubmission {
        confirm: false,
        skip_auto_verify: false,
        direct: false,
        proxy: String::new(),
        external: String::new(),
        workspaces: ws_draft,
        drafts: engines,
        profiles: drafts,
        expected_fingerprint: None,
    }
    .validate()
    .unwrap();
    assert!(!validated.profile_descriptions.contains_key("general"));
    assert_eq!(
        validated
            .profile_descriptions
            .get("code")
            .map(String::as_str),
        Some("Backend Rust changes")
    );
    assert_eq!(
        classify_host_save_error("invalid profile_descriptions for general"),
        (SettingsTab::Routing, Key::SettingsRouteDescriptionError)
    );
    assert_eq!(
        RoutingSection::Execution.selection_hint_key(),
        Key::SettingsRouteExecutionHint
    );
    assert_eq!(
        RoutingSection::Verification.selection_hint_key(),
        Key::SettingsRouteVerificationHint
    );
    assert_eq!(
        classify_catalog_probe_error("unknown engine: draft-only"),
        Key::SettingsCatalogSaveFirstHint
    );

    // 3. Catalog lookup: model-specific thought levels override engine-level fallback.
    let mut catalog = BTreeMap::new();
    let mut entry = EngineCatalogEntry {
        engine: "alpha".into(),
        models: vec![
            ModelOption {
                id: "m-custom".into(),
                name: "Model Custom Bearer sk-leak-123".into(),
                description: Some("token=secret999".into()),
                thought_levels: vec![ThoughtLevelOption {
                    id: "deep".into(),
                    name: "Deep".into(),
                    description: Some("https://alice:pw123@proxy.invalid".into()),
                }],
                default_thought_level_id: Some("deep".into()),
            },
            ModelOption {
                id: "m-inherit".into(),
                name: "Model Inherit".into(),
                description: None,
                thought_levels: Vec::new(),
                default_thought_level_id: None,
            },
        ],
        thought_levels: vec![ThoughtLevelOption {
            id: "medium".into(),
            name: "Medium".into(),
            description: None,
        }],
        updated_at_ms: 1_700_000_000_000,
    };
    let filter = RuntimeOutputFilter::default();
    worker::scrub_engine_catalog_entry(&mut entry, &filter);
    assert!(!entry.models[0].name.contains("sk-leak-123"));
    assert!(
        !entry.models[0]
            .description
            .as_deref()
            .unwrap_or("")
            .contains("secret999")
    );
    assert!(
        !entry.models[0].thought_levels[0]
            .description
            .as_deref()
            .unwrap_or("")
            .contains("pw123")
    );
    catalog.insert("alpha".into(), entry);
    assert_eq!(cached_models_for_engine(&catalog, "alpha").len(), 2);
    assert!(cached_models_for_engine(&catalog, "missing").is_empty());
    assert_eq!(
        cached_thought_levels_for_engine(&catalog, "alpha", "m-custom")[0].id,
        "deep"
    );
    assert_eq!(
        cached_thought_levels_for_engine(&catalog, "alpha", "m-inherit")[0].id,
        "medium"
    );
    assert_eq!(
        cached_thought_levels_for_engine(&catalog, "alpha", "")[0].id,
        "medium"
    );

    // 4. StatsEventNeedsHuman aligns to Auto-passed / 自验通过 with green "ok" tone.
    assert_eq!(
        stats::localize_event_kind(EventKind::NeedsHuman),
        (Key::StatsEventNeedsHuman, "ok")
    );
    {
        let _zh = LocaleGuard::enter(Locale::ZhHans);
        assert_eq!(text(Key::StatsEventNeedsHuman), "自验通过");
    }
    {
        let _en = LocaleGuard::enter(Locale::En);
        assert_eq!(text(Key::StatsEventNeedsHuman), "Auto-passed");
    }

    // 5. Linux SVG icon uses brightened ANL-ICON-02 gradient stops.
    let svg = include_str!(
        "../../../data/icons/hicolor/scalable/apps/io.github.groundgrounder.Anulus.svg"
    );
    assert!(svg.contains("<svg ") && svg.trim_end().ends_with("</svg>"));
    assert!(svg.contains("#333E52"), "missing #333E52 top gradient stop");
    assert!(
        svg.contains("#1E2533"),
        "missing #1E2533 bottom gradient stop"
    );
    assert!(!svg.contains("#2E333E") && !svg.contains("#171A21"));
}

#[test]
fn anl_lnx_03b_settings_window_nonmodal_singleton_shortcuts_and_parent_close() {
    use gtk4::{gdk, gio, prelude::*};
    use libadwaita::prelude::AdwApplicationWindowExt;

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1 = root.join("l1");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&l1).unwrap();
        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "l1"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestSettingsWin03B")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path,
                home,
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });

        // 1. Opens as independent non-modal adw::Window with 880x640 default and 720x520 minimum.
        settings::open(&window);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_settings_window().is_some()
        });
        let win1 = window.test_settings_window().unwrap();
        assert!(!win1.is_modal(), "settings window must be non-modal");
        assert!(win1.is_resizable(), "settings window must be resizable");
        assert_eq!(win1.default_width(), 880);
        assert_eq!(win1.default_height(), 640);
        assert_eq!(win1.size_request(), (720, 520));
        assert!(
            window.widget.visible_dialog().is_none(),
            "settings must not block main window as a modal AdwDialog"
        );

        // 2. Repeated open focuses & reuses the same window rather than spawning a second window.
        settings::open(&window);
        pump_gtk_for(std::time::Duration::from_millis(60));
        let win2 = window.test_settings_window().unwrap();
        assert_eq!(
            win1, win2,
            "repeated settings::open must reuse existing window"
        );

        // 3. Closing settings window cleans weak ref cleanly.
        win1.close();
        drop(win1);
        drop(win2);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_settings_window().is_none()
        });

        // 4. Reopen and verify Escape / Ctrl+W controllers are attached, then verify parent close closes settings window.
        settings::open(&window);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_settings_window().is_some()
        });
        let win3 = window.test_settings_window().unwrap();
        let weak_win3 = win3.downgrade();
        // Verify key controller handles Escape / Ctrl+W by checking controller presence and close lifecycle.
        let mut has_key_ctrl = false;
        let ctrls = win3.observe_controllers();
        for idx in 0..ctrls.n_items() {
            if let Some(obj) = ctrls.item(idx)
                && obj.downcast::<gtk4::EventControllerKey>().is_ok()
            {
                has_key_ctrl = true;
            }
        }
        assert!(
            has_key_ctrl,
            "settings window must install Escape/Ctrl+W key controller"
        );
        let _ = gdk::Key::Escape;

        // Closing the main window must also close the independent settings window.
        drop(win3);
        window.widget.close();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_settings_window().is_none() && weak_win3.upgrade().is_none()
        });
        drop(window);
        pump_gtk_for(std::time::Duration::from_millis(30));
    });
}

#[test]
fn anl_lnx_03b_tools_catalog_passive_cache_unsaved_guard_nonblocking_probe_and_failure_retention() {
    use anulus_core::{
        AnulusHost, Config, EngineCatalogEntry,
        agent::{ModelOption, ThoughtLevelOption},
        orchestrator::HostOptions,
    };
    use gtk4::prelude::*;
    use i18n::{Key, text};
    use settings::SettingsTestHandle;
    use std::{
        cell::Cell,
        fs,
        os::unix::fs::PermissionsExt,
        rc::Rc,
        sync::Arc,
        time::{Duration, Instant},
    };

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1 = root.join("l1");
        let data_dir = root.join("data");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&l1).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        let probe_log = root.join("probe.log");
        let mock_probe = root.join("mock_probe_acp.sh");
        fs::write(
            &mock_probe,
            r#"#!/bin/sh
log_path="$1"
mode="$2"
printf 'probe:%s\n' "$mode" >> "$log_path"
if [ "$mode" = "slow" ]; then
    sleep 0.75
fi
if [ "$mode" = "fail" ]; then
    printf 'Authorization: Bearer sk-secret-probe-999 https://bob:pass999@proxy.invalid\n' >&2
    exit 2
fi
while IFS= read -r line; do
    id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"mock","version":"1.0"}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"probe-sess-1","models":{"availableModels":[{"modelId":"alpha-pro","name":"Alpha Pro Bearer sk-model-leak-777","description":"api_key=model_secret_888"},{"modelId":"alpha-lite","name":"Alpha Lite"}],"currentModelId":"alpha-pro"},"configOptions":[{"id":"thought_level","name":"Thought","category":"thought_level","currentValue":"high","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]}}\n' "$id"
            ;;
    esac
done
"#,
        )
        .unwrap();
        let mut perms = fs::metadata(&mock_probe).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_probe, perms).unwrap();

        // Pre-populate persistent engine_catalog.json for `flaky` so we verify passive cache load & retention on failure!
        let pre_cached = std::collections::BTreeMap::from([(
            "flaky".to_owned(),
            EngineCatalogEntry {
                engine: "flaky".into(),
                models: vec![ModelOption {
                    id: "cached-keep-v1".into(),
                    name: "Cached Keep".into(),
                    description: None,
                    thought_levels: vec![ThoughtLevelOption {
                        id: "balanced".into(),
                        name: "Balanced".into(),
                        description: None,
                    }],
                    default_thought_level_id: Some("balanced".into()),
                }],
                thought_levels: Vec::new(),
                updated_at_ms: 1_700_000_000_000,
            },
        )]);
        fs::write(
            data_dir.join("engine_catalog.json"),
            serde_json::to_string(&pre_cached).unwrap(),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "l1"

[engines.sloweng]
program = "/bin/sh"
protocol = "acp"
enforce_landlock = false
protocol_args = [{}, {}, "slow"]

[engines.flaky]
program = "/bin/sh"
protocol = "acp"
enforce_landlock = false
protocol_args = [{}, {}, "fail"]

[profiles]
general = [{{ engine = "sloweng" }}]
"#,
                serde_json::to_string(mock_probe.to_str().unwrap()).unwrap(),
                serde_json::to_string(probe_log.to_str().unwrap()).unwrap(),
                serde_json::to_string(mock_probe.to_str().unwrap()).unwrap(),
                serde_json::to_string(probe_log.to_str().unwrap()).unwrap(),
            ),
        )
        .unwrap();

        let cfg = Config::load(&config_path, &home).unwrap();
        let options = HostOptions::new("test-host", root.join("anulus"), root.join("skills"))
            .with_data_dir(data_dir);
        let host = Arc::new(AnulusHost::new(cfg, options).unwrap());
        let cfg = Config::load(&config_path, &home).unwrap();
        let worker = worker::Worker::new();
        {
            let h = host.clone();
            let p = config_path.clone();
            let ready = Rc::new(Cell::new(false));
            worker.call(
                move |state| {
                    *state = worker::Backend::with_host(Some(h), p);
                },
                {
                    let ready = ready.clone();
                    move |()| ready.set(true)
                },
            );
            wait_until(|| {
                pump_gtk_for(Duration::from_millis(16));
                ready.get()
            });
        }

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(900)
            .default_height(640)
            .build();
        win.present();

        let initial_catalog = host.cached_engine_catalog();
        assert_eq!(initial_catalog.len(), 1);
        assert_eq!(initial_catalog[0].engine, "flaky");

        let handle = SettingsTestHandle::open_full_with_host_and_extras(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            cfg.runtime_settings(),
            cfg.configured_workspaces().clone(),
            cfg.engines.clone(),
            cfg.profiles.clone(),
            cfg.profile_descriptions.clone(),
            initial_catalog,
            |_| {},
            false,
        );
        pump_gtk_for(Duration::from_millis(60));

        // 1. Zero automatic probe on Settings open; card starts collapsed with passive cache summary.
        assert!(
            !probe_log.exists(),
            "opening settings must never invoke probe_engine_catalog"
        );
        {
            let ctrl = handle.controller().unwrap();
            ctrl.set_visible_page("tools");
            let flaky_key = ctrl.find_key_by_id("flaky").unwrap();
            ctrl.select_engine(flaky_key);
            assert!(ctrl.catalog_group_visible());
            assert!(
                !ctrl.catalog_is_expanded(),
                "catalog card must start collapsed by default"
            );
            assert!(ctrl.catalog_summary_text().contains('1'));
        }

        // 2. Unsaved new draft AND renamed persisted draft show inline hint & send ZERO probe RPC.
        {
            let ctrl = handle.controller().unwrap();
            ctrl.add_custom_engine();
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.catalog_error_visible());
            assert_eq!(
                ctrl.catalog_error_text(),
                text(Key::SettingsCatalogSaveFirstHint)
            );
            assert!(!probe_log.exists(), "unsaved draft must not send probe RPC");
            ctrl.dismiss_selected_catalog_error();
            assert!(!ctrl.catalog_error_visible());

            let custom_key = ctrl.find_key_by_id("custom").unwrap();
            ctrl.remove_engine(custom_key);

            let slow_key = ctrl.find_key_by_id("sloweng").unwrap();
            ctrl.select_engine(slow_key);
            ctrl.set_id_text("sloweng-renamed");
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.catalog_error_visible());
            assert_eq!(
                ctrl.catalog_error_text(),
                text(Key::SettingsCatalogSaveFirstHint)
            );
            assert!(
                !probe_log.exists(),
                "renamed unsaved draft must not send probe RPC"
            );
            ctrl.set_id_text("sloweng");
        }

        // 3. Slow probe runs on detached thread: Worker queue + overview_status() respond immediately!
        {
            let ctrl = handle.controller().unwrap();
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.is_probing_selected_catalog());
            assert!(!ctrl.catalog_probe_sensitive());
        }
        let overview_done = Rc::new(Cell::new(false));
        let started = Instant::now();
        worker.call(|state| state.overview_status().is_ok(), {
            let overview_done = overview_done.clone();
            move |ok: bool| {
                assert!(ok);
                overview_done.set(true);
            }
        });
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(15));
            overview_done.get()
        });
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(400),
            "overview_status blocked by slow catalog probe ({elapsed:?})"
        );
        assert!(
            handle.controller().unwrap().is_probing_selected_catalog(),
            "overview_status should have completed while slow probe was still in flight"
        );

        // Wait for slow probe to finish -> auto-expands, scrubs secrets, updates catalog.
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(25));
            handle
                .controller()
                .is_some_and(|c| !c.is_probing_selected_catalog() && c.catalog_is_expanded())
        });
        {
            let ctrl = handle.controller().unwrap();
            let entry = ctrl.catalog_entry_for("sloweng").unwrap();
            assert_eq!(entry.models.len(), 2);
            assert!(!entry.models[0].name.contains("sk-model-leak-777"));
            assert!(
                !entry.models[0]
                    .description
                    .as_deref()
                    .unwrap_or("")
                    .contains("model_secret_888")
            );
            let mut body_labels = Vec::new();
            collect_labels_in_widget(ctrl.catalog_body_widget().upcast_ref(), &mut body_labels);
            let body_texts: Vec<String> =
                body_labels.iter().map(|l| l.text().to_string()).collect();
            assert!(
                body_texts.iter().any(|t| t == "alpha-pro"),
                "{body_texts:?}"
            );
            assert!(body_texts.iter().any(|t| t == "High"), "{body_texts:?}");
            assert!(
                !body_texts.iter().any(|t| t.contains("sk-model-leak-777")),
                "secret leaked into rendered model row: {body_texts:?}"
            );
        }

        // 4. Failing probe displays scrubbed inline error and PRESERVES existing cached models!
        {
            let ctrl = handle.controller().unwrap();
            let flaky_key = ctrl.find_key_by_id("flaky").unwrap();
            ctrl.select_engine(flaky_key);
            ctrl.probe_selected_engine_catalog();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(25));
            handle
                .controller()
                .is_some_and(|c| !c.is_probing_selected_catalog() && c.catalog_error_visible())
        });
        {
            let ctrl = handle.controller().unwrap();
            let err_text = ctrl.catalog_error_text();
            let err_tip = ctrl.catalog_error_tooltip().unwrap_or_default();
            assert!(!err_text.contains("sk-secret-probe-999") && !err_text.contains("pass999"));
            assert!(!err_tip.contains("sk-secret-probe-999") && !err_tip.contains("pass999"));
            let kept = ctrl
                .catalog_entry_for("flaky")
                .expect("existing non-empty cache must be preserved on probe failure");
            assert_eq!(kept.models[0].id, "cached-keep-v1");
            ctrl.dismiss_selected_catalog_error();
            assert!(!ctrl.catalog_error_visible());
        }

        // 5. Closing settings window during an in-flight probe discards stale callback safely.
        {
            let ctrl = handle.controller().unwrap();
            let slow_key = ctrl.find_key_by_id("sloweng").unwrap();
            ctrl.select_engine(slow_key);
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.is_probing_selected_catalog());
        }
        if let Some(w) = handle.window() {
            w.close();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            handle.controller().is_none() && handle.window().is_none()
        });
        // Pump past slow probe completion to ensure stale callback is safely ignored.
        pump_gtk_for(Duration::from_millis(850));

        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
        win.destroy();
        pump_gtk_for(Duration::from_millis(30));
    });
}

#[test]
fn route_drafts_keep_required_routes_first_in_their_sections() {
    use settings::model::{RouteProfileDraft, RoutingSection};

    let profiles = [
        "verify_zulu",
        "verify_light",
        "custom_exec",
        "analysis",
        "writing",
        "code",
        "fast",
        "general",
        "verify",
        "another_exec",
    ]
    .into_iter()
    .map(|name| (name.to_owned(), Vec::new()))
    .collect();
    let drafts = RouteProfileDraft::from_profiles(&profiles, &Default::default(), &[], &mut 0);
    let routes: Vec<_> = drafts
        .iter()
        .map(|draft| (draft.name.as_str(), draft.section(), draft.is_required))
        .collect();
    use RoutingSection::{Execution, Verification};
    assert_eq!(
        routes,
        [
            ("general", Execution, true),
            ("fast", Execution, false),
            ("code", Execution, false),
            ("writing", Execution, false),
            ("analysis", Execution, false),
            ("another_exec", Execution, false),
            ("custom_exec", Execution, false),
            ("verify", Verification, true),
            ("verify_light", Verification, false),
            ("verify_zulu", Verification, false),
        ]
    );
}

#[test]
fn xvfb_route_editor_shows_only_configured_and_required_routes() {
    use anulus_core::{WorkspaceConfigEntry, WorkspacesConfig};
    use gtk4::prelude::*;
    use i18n::{Key, text};
    use libadwaita::prelude::PreferencesRowExt;
    use settings::{SettingsTestHandle, model::RoutingSection};

    run_on_test_gtk(|| {
        let root = tempfile::tempdir().unwrap();
        let parent = libadwaita::ApplicationWindow::builder().build();
        parent.present();
        let handle = SettingsTestHandle::open_full_with_host(
            &parent,
            worker::Worker::new(),
            root.path().to_owned(),
            root.path().join("config.toml"),
            Default::default(),
            WorkspacesConfig {
                level1: WorkspaceConfigEntry {
                    id: "daily".into(),
                    path: root.path().to_string_lossy().into_owned(),
                },
                level2: Vec::new(),
                level3: Vec::new(),
            },
            Default::default(),
            ["general", "verify"]
                .into_iter()
                .map(|name| (name.to_owned(), Vec::new()))
                .collect(),
            |_| {},
            false,
        );
        let ctrl = handle.controller().unwrap();
        ctrl.set_visible_page("routing");
        let detail = ctrl.route_detail_widget().upcast_ref();
        let route_names = |list: &gtk4::ListBox| {
            std::iter::successors(list.first_child(), gtk4::Widget::next_sibling)
                .map(|widget| widget.downcast::<libadwaita::ActionRow>().unwrap().title())
                .collect::<Vec<_>>()
        };
        let assert_required_rows = || {
            assert_eq!(route_names(ctrl.route_exec_list_widget()), ["general"]);
            assert_eq!(route_names(ctrl.route_verify_list_widget()), ["verify"]);
        };
        assert_required_rows();
        for name in ["general", "verify"] {
            let key = ctrl.find_profile_key_by_name(name).unwrap();
            ctrl.select_profile(key);
            assert!(find_widget_with_class(detail, "settings-route-title").is_some());
            assert!(find_widget_with_class(detail, "settings-remove-btn").is_none());
            ctrl.delete_route_profile(key);
            assert_eq!(ctrl.find_profile_key_by_name(name), Some(key));
        }

        ctrl.add_route_profile(RoutingSection::Execution);
        let key = ctrl.find_profile_key_by_name("custom").unwrap();
        let name_entry = find_widget_with_class(detail, "settings-mono-input")
            .unwrap()
            .downcast::<gtk4::Entry>()
            .unwrap();
        let desc_entry = find_widget_with_class(detail, "settings-route-desc-entry")
            .unwrap()
            .downcast::<gtk4::Entry>()
            .unwrap();
        assert_eq!(
            desc_entry.placeholder_text().as_deref(),
            Some(text(Key::SettingsRouteDescriptionPlaceholder))
        );
        for (name, expected) in [
            ("analysis", Key::SettingsRouteDescAnalysis),
            ("deep", Key::SettingsRouteDescAnalysis),
            ("fast", Key::SettingsRouteDescFast),
        ] {
            name_entry.set_text(name);
            assert_eq!(ctrl.find_profile_key_by_name(name), Some(key));
            assert_eq!(
                route_names(ctrl.route_exec_list_widget()),
                ["general", name]
            );
            assert_eq!(
                desc_entry.placeholder_text().as_deref(),
                Some(text(expected))
            );
        }
        find_widget_with_class(detail, "settings-remove-btn")
            .unwrap()
            .downcast::<gtk4::Button>()
            .unwrap()
            .emit_clicked();
        assert!(ctrl.find_profile_key_by_name("fast").is_none());
        assert_required_rows();

        handle.window().unwrap().destroy();
        parent.destroy();
    });
}

#[test]
fn anl_lnx_03b_routing_descriptions_quick_pick_and_hints() {
    use anulus_core::{
        AnulusHost, Config, EngineCatalogEntry,
        agent::{ModelOption, ThoughtLevelOption},
        orchestrator::HostOptions,
    };
    use gtk4::prelude::*;
    use i18n::{Key, text};
    use settings::{SettingsTestHandle, model::SettingsTab};
    use std::{cell::Cell, fs, rc::Rc, sync::Arc, time::Duration};

    fn collect_entries_in_widget(root: &gtk4::Widget, out: &mut Vec<gtk4::Entry>) {
        if let Ok(entry) = root.clone().downcast::<gtk4::Entry>() {
            out.push(entry);
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            collect_entries_in_widget(&widget, out);
            child = widget.next_sibling();
        }
    }

    fn collect_menu_buttons_in_widget(root: &gtk4::Widget, out: &mut Vec<gtk4::MenuButton>) {
        if let Ok(btn) = root.clone().downcast::<gtk4::MenuButton>() {
            out.push(btn);
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            collect_menu_buttons_in_widget(&widget, out);
            child = widget.next_sibling();
        }
    }

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1 = root.join("l1");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&l1).unwrap();
        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "l1"

[engines.eng-a]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[engines.eng-b]
program = "/bin/sh"
protocol = "codex"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "eng-a" }]
verify = [{ engine = "eng-b" }]
"#,
        )
        .unwrap();

        let cfg = Config::load(&config_path, &home).unwrap();
        let options = HostOptions::new("test-host", root.join("anulus"), root.join("skills"));
        let host = Arc::new(AnulusHost::new(cfg, options).unwrap());
        let cfg = Config::load(&config_path, &home).unwrap();
        let worker = worker::Worker::new();
        {
            let h = host.clone();
            let p = config_path.clone();
            let ready = Rc::new(Cell::new(false));
            worker.call(
                move |state| {
                    *state = worker::Backend::with_host(Some(h), p);
                },
                {
                    let ready = ready.clone();
                    move |()| ready.set(true)
                },
            );
            wait_until(|| {
                pump_gtk_for(Duration::from_millis(16));
                ready.get()
            });
        }

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(920)
            .default_height(680)
            .build();
        win.present();

        let catalog = vec![EngineCatalogEntry {
            engine: "eng-a".into(),
            models: vec![
                ModelOption {
                    id: "model-1".into(),
                    name: "Model One".into(),
                    description: None,
                    thought_levels: vec![ThoughtLevelOption {
                        id: "ultra".into(),
                        name: "Ultra".into(),
                        description: None,
                    }],
                    default_thought_level_id: Some("ultra".into()),
                },
                ModelOption {
                    id: "model-2".into(),
                    name: "Model Two".into(),
                    description: None,
                    thought_levels: Vec::new(),
                    default_thought_level_id: None,
                },
            ],
            thought_levels: vec![ThoughtLevelOption {
                id: "standard".into(),
                name: "Standard".into(),
                description: None,
            }],
            updated_at_ms: 1_700_000_000_000,
        }];

        let handle = SettingsTestHandle::open_full_with_host_and_extras(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            cfg.runtime_settings(),
            cfg.configured_workspaces().clone(),
            cfg.engines.clone(),
            cfg.profiles.clone(),
            cfg.profile_descriptions.clone(),
            catalog.clone(),
            |_| {},
            false,
        );
        pump_gtk_for(Duration::from_millis(40));

        {
            let ctrl = handle.controller().unwrap();
            ctrl.set_visible_page("routing");
            let general_key = ctrl.find_profile_key_by_name("general").unwrap();
            ctrl.select_profile(general_key);
            pump_gtk_for(Duration::from_millis(20));

            // 1. Execution route shows execution selection hint & built-in default placeholder.
            let mut detail_labels = Vec::new();
            collect_labels_in_widget(ctrl.route_detail_widget().upcast_ref(), &mut detail_labels);
            let detail_texts: Vec<String> =
                detail_labels.iter().map(|l| l.text().to_string()).collect();
            assert!(
                detail_texts
                    .iter()
                    .any(|t| t == text(Key::SettingsRouteExecutionHint)),
                "execution hint missing: {detail_texts:?}"
            );

            // 2. Description entry normalizes newlines and updates left-list subtitle.
            let mut entries = Vec::new();
            collect_entries_in_widget(ctrl.route_detail_widget().upcast_ref(), &mut entries);
            let desc_entry = entries
                .iter()
                .find(|e| e.has_css_class("settings-route-desc-entry"))
                .expect("description entry")
                .clone();
            assert_eq!(
                desc_entry.placeholder_text().as_deref(),
                Some(text(Key::SettingsRouteDescGeneral))
            );
            desc_entry.set_text("Line one\r\nLine two\nLine three");
            assert_eq!(desc_entry.text().as_str(), "Line one Line two Line three");
            let mut exec_labels = Vec::new();
            collect_labels_in_widget(ctrl.route_exec_list_widget().upcast_ref(), &mut exec_labels);
            let exec_texts: Vec<String> =
                exec_labels.iter().map(|l| l.text().to_string()).collect();
            assert!(
                exec_texts
                    .iter()
                    .any(|t| t == "Line one Line two Line three"),
                "left list subtitle did not update: {exec_texts:?}"
            );

            // 3. Quick-pick popovers for model & thought level (cached tool `eng-a`).
            let mut pickers = Vec::new();
            collect_menu_buttons_in_widget(ctrl.route_detail_widget().upcast_ref(), &mut pickers);
            let model_picker = pickers
                .iter()
                .find(|b| b.has_css_class("settings-route-model-picker"))
                .expect("model quick picker")
                .clone();
            let thought_picker = pickers
                .iter()
                .find(|b| b.has_css_class("settings-route-thought-picker"))
                .expect("thought quick picker")
                .clone();

            // Open model popover -> lists Default (Blank) + Model One + Model Two -> pick Model One!
            let model_pop = model_picker.popover().unwrap();
            model_pop.popup();
            pump_gtk_for(Duration::from_millis(20));
            let mut pop_buttons = Vec::new();
            collect_buttons_in_widget(model_pop.child().unwrap().upcast_ref(), &mut pop_buttons);
            let mut pop_texts = Vec::new();
            for btn in &pop_buttons {
                let mut ls = Vec::new();
                collect_labels_in_widget(btn.upcast_ref(), &mut ls);
                if let Some(l) = ls.first() {
                    pop_texts.push(l.text().to_string());
                }
            }
            assert_eq!(
                pop_texts.first().map(String::as_str),
                Some(text(Key::SettingsRouteDefaultBlank))
            );
            let m1_idx = pop_texts
                .iter()
                .position(|t| t.contains("model-1"))
                .expect("model-1 quick pick button");
            pop_buttons[m1_idx].emit_clicked();
            pump_gtk_for(Duration::from_millis(15));
            assert_eq!(
                ctrl.profiles_snapshot()
                    .iter()
                    .find(|p| p.name == "general")
                    .unwrap()
                    .candidates[0]
                    .model,
                "model-1"
            );

            // Thought popover for model-1 -> lists model-specific "Ultra (ultra)"!
            let thought_pop = thought_picker.popover().unwrap();
            thought_pop.popup();
            pump_gtk_for(Duration::from_millis(20));
            let mut t_buttons = Vec::new();
            collect_buttons_in_widget(thought_pop.child().unwrap().upcast_ref(), &mut t_buttons);
            let mut t_texts = Vec::new();
            for btn in &t_buttons {
                let mut ls = Vec::new();
                collect_labels_in_widget(btn.upcast_ref(), &mut ls);
                if let Some(l) = ls.first() {
                    t_texts.push(l.text().to_string());
                }
            }
            assert!(t_texts.iter().any(|t| t.contains("ultra")), "{t_texts:?}");
            let ultra_idx = t_texts.iter().position(|t| t.contains("ultra")).unwrap();
            t_buttons[ultra_idx].emit_clicked();
            pump_gtk_for(Duration::from_millis(15));
            assert_eq!(
                ctrl.profiles_snapshot()
                    .iter()
                    .find(|p| p.name == "general")
                    .unwrap()
                    .candidates[0]
                    .thought_level,
                "ultra"
            );

            // Click Default (Blank) in thought popover -> clears thought_level!
            thought_pop.popup();
            pump_gtk_for(Duration::from_millis(15));
            let mut t_buttons2 = Vec::new();
            collect_buttons_in_widget(thought_pop.child().unwrap().upcast_ref(), &mut t_buttons2);
            t_buttons2[0].emit_clicked();
            pump_gtk_for(Duration::from_millis(15));
            assert_eq!(
                ctrl.profiles_snapshot()
                    .iter()
                    .find(|p| p.name == "general")
                    .unwrap()
                    .candidates[0]
                    .thought_level,
                ""
            );

            // 4. Switch to `verify` (uses uncached `eng-b`) -> verification hint + disabled no-cache item!
            let verify_key = ctrl.find_profile_key_by_name("verify").unwrap();
            ctrl.select_profile(verify_key);
            pump_gtk_for(Duration::from_millis(20));
            let mut v_labels = Vec::new();
            collect_labels_in_widget(ctrl.route_detail_widget().upcast_ref(), &mut v_labels);
            let v_texts: Vec<String> = v_labels.iter().map(|l| l.text().to_string()).collect();
            assert!(
                v_texts
                    .iter()
                    .any(|t| t == text(Key::SettingsRouteVerificationHint)),
                "verification hint missing: {v_texts:?}"
            );
            let mut v_pickers = Vec::new();
            collect_menu_buttons_in_widget(ctrl.route_detail_widget().upcast_ref(), &mut v_pickers);
            let v_model_pop = v_pickers
                .iter()
                .find(|b| b.has_css_class("settings-route-model-picker"))
                .unwrap()
                .popover()
                .unwrap();
            v_model_pop.popup();
            pump_gtk_for(Duration::from_millis(15));
            let mut v_pop_btns = Vec::new();
            collect_buttons_in_widget(v_model_pop.child().unwrap().upcast_ref(), &mut v_pop_btns);
            assert_eq!(v_pop_btns.len(), 2);
            assert!(
                !v_pop_btns[1].is_sensitive(),
                "no-cache hint item must be disabled"
            );
            v_model_pop.popdown();

            // 5. Over-280 description blocks save and switches back to Routing tab.
            ctrl.select_profile(general_key);
            pump_gtk_for(Duration::from_millis(15));
            let mut entries2 = Vec::new();
            collect_entries_in_widget(ctrl.route_detail_widget().upcast_ref(), &mut entries2);
            let desc2 = entries2
                .iter()
                .find(|e| e.has_css_class("settings-route-desc-entry"))
                .unwrap();
            desc2.set_text(&"x".repeat(281));
            ctrl.set_visible_page("general");
            ctrl.trigger_save();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_saving() && c.footer_has_error())
        });
        {
            let ctrl = handle.controller().unwrap();
            assert_eq!(ctrl.active_tab(), SettingsTab::Routing);
            assert_eq!(
                ctrl.footer_status_text(),
                text(Key::SettingsRouteDescriptionError)
            );

            // Set valid description and save -> persisted to [profile_descriptions].
            let mut entries = Vec::new();
            collect_entries_in_widget(ctrl.route_detail_widget().upcast_ref(), &mut entries);
            let desc = entries
                .iter()
                .find(|e| e.has_css_class("settings-route-desc-entry"))
                .unwrap();
            desc.set_text("Daily development route");
            ctrl.trigger_save();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(25));
            handle.controller().is_none() && handle.window().is_none()
        });
        let saved_cfg = Config::load(&config_path, &home).unwrap();
        assert_eq!(
            saved_cfg
                .profile_descriptions
                .get("general")
                .map(String::as_str),
            Some("Daily development route")
        );

        // 6. Reopen, clear description to blank, save -> key removed from [profile_descriptions]!
        let handle2 = SettingsTestHandle::open_full_with_host_and_extras(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            saved_cfg.runtime_settings(),
            saved_cfg.configured_workspaces().clone(),
            saved_cfg.engines.clone(),
            saved_cfg.profiles.clone(),
            saved_cfg.profile_descriptions.clone(),
            catalog,
            |_| {},
            false,
        );
        pump_gtk_for(Duration::from_millis(30));
        {
            let ctrl = handle2.controller().unwrap();
            ctrl.set_visible_page("routing");
            let general_key = ctrl.find_profile_key_by_name("general").unwrap();
            ctrl.select_profile(general_key);
            pump_gtk_for(Duration::from_millis(15));
            let mut entries = Vec::new();
            collect_entries_in_widget(ctrl.route_detail_widget().upcast_ref(), &mut entries);
            let desc = entries
                .iter()
                .find(|e| e.has_css_class("settings-route-desc-entry"))
                .unwrap();
            assert_eq!(desc.text().as_str(), "Daily development route");
            desc.set_text("");
            ctrl.trigger_save();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(25));
            handle2.controller().is_none() && handle2.window().is_none()
        });
        let cleared_cfg = Config::load(&config_path, &home).unwrap();
        assert!(!cleared_cfg.profile_descriptions.contains_key("general"));

        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
        win.destroy();
        pump_gtk_for(Duration::from_millis(30));
    });
}

#[test]
fn anl_lnx_03b_shell_subtraction_reveal_button_and_stats_auto_passed() {
    use anulus_core::{
        AccessMode, AnulusHost, Config, HostOverview, PendingDispatch, ProtocolKind,
        ProtocolSessionOverview, ReasonCode, Role, SessionOverview, TaskOverview,
        UndeliveredReceipt, WorkspaceOverview,
        agent::{PermissionMode, SessionControls, SessionState},
        guardrails::BriefVersion,
        ledger::{DerivedTaskState, TaskStatus},
        orchestrator::HostOptions,
    };
    use gtk4::{gio, prelude::*};
    use i18n::{Key, Locale, LocaleGuard, text};
    use libadwaita::prelude::AdwApplicationWindowExt;
    use stats::StatsTestHandle;
    use std::{cell::Cell, fs, rc::Rc, sync::Arc, time::Duration};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1 = root.join("l1");
        let l2 = root.join("l2");
        let l3 = root.join("l3");
        let runs_dir = l1.join("runs");
        for p in [&home, &l1, &l2, &l3, &runs_dir] {
            fs::create_dir_all(p).unwrap();
        }
        let sample_file = l2.join("readme.md");
        fs::write(&sample_file, "# Hello\n").unwrap();
        let now_secs = 1_750_000_000i64;
        fs::write(
            runs_dir.join("2026-12.jsonl"),
            serde_json::json!({
                "ts": "2025-06-15T12:00:00Z",
                "event_id": "evt-nh-1",
                "host": "test-host",
                "task_id": "AUTO-1",
                "job_id": "job-nh-1",
                "event": "needs_human",
                "role": "VERIFY",
                "engine": "primary",
                "model": "m-v1",
                "model_family": "demo",
                "profile": "verify",
                "reason_code": "human_gate",
                "duration_sec": 12
            })
            .to_string()
                + "\n",
        )
        .unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "l1"

[[level2]]
id = "studio"
path = "l2"

[[level3]]
id = "studio/repo"
path = "l3"
level2 = "studio"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        // 1. Editor right-pane reveal button: hidden with no root, root dir in tree mode, file path in file mode.
        let editor_worker = worker::Worker::new();
        let editor_win = libadwaita::ApplicationWindow::builder()
            .default_width(800)
            .default_height(600)
            .build();
        let toggle = gtk4::ToggleButton::new();
        let editor = editor::Editor::new(&editor_worker, &editor_win, &toggle);
        editor_win.set_content(Some(&editor.widget));
        editor_win.present();
        pump_gtk_for(Duration::from_millis(25));
        assert!(
            !editor.test_reveal_visible(),
            "reveal button must be hidden before any workspace root is set"
        );
        assert_eq!(editor.test_reveal_target(), None);

        editor.set_root(l2.clone(), || {});
        pump_gtk_for(Duration::from_millis(30));
        assert!(editor.test_reveal_visible());
        assert_eq!(editor.test_reveal_target(), Some((l2.clone(), true)));

        editor.open(location::Location {
            path: sample_file.clone(),
            line: None,
            col: None,
        });
        let canon_file = sample_file.canonicalize().unwrap();
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            editor.test_document_path().as_deref() == Some(canon_file.as_path())
        });
        assert!(editor.test_reveal_visible());
        assert_eq!(editor.test_reveal_target(), Some((canon_file, false)));
        editor_win.destroy();
        pump_gtk_for(Duration::from_millis(20));

        // 2. Main window shell subtraction: 0 sidebar signoff cards, no Stop/Sign in middle header, ReturnBtn kept.
        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestShell03B")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path.clone(),
                home: home.clone(),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            window.test_overview().is_some()
        });

        let make_proto = || ProtocolSessionOverview {
            protocol: ProtocolKind::Acp,
            state: SessionState::Ready,
            pending_approvals: Vec::new(),
            pending_inbox_count: 0,
            queued_user_turns: Vec::new(),
            permission_mode: PermissionMode::Interactive,
            access_mode: AccessMode::Write,
            permission_locked: false,
            can_switch_permission_live: true,
            controls: SessionControls::default(),
            active_turn: None,
            capabilities: None,
            engine_session_id: None,
            exit: None,
        };

        let overview = HostOverview {
            workspaces: vec![
                WorkspaceOverview {
                    id: "daily".into(),
                    path: l1.clone(),
                    role: Role::L1,
                    parent: None,
                },
                WorkspaceOverview {
                    id: "studio".into(),
                    path: l2.clone(),
                    role: Role::L2Interactive,
                    parent: None,
                },
                WorkspaceOverview {
                    id: "studio/repo".into(),
                    path: l3.clone(),
                    role: Role::L3,
                    parent: Some("studio".into()),
                },
            ],
            tasks: vec![TaskOverview {
                workspace: "studio".into(),
                task_id: "GATE-1".into(),
                title: "待签收测试".into(),
                derived: DerivedTaskState {
                    status: TaskStatus::NeedsHuman,
                    current_brief_version: None,
                    next_brief_version: Some("v1".parse::<BriefVersion>().unwrap()),
                    pending_verify_version: None,
                    awaiting_approval: false,
                },
                project: None,
                plan_path: None,
                plan_line: None,
            }],
            sessions: vec![
                SessionOverview {
                    session_id: "parent-s".into(),
                    label: Some("Parent".into()),
                    title: None,
                    brief_version: None,
                    role: Role::L2Interactive,
                    workspace: "studio".into(),
                    cwd: l2.clone(),
                    engine: "primary".into(),
                    model: None,
                    requested_model: None,
                    job_id: None,
                    task_id: None,
                    governance_workspace: None,
                    parent_session_id: None,
                    parent_job_id: None,
                    handoff_origin: None,
                    batch_id: None,
                    waiting_reply: false,
                    protocol: make_proto(),
                },
                SessionOverview {
                    session_id: "child-s".into(),
                    label: None,
                    title: None,
                    brief_version: Some("v1".into()),
                    role: Role::L3,
                    workspace: "studio/repo".into(),
                    cwd: l3.clone(),
                    engine: "primary".into(),
                    model: None,
                    requested_model: None,
                    job_id: Some("job-c".into()),
                    task_id: Some("GATE-1".into()),
                    governance_workspace: Some("studio".into()),
                    parent_session_id: Some("parent-s".into()),
                    parent_job_id: None,
                    handoff_origin: None,
                    batch_id: None,
                    waiting_reply: false,
                    protocol: make_proto(),
                },
            ],
            pending_dispatches: vec![PendingDispatch {
                job_id: "job-p".into(),
                task_id: "PEND-1".into(),
                target: "studio/repo".into(),
                role: Role::L3,
                parent_session_id: "parent-s".into(),
            }],
            batches: Vec::new(),
            locks: Vec::new(),
            undelivered_receipts: vec![UndeliveredReceipt {
                receipt_id: "r-1".into(),
                workspace: "studio".into(),
                caller_session_id: "parent-s".into(),
                job_id: "job-r".into(),
                batch_id: None,
                role: Role::L3,
                task_id: "DONE-1".into(),
                brief_version: Some("v1".parse::<BriefVersion>().unwrap()),
                status: "delivered".into(),
                reason_code: ReasonCode::Ok,
                engine: "primary".into(),
                model: None,
                report_path: None,
                artifact_version: None,
                execution_cwd: l3.clone(),
                summary: "ok".into(),
                envelope: "[ANULUS OUTCOME]".into(),
                created_at: "2026-12-21T00:00:00+00:00".parse().unwrap(),
            }],
            diagnostics: std::collections::BTreeMap::new(),
        };

        window.test_render_overview(overview);
        pump_gtk_for(Duration::from_millis(30));

        assert!(!has_css_class_in_subtree(
            window.tree.upcast_ref(),
            "notice-signoff"
        ));
        assert!(has_css_class_in_subtree(
            window.tree.upcast_ref(),
            "notice-receipt"
        ));
        assert!(has_css_class_in_subtree(
            window.tree.upcast_ref(),
            "notice-dispatch"
        ));

        // Select child session: ReturnBtn visible, zero Stop/Sign buttons anywhere in main window!
        window.select("child-s");
        pump_gtk_for(Duration::from_millis(30));
        assert!(window.test_parent_button().is_visible());
        let mut all_buttons = Vec::new();
        collect_buttons_in_widget(window.widget.upcast_ref(), &mut all_buttons);
        assert!(
            !all_buttons
                .iter()
                .any(|b| b.label().as_deref() == Some(text(Key::StopBtn))),
            "middle header must not render StopBtn"
        );
        assert!(
            !all_buttons
                .iter()
                .any(|b| b.label().as_deref() == Some(text(Key::SignBtn))),
            "middle header must not render SignBtn"
        );

        // Sidebar session context menu offers Terminate (StopBtn).
        window.test_show_session_context_menu(window.tree.upcast_ref(), "child-s".into());
        assert!(window.test_has_session_context_popover());
        window.dismiss_session_context_popover();
        assert!(!window.test_has_session_context_popover());

        window.widget.destroy();
        pump_gtk_for(Duration::from_millis(30));

        // 3. Stats dialog displays Auto-passed / 自验通过 with green class & tooltip in both locales.
        let cfg = Config::load(&config_path, &home).unwrap();
        let host = Arc::new(
            AnulusHost::new(
                cfg,
                HostOptions::new("test-host", root.join("anulus"), root.join("skills")),
            )
            .unwrap(),
        );
        let stats_worker = worker::Worker::new();
        {
            let h = host.clone();
            let p = config_path.clone();
            let ready = Rc::new(Cell::new(false));
            stats_worker.call(
                move |state| {
                    *state = worker::Backend::with_host(Some(h), p);
                },
                {
                    let ready = ready.clone();
                    move |()| ready.set(true)
                },
            );
            wait_until(|| {
                pump_gtk_for(Duration::from_millis(16));
                ready.get()
            });
        }
        for (locale, expected_label) in [(Locale::ZhHans, "自验通过"), (Locale::En, "Auto-passed")]
        {
            let _guard = LocaleGuard::enter(locale);
            let s_win = libadwaita::ApplicationWindow::builder()
                .default_width(960)
                .default_height(700)
                .build();
            s_win.present();
            let st_handle = StatsTestHandle::open_with_options(
                stats_worker.clone(),
                vec!["daily".into()],
                stats::StatsSection::Runs,
                now_secs,
                None,
                |_| {},
            );
            wait_until(|| {
                pump_gtk_for(Duration::from_millis(20));
                st_handle
                    .controller()
                    .is_some_and(|c| !c.is_loading() && c.current_report().is_some())
            });
            let stats_win = st_handle.window().unwrap();
            let mut labels = Vec::new();
            collect_labels_in_widget(stats_win.upcast_ref(), &mut labels);
            let nh_label = labels
                .iter()
                .find(|l| l.text() == expected_label)
                .unwrap_or_else(|| panic!("missing '{expected_label}' label in stats window"));
            assert!(
                nh_label.has_css_class("stats-rate-ok"),
                "Auto-passed label must carry green stats-rate-ok class"
            );
            let parent_tip = nh_label
                .parent()
                .and_then(|p| p.tooltip_text())
                .map(|s| s.to_string());
            assert_eq!(
                parent_tip.as_deref(),
                Some(text(Key::StatsEventNeedsHumanTooltip))
            );
            stats_win.close();
            wait_until(|| {
                pump_gtk_for(Duration::from_millis(16));
                st_handle.controller().is_none()
            });
            s_win.destroy();
            pump_gtk_for(Duration::from_millis(20));
        }

        let cleared = Rc::new(Cell::new(false));
        stats_worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
    });
}

#[test]
fn anl_lnx_03b_v2_unsaved_or_colliding_draft_probe_guard_and_isolation() {
    use anulus_core::{
        AnulusHost, Config, EngineCatalogEntry, agent::ModelOption, orchestrator::HostOptions,
    };
    use i18n::{Key, text};
    use settings::SettingsTestHandle;
    use std::{cell::Cell, fs, os::unix::fs::PermissionsExt, rc::Rc, sync::Arc, time::Duration};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1 = root.join("l1");
        let data_dir = root.join("data");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&l1).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        let probe_log = root.join("probe.log");
        let mock_probe = root.join("mock_probe.sh");
        fs::write(
            &mock_probe,
            r#"#!/bin/sh
printf 'invoked:%s\n' "$2" >> "$1"
exit 1
"#,
        )
        .unwrap();
        let mut perms = fs::metadata(&mock_probe).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_probe, perms).unwrap();

        let pre_cached = std::collections::BTreeMap::from([(
            "acp-mock".to_owned(),
            EngineCatalogEntry {
                engine: "acp-mock".into(),
                models: vec![ModelOption {
                    id: "acp-cached-v1".into(),
                    name: "ACP Cached".into(),
                    description: None,
                    thought_levels: Vec::new(),
                    default_thought_level_id: None,
                }],
                thought_levels: Vec::new(),
                updated_at_ms: 1_700_000_000_000,
            },
        )]);
        fs::write(
            data_dir.join("engine_catalog.json"),
            serde_json::to_string(&pre_cached).unwrap(),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "l1"

[engines.acp-mock]
program = "/bin/sh"
protocol = "acp"
enforce_landlock = false
protocol_args = [{}, {}, "acp"]

[engines.codex-mock]
program = "/bin/sh"
protocol = "codex"
enforce_landlock = false
protocol_args = [{}, {}, "codex"]

[profiles]
general = [{{ engine = "acp-mock" }}]
"#,
                serde_json::to_string(mock_probe.to_str().unwrap()).unwrap(),
                serde_json::to_string(probe_log.to_str().unwrap()).unwrap(),
                serde_json::to_string(mock_probe.to_str().unwrap()).unwrap(),
                serde_json::to_string(probe_log.to_str().unwrap()).unwrap(),
            ),
        )
        .unwrap();

        let cfg = Config::load(&config_path, &home).unwrap();
        let options = HostOptions::new("test-host", root.join("anulus"), root.join("skills"))
            .with_data_dir(data_dir);
        let host = Arc::new(AnulusHost::new(cfg, options).unwrap());
        let cfg = Config::load(&config_path, &home).unwrap();
        let worker = worker::Worker::new();
        {
            let h = host.clone();
            let p = config_path.clone();
            let ready = Rc::new(Cell::new(false));
            worker.call(
                move |state| {
                    *state = worker::Backend::with_host(Some(h), p);
                },
                {
                    let ready = ready.clone();
                    move |()| ready.set(true)
                },
            );
            wait_until(|| {
                pump_gtk_for(Duration::from_millis(16));
                ready.get()
            });
        }

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(900)
            .default_height(640)
            .build();
        win.present();

        let handle = SettingsTestHandle::open_full_with_host_and_extras(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            cfg.runtime_settings(),
            cfg.configured_workspaces().clone(),
            cfg.engines.clone(),
            cfg.profiles.clone(),
            cfg.profile_descriptions.clone(),
            host.cached_engine_catalog(),
            |_| {},
            false,
        );
        pump_gtk_for(Duration::from_millis(40));

        {
            let ctrl = handle.controller().unwrap();
            ctrl.set_visible_page("tools");
            let acp_key = ctrl.find_key_by_id("acp-mock").unwrap();
            let codex_key = ctrl.find_key_by_id("codex-mock").unwrap();

            // 1. Rename persisted `codex-mock` to collide with persisted `acp-mock` without saving.
            ctrl.select_engine(codex_key);
            ctrl.set_id_text("acp-mock");
            assert_eq!(
                ctrl.catalog_summary_text(),
                text(Key::SettingsCatalogNotCached),
                "colliding draft must not borrow acp-mock's cached catalog"
            );
            ctrl.probe_selected_engine_catalog();
            assert!(!ctrl.is_probing_selected_catalog());
            assert!(ctrl.catalog_error_visible());
            assert_eq!(
                ctrl.catalog_error_text(),
                text(Key::SettingsCatalogSaveFirstHint)
            );
            assert!(
                !probe_log.exists(),
                "colliding renamed draft must send zero probe RPC"
            );

            // Switch to real `acp-mock`: its cache & error state must remain unpolluted.
            ctrl.select_engine(acp_key);
            assert!(ctrl.catalog_summary_text().contains('1'));
            assert!(
                !ctrl.catalog_error_visible(),
                "acp-mock must not inherit SaveFirstHint from colliding draft"
            );
            // Probing `acp-mock` while an ID conflict exists must also be blocked without RPC.
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.catalog_error_visible());
            assert_eq!(
                ctrl.catalog_error_text(),
                text(Key::SettingsCatalogSaveFirstHint)
            );
            assert!(!probe_log.exists(), "conflicting ID must block probe RPC");
            ctrl.dismiss_selected_catalog_error();
            assert!(!ctrl.catalog_error_visible());

            // Restore `codex-mock` ID.
            ctrl.select_engine(codex_key);
            ctrl.set_id_text("codex-mock");
            ctrl.dismiss_selected_catalog_error();

            // 2. Brand-new draft named `acp-mock`: zero RPC, no cache borrowing, no error pollution.
            ctrl.add_custom_engine();
            let new_key = ctrl.find_key_by_id("custom").unwrap();
            ctrl.set_id_text("acp-mock");
            assert_eq!(
                ctrl.catalog_summary_text(),
                text(Key::SettingsCatalogNotCached)
            );
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.catalog_error_visible());
            assert_eq!(
                ctrl.catalog_error_text(),
                text(Key::SettingsCatalogSaveFirstHint)
            );
            assert!(
                !probe_log.exists(),
                "unsaved new draft named acp-mock must send zero probe RPC"
            );
            ctrl.select_engine(acp_key);
            assert!(ctrl.catalog_summary_text().contains('1'));
            assert!(
                !ctrl.catalog_error_visible(),
                "acp-mock error state must not be polluted by new colliding draft"
            );
            ctrl.remove_engine(new_key);

            // 3. Editing launch-relevant fields (program / protocol / args / env / env_unset) on
            //    persisted `codex-mock` without saving must block probe with zero RPC.
            ctrl.select_engine(codex_key);
            let orig_args = ctrl
                .drafts_snapshot()
                .into_iter()
                .find(|d| d.key == codex_key)
                .unwrap()
                .args_text;

            ctrl.set_command_text("/usr/bin/env");
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.catalog_error_visible());
            assert_eq!(
                ctrl.catalog_error_text(),
                text(Key::SettingsCatalogSaveFirstHint)
            );
            assert!(
                !probe_log.exists(),
                "edited command must not send probe RPC"
            );
            ctrl.set_command_text("/bin/sh");
            ctrl.dismiss_selected_catalog_error();

            ctrl.set_protocol_index(0); // Codex -> ACP
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.catalog_error_visible());
            assert!(
                !probe_log.exists(),
                "edited protocol must not send probe RPC"
            );
            ctrl.set_protocol_index(1);
            ctrl.dismiss_selected_catalog_error();

            ctrl.set_args_text("--changed");
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.catalog_error_visible());
            assert!(!probe_log.exists(), "edited args must not send probe RPC");
            ctrl.set_args_text(&orig_args);
            ctrl.dismiss_selected_catalog_error();

            ctrl.set_env_add_text("EXTRA_FLAG=1");
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.catalog_error_visible());
            assert!(!probe_log.exists(), "edited env must not send probe RPC");
            ctrl.set_env_add_text("");
            ctrl.dismiss_selected_catalog_error();

            ctrl.set_env_unset_text("SOME_VAR");
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.catalog_error_visible());
            assert!(
                !probe_log.exists(),
                "edited env_unset must not send probe RPC"
            );
            ctrl.set_env_unset_text("");
            ctrl.dismiss_selected_catalog_error();

            // Restored persisted draft is probeable again.
            let drafts = ctrl.drafts_snapshot();
            let codex_draft = drafts.iter().find(|d| d.key == codex_key).unwrap();
            assert_eq!(
                codex_draft.probeable_persisted_id(&drafts).as_deref(),
                Some("codex-mock")
            );
        }

        if let Some(w) = handle.window() {
            w.close();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            handle.controller().is_none()
        });
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
        win.destroy();
        pump_gtk_for(Duration::from_millis(30));
    });
}

#[test]
fn anl_lnx_03b_v2_reload_monotonic_probe_generation_drops_stale_callback() {
    use anulus_core::{AnulusHost, Config, orchestrator::HostOptions};
    use settings::SettingsTestHandle;
    use std::{cell::Cell, fs, os::unix::fs::PermissionsExt, rc::Rc, sync::Arc, time::Duration};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1 = root.join("l1");
        let data_dir = root.join("data");
        let gate_dir = root.join("gate");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&l1).unwrap();
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&gate_dir).unwrap();

        let mock_probe = root.join("gated_probe_acp.sh");
        fs::write(
            &mock_probe,
            r#"#!/bin/sh
gate_dir="$1"
if mkdir "$gate_dir/slot-1" 2>/dev/null; then
    run=1
    model_id="stale-probe-1"
else
    mkdir "$gate_dir/slot-2" 2>/dev/null || true
    run=2
    model_id="fresh-probe-2"
fi
printf '%s\n' "$$" > "$gate_dir/started-$run"
while [ ! -f "$gate_dir/release-$run" ]; do
    sleep 0.04
done
while IFS= read -r line; do
    id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"mock","version":"1.0"}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"probe-sess-%s","models":{"availableModels":[{"modelId":"%s","name":"%s"}],"currentModelId":"%s"},"configOptions":[]}}\n' "$id" "$run" "$model_id" "$model_id" "$model_id"
            printf 'done\n' > "$gate_dir/done-$run"
            ;;
    esac
done
"#,
        )
        .unwrap();
        let mut perms = fs::metadata(&mock_probe).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_probe, perms).unwrap();

        let config_path = root.join("config.toml");
        let config_body = |confirm: bool| {
            format!(
                r#"
confirm_before_dispatch = {confirm}

[level1]
id = "daily"
path = "l1"

[engines.acp-mock]
program = "/bin/sh"
protocol = "acp"
enforce_landlock = false
protocol_args = [{}, {}]

[profiles]
general = [{{ engine = "acp-mock" }}]
"#,
                serde_json::to_string(mock_probe.to_str().unwrap()).unwrap(),
                serde_json::to_string(gate_dir.to_str().unwrap()).unwrap(),
            )
        };
        fs::write(&config_path, config_body(false)).unwrap();

        let cfg = Config::load(&config_path, &home).unwrap();
        let options = HostOptions::new("test-host", root.join("anulus"), root.join("skills"))
            .with_data_dir(data_dir);
        let host = Arc::new(AnulusHost::new(cfg, options).unwrap());
        let cfg = Config::load(&config_path, &home).unwrap();
        let worker = worker::Worker::new();
        {
            let h = host.clone();
            let p = config_path.clone();
            let ready = Rc::new(Cell::new(false));
            worker.call(
                move |state| {
                    *state = worker::Backend::with_host(Some(h), p);
                },
                {
                    let ready = ready.clone();
                    move |()| ready.set(true)
                },
            );
            wait_until(|| {
                pump_gtk_for(Duration::from_millis(16));
                ready.get()
            });
        }

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(900)
            .default_height(640)
            .build();
        win.present();

        let handle = SettingsTestHandle::open_full_with_host_and_extras(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            cfg.runtime_settings(),
            cfg.configured_workspaces().clone(),
            cfg.engines.clone(),
            cfg.profiles.clone(),
            cfg.profile_descriptions.clone(),
            Vec::new(),
            |_| {},
            false,
        );
        pump_gtk_for(Duration::from_millis(40));

        // 1. Start Probe 1 (held at gate 1).
        let key_before_reload = {
            let ctrl = handle.controller().unwrap();
            ctrl.set_visible_page("tools");
            let key = ctrl.find_key_by_id("acp-mock").unwrap();
            ctrl.select_engine(key);
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.is_probing_selected_catalog());
            assert!(!ctrl.catalog_probe_sensitive());
            key
        };
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            gate_dir.join("started-1").exists()
        });

        // 2. Externally modify config.toml and reload settings from disk.
        fs::write(&config_path, config_body(true)).unwrap();
        {
            let ctrl = handle.controller().unwrap();
            ctrl.reload_from_disk();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            handle.controller().is_some_and(|c| {
                c.confirm_active()
                    && c.find_key_by_id("acp-mock") != Some(key_before_reload)
                    && !c.is_probing_selected_catalog()
            })
        });

        // 3. Start Probe 2 (held at gate 2).
        {
            let ctrl = handle.controller().unwrap();
            let key = ctrl.find_key_by_id("acp-mock").unwrap();
            ctrl.select_engine(key);
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.is_probing_selected_catalog());
            assert!(!ctrl.catalog_probe_sensitive());
            assert!(!ctrl.catalog_is_expanded());
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            gate_dir.join("started-2").exists()
        });

        // 4. Release ONLY Probe 1: core invalidation cancels it and any stale callback is discarded.
        let pid1 = fs::read_to_string(gate_dir.join("started-1"))
            .unwrap()
            .trim()
            .to_owned();
        fs::write(gate_dir.join("release-1"), "go").unwrap();
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            gate_dir.join("done-1").exists()
                || !std::path::Path::new(&format!("/proc/{pid1}")).exists()
        });
        pump_gtk_for(Duration::from_millis(250));
        {
            let ctrl = handle.controller().unwrap();
            assert!(
                ctrl.is_probing_selected_catalog(),
                "stale probe 1 must not clear probe 2 in-flight state"
            );
            assert!(
                !ctrl.catalog_probe_sensitive(),
                "probe button must stay disabled while probe 2 is still in flight"
            );
            assert!(
                !ctrl.catalog_is_expanded(),
                "stale probe 1 must not prematurely expand catalog card"
            );
            assert!(
                ctrl.catalog_entry_for("acp-mock").is_none(),
                "stale probe 1 must not overwrite catalog entry before probe 2 completes"
            );
        }

        // 5. Release Probe 2: now card updates & expands with fresh-probe-2.
        fs::write(gate_dir.join("release-2"), "go").unwrap();
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(25));
            handle
                .controller()
                .is_some_and(|c| !c.is_probing_selected_catalog() && c.catalog_is_expanded())
        });
        {
            let ctrl = handle.controller().unwrap();
            assert!(ctrl.catalog_probe_sensitive());
            let entry = ctrl.catalog_entry_for("acp-mock").unwrap();
            assert_eq!(entry.models.len(), 1);
            assert_eq!(entry.models[0].id, "fresh-probe-2");
        }

        if let Some(w) = handle.window() {
            w.close();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            handle.controller().is_none()
        });
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
        win.destroy();
        pump_gtk_for(Duration::from_millis(30));
    });
}

#[test]
fn anl_lnx_03b_v2_catalog_model_rows_render_monospace_id_when_name_matches_or_empty() {
    use anulus_core::{
        AnulusHost, Config, EngineCatalogEntry, agent::ModelOption, orchestrator::HostOptions,
    };
    use gtk4::prelude::*;
    use settings::SettingsTestHandle;
    use std::{cell::Cell, fs, rc::Rc, sync::Arc, time::Duration};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1 = root.join("l1");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&l1).unwrap();
        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "l1"

[engines.codex-mock]
program = "/bin/sh"
protocol = "codex"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "codex-mock" }]
"#,
        )
        .unwrap();

        let cfg = Config::load(&config_path, &home).unwrap();
        let host = Arc::new(
            AnulusHost::new(
                cfg,
                HostOptions::new("test-host", root.join("anulus"), root.join("skills")),
            )
            .unwrap(),
        );
        let cfg = Config::load(&config_path, &home).unwrap();
        let worker = worker::Worker::new();
        {
            let h = host.clone();
            let p = config_path.clone();
            let ready = Rc::new(Cell::new(false));
            worker.call(
                move |state| {
                    *state = worker::Backend::with_host(Some(h), p);
                },
                {
                    let ready = ready.clone();
                    move |()| ready.set(true)
                },
            );
            wait_until(|| {
                pump_gtk_for(Duration::from_millis(16));
                ready.get()
            });
        }

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(900)
            .default_height(640)
            .build();
        win.present();

        let catalog = vec![EngineCatalogEntry {
            engine: "codex-mock".into(),
            models: vec![
                ModelOption {
                    id: "review-v1".into(),
                    name: "review-v1".into(),
                    description: None,
                    thought_levels: Vec::new(),
                    default_thought_level_id: None,
                },
                ModelOption {
                    id: "bare-id-only".into(),
                    name: String::new(),
                    description: None,
                    thought_levels: Vec::new(),
                    default_thought_level_id: None,
                },
                ModelOption {
                    id: "alpha-pro".into(),
                    name: "Alpha Pro".into(),
                    description: None,
                    thought_levels: Vec::new(),
                    default_thought_level_id: None,
                },
            ],
            thought_levels: Vec::new(),
            updated_at_ms: 1_700_000_000_000,
        }];

        let handle = SettingsTestHandle::open_full_with_host_and_extras(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            cfg.runtime_settings(),
            cfg.configured_workspaces().clone(),
            cfg.engines.clone(),
            cfg.profiles.clone(),
            cfg.profile_descriptions.clone(),
            catalog,
            |_| {},
            false,
        );
        pump_gtk_for(Duration::from_millis(40));

        {
            let ctrl = handle.controller().unwrap();
            ctrl.set_visible_page("tools");
            let key = ctrl.find_key_by_id("codex-mock").unwrap();
            ctrl.select_engine(key);
            ctrl.toggle_catalog_expanded();
            assert!(ctrl.catalog_is_expanded());

            let mut labels = Vec::new();
            collect_labels_in_widget(ctrl.catalog_body_widget().upcast_ref(), &mut labels);

            // name == id -> single monospace ID label
            let same_labels: Vec<&gtk4::Label> =
                labels.iter().filter(|l| l.text() == "review-v1").collect();
            assert_eq!(same_labels.len(), 1);
            assert!(same_labels[0].has_css_class("settings-catalog-model-id"));
            assert!(same_labels[0].has_css_class("monospace"));

            // name == "" -> single monospace ID label
            let empty_labels: Vec<&gtk4::Label> = labels
                .iter()
                .filter(|l| l.text() == "bare-id-only")
                .collect();
            assert_eq!(empty_labels.len(), 1);
            assert!(empty_labels[0].has_css_class("settings-catalog-model-id"));
            assert!(empty_labels[0].has_css_class("monospace"));

            // name != id -> readable name + dimmed monospace ID
            let readable_name = labels
                .iter()
                .find(|l| l.text() == "Alpha Pro")
                .expect("readable name label");
            assert!(readable_name.has_css_class("settings-catalog-model-name"));
            assert!(!readable_name.has_css_class("settings-catalog-model-id"));

            let distinct_id = labels
                .iter()
                .find(|l| l.text() == "alpha-pro")
                .expect("distinct ID label");
            assert!(distinct_id.has_css_class("settings-catalog-model-id"));
            assert!(distinct_id.has_css_class("monospace"));
            assert!(distinct_id.has_css_class("dim-label"));
        }

        if let Some(w) = handle.window() {
            w.close();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            handle.controller().is_none()
        });
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
        win.destroy();
        pump_gtk_for(Duration::from_millis(30));
    });
}

#[test]
fn anl_lnx_03b_v3_reload_new_first_preserves_fresh_catalog_on_disk_and_reopen() {
    use anulus_core::{AnulusHost, Config, EngineCatalogStore, orchestrator::HostOptions};
    use settings::SettingsTestHandle;
    use std::{cell::Cell, fs, os::unix::fs::PermissionsExt, rc::Rc, sync::Arc, time::Duration};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1 = root.join("l1");
        let data_dir = root.join("data");
        let gate_dir = root.join("gate");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&l1).unwrap();
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&gate_dir).unwrap();

        let mock_probe = root.join("gated_probe_new_first.sh");
        fs::write(
            &mock_probe,
            r#"#!/bin/sh
gate_dir="$1"
if mkdir "$gate_dir/slot-1" 2>/dev/null; then
    run=1
    model_id="stale-probe-1"
else
    mkdir "$gate_dir/slot-2" 2>/dev/null || true
    run=2
    model_id="fresh-probe-2"
fi
printf '%s\n' "$$" > "$gate_dir/started-$run"
while [ ! -f "$gate_dir/release-$run" ]; do
    sleep 0.04
done
while IFS= read -r line; do
    id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"mock","version":"1.0"}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"probe-sess-%s","models":{"availableModels":[{"modelId":"%s","name":"%s"}],"currentModelId":"%s"},"configOptions":[]}}\n' "$id" "$run" "$model_id" "$model_id" "$model_id"
            printf 'done\n' > "$gate_dir/done-$run"
            ;;
    esac
done
"#,
        )
        .unwrap();
        let mut perms = fs::metadata(&mock_probe).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_probe, perms).unwrap();

        let config_path = root.join("config.toml");
        let config_body = |confirm: bool| {
            format!(
                r#"
confirm_before_dispatch = {confirm}

[level1]
id = "daily"
path = "l1"

[engines.acp-mock]
program = "/bin/sh"
protocol = "acp"
enforce_landlock = false
protocol_args = [{}, {}]

[profiles]
general = [{{ engine = "acp-mock" }}]
"#,
                serde_json::to_string(mock_probe.to_str().unwrap()).unwrap(),
                serde_json::to_string(gate_dir.to_str().unwrap()).unwrap(),
            )
        };
        fs::write(&config_path, config_body(false)).unwrap();

        let cfg = Config::load(&config_path, &home).unwrap();
        let options = HostOptions::new("test-host", root.join("anulus"), root.join("skills"))
            .with_data_dir(data_dir.clone());
        let host = Arc::new(AnulusHost::new(cfg, options).unwrap());
        let cfg = Config::load(&config_path, &home).unwrap();
        let worker = worker::Worker::new();
        {
            let h = host.clone();
            let p = config_path.clone();
            let ready = Rc::new(Cell::new(false));
            worker.call(
                move |state| {
                    *state = worker::Backend::with_host(Some(h), p);
                },
                {
                    let ready = ready.clone();
                    move |()| ready.set(true)
                },
            );
            wait_until(|| {
                pump_gtk_for(Duration::from_millis(16));
                ready.get()
            });
        }

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(900)
            .default_height(640)
            .build();
        win.present();

        let handle = SettingsTestHandle::open_full_with_host_and_extras(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            cfg.runtime_settings(),
            cfg.configured_workspaces().clone(),
            cfg.engines.clone(),
            cfg.profiles.clone(),
            cfg.profile_descriptions.clone(),
            Vec::new(),
            |_| {},
            false,
        );
        pump_gtk_for(Duration::from_millis(40));

        // 1. Start Probe 1 (held at gate 1).
        let key_before_reload = {
            let ctrl = handle.controller().unwrap();
            ctrl.set_visible_page("tools");
            let key = ctrl.find_key_by_id("acp-mock").unwrap();
            ctrl.select_engine(key);
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.is_probing_selected_catalog());
            key
        };
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            gate_dir.join("started-1").exists()
        });
        let pid1 = fs::read_to_string(gate_dir.join("started-1"))
            .unwrap()
            .trim()
            .to_owned();

        // 2. Externally modify config.toml and reload settings from disk.
        fs::write(&config_path, config_body(true)).unwrap();
        {
            let ctrl = handle.controller().unwrap();
            ctrl.reload_from_disk();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            handle.controller().is_some_and(|c| {
                c.confirm_active()
                    && c.find_key_by_id("acp-mock") != Some(key_before_reload)
                    && !c.is_probing_selected_catalog()
            })
        });

        // 3. Start Probe 2 (held at gate 2).
        {
            let ctrl = handle.controller().unwrap();
            let key = ctrl.find_key_by_id("acp-mock").unwrap();
            ctrl.select_engine(key);
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.is_probing_selected_catalog());
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            gate_dir.join("started-2").exists()
        });

        // 4. Release Probe 2 FIRST so fresh-probe-2 completes and persists.
        fs::write(gate_dir.join("release-2"), "go").unwrap();
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(25));
            handle
                .controller()
                .is_some_and(|c| !c.is_probing_selected_catalog() && c.catalog_is_expanded())
        });
        {
            let ctrl = handle.controller().unwrap();
            let entry = ctrl.catalog_entry_for("acp-mock").unwrap();
            assert_eq!(entry.models[0].id, "fresh-probe-2");
        }
        let disk_before_release1 =
            fs::read_to_string(data_dir.join("engine_catalog.json")).unwrap();
        assert!(disk_before_release1.contains("fresh-probe-2"));
        assert!(!disk_before_release1.contains("stale-probe-1"));

        // 5. Release Probe 1 AFTER Probe 2 has finished: disk, memory, and UI must keep fresh-probe-2.
        fs::write(gate_dir.join("release-1"), "go").unwrap();
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            gate_dir.join("done-1").exists()
                || !std::path::Path::new(&format!("/proc/{pid1}")).exists()
        });
        pump_gtk_for(Duration::from_millis(250));

        {
            let ctrl = handle.controller().unwrap();
            let entry = ctrl.catalog_entry_for("acp-mock").unwrap();
            assert_eq!(entry.models[0].id, "fresh-probe-2");
        }
        let disk_after_release1 = fs::read_to_string(data_dir.join("engine_catalog.json")).unwrap();
        assert!(
            disk_after_release1.contains("fresh-probe-2"),
            "engine_catalog.json lost fresh-probe-2: {disk_after_release1}"
        );
        assert!(
            !disk_after_release1.contains("stale-probe-1"),
            "stale probe 1 overwrote engine_catalog.json: {disk_after_release1}"
        );
        let reopened_store = EngineCatalogStore::open(Some(&data_dir));
        let filter = host.runtime_output_filter();
        let disk_entry = reopened_store
            .list(&filter)
            .into_iter()
            .find(|e| e.engine == "acp-mock")
            .unwrap();
        assert_eq!(disk_entry.models[0].id, "fresh-probe-2");

        // 6. Close Settings and reopen from host cache: must strictly display fresh-probe-2.
        if let Some(w) = handle.window() {
            w.close();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            handle.controller().is_none()
        });

        let cfg2 = Config::load(&config_path, &home).unwrap();
        let reopened_handle = SettingsTestHandle::open_full_with_host_and_extras(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            cfg2.runtime_settings(),
            cfg2.configured_workspaces().clone(),
            cfg2.engines.clone(),
            cfg2.profiles.clone(),
            cfg2.profile_descriptions.clone(),
            host.cached_engine_catalog(),
            |_| {},
            false,
        );
        pump_gtk_for(Duration::from_millis(40));
        {
            let ctrl = reopened_handle.controller().unwrap();
            ctrl.set_visible_page("tools");
            let key = ctrl.find_key_by_id("acp-mock").unwrap();
            ctrl.select_engine(key);
            let entry = ctrl.catalog_entry_for("acp-mock").unwrap();
            assert_eq!(entry.models[0].id, "fresh-probe-2");
            ctrl.toggle_catalog_expanded();
            let mut labels = Vec::new();
            collect_labels_in_widget(ctrl.catalog_body_widget().upcast_ref(), &mut labels);
            assert!(labels.iter().any(|l| l.text() == "fresh-probe-2"));
            assert!(labels.iter().all(|l| l.text() != "stale-probe-1"));
        }

        if let Some(w) = reopened_handle.window() {
            w.close();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            reopened_handle.controller().is_none()
        });
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
        win.destroy();
        pump_gtk_for(Duration::from_millis(30));
    });
}

#[test]
fn anl_lnx_03b_v3_untouched_multiline_env_and_duplicate_unset_allow_direct_probe() {
    use anulus_core::{AnulusHost, Config, orchestrator::HostOptions};
    use i18n::{Key, text};
    use settings::SettingsTestHandle;
    use std::{cell::Cell, fs, os::unix::fs::PermissionsExt, rc::Rc, sync::Arc, time::Duration};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1 = root.join("l1");
        let data_dir = root.join("data");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&l1).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        let probe_log = root.join("probe.log");
        let mock_probe = root.join("mock_env_probe.sh");
        fs::write(
            &mock_probe,
            r#"#!/bin/sh
log_path="$1"
model_id="$2"
printf 'invoked:%s\n' "$model_id" >> "$log_path"
while IFS= read -r line; do
    id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"mock","version":"1.0"}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"probe-sess-%s","models":{"availableModels":[{"modelId":"%s","name":"%s"}],"currentModelId":"%s"},"configOptions":[]}}\n' "$id" "$model_id" "$model_id" "$model_id" "$model_id"
            ;;
    esac
done
"#,
        )
        .unwrap();
        let mut perms = fs::metadata(&mock_probe).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_probe, perms).unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "l1"

[engines.multiline-env]
program = "/bin/sh"
protocol = "acp"
enforce_landlock = false
protocol_args = [{}, {}, "multiline-ok"]
protocol_env = {{ VERIFY_TEST_VAR = "first\nsecond" }}

[engines.dup-unset]
program = "/bin/sh"
protocol = "acp"
enforce_landlock = false
protocol_args = [{}, {}, "dup-unset-ok"]
protocol_env_unset = ["VERIFY_TEST_VAR", "VERIFY_TEST_VAR"]

[profiles]
general = [{{ engine = "multiline-env" }}]
"#,
                serde_json::to_string(mock_probe.to_str().unwrap()).unwrap(),
                serde_json::to_string(probe_log.to_str().unwrap()).unwrap(),
                serde_json::to_string(mock_probe.to_str().unwrap()).unwrap(),
                serde_json::to_string(probe_log.to_str().unwrap()).unwrap(),
            ),
        )
        .unwrap();

        let cfg = Config::load(&config_path, &home).unwrap();
        let options = HostOptions::new("test-host", root.join("anulus"), root.join("skills"))
            .with_data_dir(data_dir);
        let host = Arc::new(AnulusHost::new(cfg, options).unwrap());
        let cfg = Config::load(&config_path, &home).unwrap();
        let worker = worker::Worker::new();
        {
            let h = host.clone();
            let p = config_path.clone();
            let ready = Rc::new(Cell::new(false));
            worker.call(
                move |state| {
                    *state = worker::Backend::with_host(Some(h), p);
                },
                {
                    let ready = ready.clone();
                    move |()| ready.set(true)
                },
            );
            wait_until(|| {
                pump_gtk_for(Duration::from_millis(16));
                ready.get()
            });
        }

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(900)
            .default_height(640)
            .build();
        win.present();

        let handle = SettingsTestHandle::open_full_with_host_and_extras(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            cfg.runtime_settings(),
            cfg.configured_workspaces().clone(),
            cfg.engines.clone(),
            cfg.profiles.clone(),
            cfg.profile_descriptions.clone(),
            Vec::new(),
            |_| {},
            false,
        );
        pump_gtk_for(Duration::from_millis(40));

        // 1. Untouched multiline protocol_env engine must allow direct probe without save prompt.
        let multiline_key = {
            let ctrl = handle.controller().unwrap();
            ctrl.set_visible_page("tools");
            let key = ctrl.find_key_by_id("multiline-env").unwrap();
            ctrl.select_engine(key);
            let drafts = ctrl.drafts_snapshot();
            let draft = drafts.iter().find(|d| d.key == key).unwrap();
            assert!(draft.launch_config_matches_persisted());
            assert_eq!(
                draft.probeable_persisted_id(&drafts).as_deref(),
                Some("multiline-env")
            );
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.is_probing_selected_catalog());
            assert!(!ctrl.catalog_error_visible());
            key
        };
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_probing_selected_catalog() && c.catalog_is_expanded())
        });
        {
            let ctrl = handle.controller().unwrap();
            assert!(!ctrl.catalog_error_visible());
            let entry = ctrl.catalog_entry_for("multiline-env").unwrap();
            assert_eq!(entry.models[0].id, "multiline-ok");
            let log = fs::read_to_string(&probe_log).unwrap();
            assert_eq!(
                log.lines().filter(|l| *l == "invoked:multiline-ok").count(),
                1
            );

            // Editing env_add_text or args_text on multiline-env must still block probe with zero RPC.
            let orig_env = ctrl
                .drafts_snapshot()
                .into_iter()
                .find(|d| d.key == multiline_key)
                .unwrap()
                .env_add_text;
            ctrl.set_env_add_text(&format!("{orig_env}\nEXTRA=1"));
            ctrl.probe_selected_engine_catalog();
            assert!(!ctrl.is_probing_selected_catalog());
            assert!(ctrl.catalog_error_visible());
            assert_eq!(
                ctrl.catalog_error_text(),
                text(Key::SettingsCatalogSaveFirstHint)
            );
            let log_after_edit = fs::read_to_string(&probe_log).unwrap();
            assert_eq!(
                log_after_edit
                    .lines()
                    .filter(|l| *l == "invoked:multiline-ok")
                    .count(),
                1
            );
            ctrl.set_env_add_text(&orig_env);
            ctrl.dismiss_selected_catalog_error();

            let orig_args = ctrl
                .drafts_snapshot()
                .into_iter()
                .find(|d| d.key == multiline_key)
                .unwrap()
                .args_text;
            ctrl.set_args_text("--edited");
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.catalog_error_visible());
            assert_eq!(
                ctrl.catalog_error_text(),
                text(Key::SettingsCatalogSaveFirstHint)
            );
            ctrl.set_args_text(&orig_args);
            ctrl.dismiss_selected_catalog_error();
        }

        // 2. Untouched duplicate protocol_env_unset engine must allow direct probe without save prompt.
        let dup_key = {
            let ctrl = handle.controller().unwrap();
            let key = ctrl.find_key_by_id("dup-unset").unwrap();
            ctrl.select_engine(key);
            let drafts = ctrl.drafts_snapshot();
            let draft = drafts.iter().find(|d| d.key == key).unwrap();
            assert!(draft.launch_config_matches_persisted());
            assert_eq!(
                draft.probeable_persisted_id(&drafts).as_deref(),
                Some("dup-unset")
            );
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.is_probing_selected_catalog());
            assert!(!ctrl.catalog_error_visible());
            key
        };
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_probing_selected_catalog() && c.catalog_is_expanded())
        });
        {
            let ctrl = handle.controller().unwrap();
            assert!(!ctrl.catalog_error_visible());
            let entry = ctrl.catalog_entry_for("dup-unset").unwrap();
            assert_eq!(entry.models[0].id, "dup-unset-ok");
            let log = fs::read_to_string(&probe_log).unwrap();
            assert_eq!(
                log.lines().filter(|l| *l == "invoked:dup-unset-ok").count(),
                1
            );

            // Editing env_unset_text or program on dup-unset must still block probe with zero RPC.
            let orig_unset = ctrl
                .drafts_snapshot()
                .into_iter()
                .find(|d| d.key == dup_key)
                .unwrap()
                .env_unset_text;
            ctrl.set_env_unset_text("VERIFY_TEST_VAR");
            ctrl.probe_selected_engine_catalog();
            assert!(!ctrl.is_probing_selected_catalog());
            assert!(ctrl.catalog_error_visible());
            assert_eq!(
                ctrl.catalog_error_text(),
                text(Key::SettingsCatalogSaveFirstHint)
            );
            let log_after_edit = fs::read_to_string(&probe_log).unwrap();
            assert_eq!(
                log_after_edit
                    .lines()
                    .filter(|l| *l == "invoked:dup-unset-ok")
                    .count(),
                1
            );
            ctrl.set_env_unset_text(&orig_unset);
            ctrl.dismiss_selected_catalog_error();

            ctrl.set_command_text("/usr/bin/env");
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.catalog_error_visible());
            assert_eq!(
                ctrl.catalog_error_text(),
                text(Key::SettingsCatalogSaveFirstHint)
            );
            ctrl.set_command_text("/bin/sh");
            ctrl.dismiss_selected_catalog_error();
        }

        if let Some(w) = handle.window() {
            w.close();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            handle.controller().is_none()
        });
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
        win.destroy();
        pump_gtk_for(Duration::from_millis(30));
    });
}

#[test]
fn anl_lnx_03b_v4_immediate_reload_and_close_invalidate_probe_via_worker_fifo() {
    use anulus_core::{AnulusHost, Config, orchestrator::HostOptions};
    use settings::SettingsTestHandle;
    use std::{
        cell::Cell, fs, os::unix::fs::PermissionsExt, process::Command, rc::Rc, sync::Arc, thread,
        time::Duration,
    };

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1 = root.join("l1");
        let data_dir = root.join("data");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&l1).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        let spawn_marker = root.join("spawned.log");
        let mock_probe = root.join("mock_fifo_gtk_probe.sh");
        fs::write(
            &mock_probe,
            r#"#!/bin/sh
marker="$1"
printf '%s\n' "$$" >> "$marker"
while IFS= read -r line; do
    id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
    case "$line" in
        *'"method":"initialize"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"mock","version":"1.0"}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"gtk-fifo-sess","models":{"availableModels":[{"modelId":"escaped-gtk-model","name":"Escaped GTK"}],"currentModelId":"escaped-gtk-model"},"configOptions":[]}}\n' "$id"
            ;;
    esac
done
"#,
        )
        .unwrap();
        let mut perms = fs::metadata(&mock_probe).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_probe, perms).unwrap();

        let config_path = root.join("config.toml");
        let config_body = |confirm: bool| {
            format!(
                r#"
confirm_before_dispatch = {confirm}

[level1]
id = "daily"
path = "l1"

[engines.acp-mock]
program = "/bin/sh"
protocol = "acp"
enforce_landlock = false
protocol_args = [{}, {}]

[profiles]
general = [{{ engine = "acp-mock" }}]
"#,
                serde_json::to_string(mock_probe.to_str().unwrap()).unwrap(),
                serde_json::to_string(spawn_marker.to_str().unwrap()).unwrap(),
            )
        };
        fs::write(&config_path, config_body(false)).unwrap();

        let cfg = Config::load(&config_path, &home).unwrap();
        let options = HostOptions::new("test-host", root.join("anulus"), root.join("skills"))
            .with_data_dir(data_dir.clone());
        let host = Arc::new(AnulusHost::new(cfg, options).unwrap());
        let cfg = Config::load(&config_path, &home).unwrap();
        let worker = worker::Worker::new();
        {
            let h = host.clone();
            let p = config_path.clone();
            let ready = Rc::new(Cell::new(false));
            worker.call(
                move |state| {
                    *state = worker::Backend::with_host(Some(h), p);
                },
                {
                    let ready = ready.clone();
                    move |()| ready.set(true)
                },
            );
            wait_until(|| {
                pump_gtk_for(Duration::from_millis(16));
                ready.get()
            });
        }

        let win = libadwaita::ApplicationWindow::builder()
            .default_width(900)
            .default_height(640)
            .build();
        win.present();

        let handle = SettingsTestHandle::open_full_with_host_and_extras(
            &win,
            worker.clone(),
            home.clone(),
            config_path.clone(),
            cfg.runtime_settings(),
            cfg.configured_workspaces().clone(),
            cfg.engines.clone(),
            cfg.profiles.clone(),
            cfg.profile_descriptions.clone(),
            Vec::new(),
            |_| {},
            false,
        );
        pump_gtk_for(Duration::from_millis(40));

        // 1. Probe -> Reload while state.lock() is held via FIFO (zero subprocess spawn).
        let fifo_reload = root.join("reload_lock.fifo");
        assert!(
            Command::new("mkfifo")
                .arg(&fifo_reload)
                .status()
                .unwrap()
                .success()
        );
        let engines = host.configured_engines();
        let locker_host = host.clone();
        let locker_fifo = fifo_reload.clone();
        let reload_locker =
            thread::spawn(move || locker_host.update_engines(engines, Some(&locker_fifo)));
        let reload_writer = fs::OpenOptions::new()
            .write(true)
            .open(&fifo_reload)
            .unwrap();

        fs::write(&config_path, config_body(true)).unwrap();
        {
            let ctrl = handle.controller().unwrap();
            ctrl.set_visible_page("tools");
            let key = ctrl.find_key_by_id("acp-mock").unwrap();
            ctrl.select_engine(key);
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.is_probing_selected_catalog());
        }
        // Confirm begin_engine_catalog_probe registered on Worker FIFO before state.lock() is free.
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            host.active_engine_catalog_probe_epoch("acp-mock").is_some()
        });
        {
            let ctrl = handle.controller().unwrap();
            ctrl.reload_from_disk();
        }
        // Reload runs on the same FIFO Worker thread strictly after begin_engine_catalog_probe,
        // invalidating the probe epoch before state.lock() is released.
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            host.active_engine_catalog_probe_epoch("acp-mock").is_none()
        });
        drop(reload_writer);
        let _ = reload_locker.join().unwrap();

        wait_until(|| {
            pump_gtk_for(Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| c.confirm_active() && !c.is_probing_selected_catalog())
        });
        pump_gtk_for(Duration::from_millis(150));

        assert!(
            !spawn_marker.exists(),
            "probe invalidated by immediate reload must not spawn engine subprocess"
        );
        assert!(host.cached_engine_catalog().is_empty());
        assert!(
            !data_dir.join("engine_catalog.json").exists(),
            "probe invalidated by immediate reload must not create engine_catalog.json"
        );
        assert!(
            handle
                .controller()
                .unwrap()
                .catalog_entry_for("acp-mock")
                .is_none()
        );

        // 2. Back-to-back immediate Probe -> Close while state.lock() is held via FIFO.
        let fifo_close = root.join("close_lock.fifo");
        assert!(
            Command::new("mkfifo")
                .arg(&fifo_close)
                .status()
                .unwrap()
                .success()
        );
        let engines = host.configured_engines();
        let locker_host = host.clone();
        let locker_fifo = fifo_close.clone();
        let close_locker =
            thread::spawn(move || locker_host.update_engines(engines, Some(&locker_fifo)));
        let close_writer = fs::OpenOptions::new()
            .write(true)
            .open(&fifo_close)
            .unwrap();

        {
            let ctrl = handle.controller().unwrap();
            let key = ctrl.find_key_by_id("acp-mock").unwrap();
            ctrl.select_engine(key);
            ctrl.probe_selected_engine_catalog();
            assert!(ctrl.is_probing_selected_catalog());
        }
        if let Some(w) = handle.window() {
            w.close();
        }
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            handle.controller().is_none()
        });
        // A FIFO sentinel on Worker proves both begin_engine_catalog_probe and mark_closed's
        // invalidate_engine_catalog_probes ran in order without blocking on state.lock().
        let fifo_flushed = Rc::new(Cell::new(false));
        worker.call(|_| (), {
            let fifo_flushed = fifo_flushed.clone();
            move |()| fifo_flushed.set(true)
        });
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            fifo_flushed.get()
        });
        assert_eq!(host.active_engine_catalog_probe_epoch("acp-mock"), None);

        drop(close_writer);
        let _ = close_locker.join().unwrap();
        pump_gtk_for(Duration::from_millis(150));

        assert!(
            !spawn_marker.exists(),
            "probe invalidated by immediate close must not spawn engine subprocess"
        );
        assert!(host.cached_engine_catalog().is_empty());
        assert!(
            !data_dir.join("engine_catalog.json").exists(),
            "probe invalidated by immediate close must not create engine_catalog.json"
        );

        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            cleared.get()
        });
        drop(host);
        win.destroy();
        pump_gtk_for(Duration::from_millis(30));
    });
}

#[test]
fn anl_lnx_04_stats_analytics_token_roles_outcomes_and_dst_trends() {
    use anulus_core::{
        EventKind, ReasonCode,
        guardrails::BriefVersion,
        ledger::{Timestamp, Usage},
        stats::{Run, TokenTotals},
    };
    use stats::total_tokens;
    use stats_analytics::{
        LocalDate, StatsOutcomeKind, StatsRoleKind, StatsRunStatusFilter, StatsTimePeriod,
        StatsTokenKind, StatsTrendGranularity, filtered_runs, host_distribution, outcome_breakdown,
        rhythm_summary, role_breakdown, token_composition, usage_trend,
    };

    let make_run = |id: &str,
                    ts: &str,
                    event: EventKind,
                    reason: Option<ReasonCode>,
                    host: &str,
                    ws: &str,
                    profile: Option<&str>,
                    model: Option<&str>,
                    duration_sec: Option<u64>,
                    usage: Option<Usage>,
                    summary: Option<&str>| Run {
        workspace: ws.into(),
        host: host.into(),
        task_id: id.into(),
        job_id: Some(format!("job-{id}")),
        brief_version: Some("v1".parse::<BriefVersion>().unwrap()),
        event_id: format!("evt-{id}"),
        ts: Timestamp::parse_from_rfc3339(ts).unwrap(),
        latest_event: event,
        role: event.default_record_role(),
        engine: Some("acp-mock".into()),
        model: model.map(str::to_owned),
        model_family: Some("fam-a".into()),
        profile: profile.map(str::to_owned),
        duration_sec,
        reason_code: reason,
        usage,
        summary: summary.map(str::to_owned),
    };

    // 1. Token 4-slice composition: standard reasoning <= output matches total_tokens exactly.
    let totals = TokenTotals {
        input: 1_200,
        cache_read: 800,
        cache_write: 150,
        output: 500,
        reasoning: 120,
    };
    let slices = token_composition(&totals);
    assert_eq!(slices.len(), 4);
    assert_eq!(slices[0].kind, StatsTokenKind::Input);
    assert_eq!(slices[0].tokens, 1_200);
    assert_eq!(slices[1].kind, StatsTokenKind::Cache);
    assert_eq!(slices[1].tokens, 950); // 800 cache_read + 150 cache_write
    assert_eq!(slices[2].kind, StatsTokenKind::Output);
    assert_eq!(slices[2].tokens, 380); // 500 - 120 (non-reasoning text output)
    assert_eq!(slices[3].kind, StatsTokenKind::Reasoning);
    assert_eq!(slices[3].tokens, 120);
    let slice_sum: u128 = slices.iter().map(|s| s.tokens).sum();
    assert_eq!(slice_sum, total_tokens(&totals));

    // Edge case: reasoning > output clamps text_output to 0 without underflow.
    let over_reasoning = TokenTotals {
        input: 100,
        cache_read: 0,
        cache_write: 0,
        output: 40,
        reasoning: 90,
    };
    let over_slices = token_composition(&over_reasoning);
    assert_eq!(over_slices[2].tokens, 0);
    assert_eq!(over_slices[3].tokens, 90);

    // Edge case: all-zero totals -> 0 shares, no NaN.
    let zero_slices = token_composition(&TokenTotals::default());
    assert!(
        zero_slices
            .iter()
            .all(|s| s.tokens == 0 && s.share == 0.0 && !s.share.is_nan())
    );

    // 2. Role breakdown & outcome breakdown.
    let role_runs = vec![
        make_run(
            "R1",
            "2026-03-07T15:00:00Z",
            EventKind::Delivered,
            None,
            "host-a",
            "daily",
            Some("code"),
            Some("m-a"),
            Some(30),
            Some(Usage {
                input_tokens: Some(400),
                output_tokens: Some(100),
                ..Usage::default()
            }),
            Some("delivered ok"),
        ),
        make_run(
            "R2",
            "2026-03-07T16:00:00Z",
            EventKind::VerifyPassed,
            None,
            "host-a",
            "daily",
            Some("verify_cross"),
            Some("m-b"),
            Some(12),
            Some(Usage {
                input_tokens: Some(200),
                output_tokens: Some(50),
                ..Usage::default()
            }),
            None,
        ),
        make_run(
            "R3",
            "2026-03-07T17:00:00Z",
            EventKind::Failed,
            Some(ReasonCode::EnvIssue),
            "host-b",
            "studio",
            Some("  Verify_Strict "),
            Some("m-b"),
            Some(5),
            Some(Usage {
                input_tokens: Some(100),
                output_tokens: Some(50),
                ..Usage::default()
            }),
            None,
        ),
        make_run(
            "R4",
            "2026-03-07T18:00:00Z",
            EventKind::HandoffDelivered,
            None,
            "host-b",
            "studio",
            Some("general"),
            Some("m-c"),
            Some(20),
            Some(Usage {
                input_tokens: Some(80),
                output_tokens: Some(20),
                ..Usage::default()
            }),
            None,
        ),
        make_run(
            "R5",
            "2026-03-07T19:00:00Z",
            EventKind::VerifyRework,
            Some(ReasonCode::TechBug),
            "host-a",
            "daily",
            Some("verify"),
            Some("m-b"),
            Some(18),
            None,
            None,
        ),
        make_run(
            "R6",
            "2026-03-07T20:00:00Z",
            EventKind::VerifyRework,
            Some(ReasonCode::SpecGap),
            "host-a",
            "daily",
            Some("verify"),
            Some("m-b"),
            Some(15),
            None,
            None,
        ),
        make_run(
            "R7",
            "2026-03-07T21:00:00Z",
            EventKind::GapBlocked,
            Some(ReasonCode::WhitelistGap),
            "host-a",
            "daily",
            Some("code"),
            Some("m-a"),
            Some(10),
            None,
            None,
        ),
        make_run(
            "R8",
            "2026-03-07T22:00:00Z",
            EventKind::NeedsHuman,
            Some(ReasonCode::HumanGate),
            "host-a",
            "daily",
            Some("verify"),
            Some("m-b"),
            Some(14),
            None,
            None,
        ),
        Run {
            role: anulus_core::Role::L1,
            ..make_run(
                "INT-L1",
                "2026-03-07T22:30:00Z",
                EventKind::InteractiveTurn,
                None,
                "host-a",
                "daily",
                Some("general"),
                Some("m-a"),
                Some(8),
                Some(Usage {
                    input_tokens: Some(120),
                    output_tokens: Some(30),
                    ..Usage::default()
                }),
                None,
            )
        },
        Run {
            role: anulus_core::Role::L2Interactive,
            ..make_run(
                "INT-L2",
                "2026-03-07T22:45:00Z",
                EventKind::InteractiveTurn,
                None,
                "host-a",
                "studio",
                Some("general"),
                Some("m-a"),
                Some(9),
                Some(Usage {
                    input_tokens: Some(40),
                    output_tokens: Some(10),
                    ..Usage::default()
                }),
                None,
            )
        },
        Run {
            role: anulus_core::Role::L2Handoff,
            ..make_run(
                "HF-FAIL",
                "2026-03-07T23:00:00Z",
                EventKind::Failed,
                Some(ReasonCode::EnvIssue),
                "host-b",
                "studio",
                Some("general"),
                Some("m-c"),
                Some(5),
                None,
                None,
            )
        },
        Run {
            role: anulus_core::Role::Verify,
            ..make_run(
                "VF-ABORT",
                "2026-03-07T23:10:00Z",
                EventKind::Aborted,
                None,
                "host-b",
                "studio",
                Some("general"),
                Some("m-b"),
                Some(4),
                None,
                None,
            )
        },
    ];
    let roles = role_breakdown(&role_runs);
    assert_eq!(roles.len(), 4);
    assert_eq!(
        roles.iter().map(|r| r.role).collect::<Vec<_>>(),
        StatsRoleKind::ALL
    );
    let l1 = roles.iter().find(|r| r.role == StatsRoleKind::L1).unwrap();
    let l2 = roles.iter().find(|r| r.role == StatsRoleKind::L2).unwrap();
    let l3 = roles.iter().find(|r| r.role == StatsRoleKind::L3).unwrap();
    let verify = roles
        .iter()
        .find(|r| r.role == StatsRoleKind::Verify)
        .unwrap();
    assert_eq!(l1.run_count, 1); // INT-L1
    assert_eq!(l2.run_count, 3); // R4 (HandoffDelivered), INT-L2, HF-FAIL (Failed L2Handoff)
    assert_eq!(l3.run_count, 2); // R1 (Delivered), R7 (GapBlocked)
    assert_eq!(verify.run_count, 6); // R2, R3 (verify* profile), R5, R6, R8, VF-ABORT (Verify role)
    assert_eq!(l1.tokens, 150);
    assert_eq!(l2.tokens, 150); // 100 (R4) + 50 (INT-L2)
    assert_eq!(l3.tokens, 500);
    assert_eq!(verify.tokens, 400);
    let total_role_tokens: u128 = roles.iter().map(|r| r.tokens).sum();
    assert_eq!(total_role_tokens, 1_200);
    let total_role_share: f64 = roles.iter().map(|r| r.token_share).sum();
    assert!((total_role_share - 1.0).abs() < 1e-9);
    assert!((l3.token_share - (500.0 / 1_200.0)).abs() < 1e-9);
    assert_eq!(
        stats_analytics::role_kind_for_event(EventKind::InteractiveTurn),
        StatsRoleKind::L2
    );
    assert_eq!(
        stats_analytics::role_kind_for_event(EventKind::HandoffDelivered),
        StatsRoleKind::L2
    );
    assert_eq!(
        stats_analytics::role_kind_for_event(EventKind::VerifyPassed),
        StatsRoleKind::Verify
    );
    assert_eq!(
        stats_analytics::role_kind_for_event(EventKind::NeedsHuman),
        StatsRoleKind::Verify
    );
    // Zero-token role breakdown has no NaN.
    let zero_roles = role_breakdown(&[Run {
        usage: None,
        ..make_run(
            "ZERO",
            "2026-03-07T23:20:00Z",
            EventKind::Delivered,
            None,
            "host-a",
            "daily",
            None,
            None,
            None,
            None,
            None,
        )
    }]);
    assert!(
        zero_roles
            .iter()
            .all(|r| r.tokens == 0 && r.token_share == 0.0 && !r.token_share.is_nan())
    );

    let outcomes = outcome_breakdown(&role_runs);
    let count_of = |k: StatsOutcomeKind| outcomes.iter().find(|o| o.kind == k).unwrap().count;
    assert_eq!(count_of(StatsOutcomeKind::Passed), 2); // R2 + R8 (NeedsHuman)
    assert_eq!(count_of(StatsOutcomeKind::TechRework), 1); // R5
    assert_eq!(count_of(StatsOutcomeKind::SpecRework), 1); // R6
    assert_eq!(count_of(StatsOutcomeKind::GapBlocked), 1); // R7
    assert_eq!(count_of(StatsOutcomeKind::BlockedOrFailed), 3); // R3 + HF-FAIL + VF-ABORT

    // 3. DST spring-forward (23h day: 2026-03-08 in America/New_York) & fall-back (25h day: 2026-11-01).
    #[allow(deprecated)]
    let ny_tz = {
        let iana = glib::TimeZone::new(Some("America/New_York"));
        if iana.abbreviation(0) == "UTC" {
            // Minimal sandboxes without zoneinfo fall back to UTC for IANA names;
            // GLib's built-in POSIX rule encodes the exact same US Eastern DST transitions.
            glib::TimeZone::new(Some("EST5EDT,M3.2.0/2,M11.1.0/2"))
        } else {
            iana
        }
    };
    let winter_off = ny_tz.offset(ny_tz.find_interval(glib::TimeType::Universal, 1_767_268_800));
    let summer_off = ny_tz.offset(ny_tz.find_interval(glib::TimeType::Universal, 1_782_907_200));
    assert_eq!((winter_off, summer_off), (-18_000, -14_400));
    let spring_runs = vec![
        make_run(
            "SP1",
            "2026-03-07T15:00:00Z",
            EventKind::Delivered,
            None,
            "ny",
            "daily",
            None,
            None,
            Some(10),
            None,
            None,
        ),
        make_run(
            "SP2",
            "2026-03-08T15:00:00Z",
            EventKind::Delivered,
            None,
            "ny",
            "daily",
            None,
            None,
            Some(10),
            None,
            None,
        ),
        make_run(
            "SP3",
            "2026-03-09T15:00:00Z",
            EventKind::Delivered,
            None,
            "ny",
            "daily",
            None,
            None,
            Some(10),
            None,
            None,
        ),
    ];
    let spring_trend = usage_trend(&spring_runs, &ny_tz);
    assert_eq!(spring_trend.granularity, StatsTrendGranularity::Day);
    let spring_dates: Vec<LocalDate> = spring_trend.points.iter().map(|p| p.bucket_date).collect();
    assert_eq!(
        spring_dates,
        vec![
            LocalDate::new(2026, 3, 7),
            LocalDate::new(2026, 3, 8),
            LocalDate::new(2026, 3, 9),
        ]
    );
    let spring_rhythm = rhythm_summary(&spring_runs, &ny_tz);
    assert_eq!(spring_rhythm.active_days, 3);
    assert_eq!(spring_rhythm.longest_streak_days, 3);
    assert_eq!(
        spring_rhythm.peak_day.as_ref().map(|p| p.date_key.as_str()),
        Some("2026-03-09")
    );

    let fall_runs = vec![
        make_run(
            "FA1",
            "2026-10-31T23:30:00Z",
            EventKind::Delivered,
            None,
            "ny",
            "daily",
            None,
            None,
            Some(10),
            None,
            None,
        ), // 19:30 EDT Oct 31 (night)
        make_run(
            "FA2",
            "2026-11-01T05:30:00Z",
            EventKind::Delivered,
            None,
            "ny",
            "daily",
            None,
            None,
            Some(10),
            None,
            None,
        ), // 01:30 EDT Nov 1 (night)
        make_run(
            "FA3",
            "2026-11-01T06:30:00Z",
            EventKind::Delivered,
            None,
            "ny",
            "daily",
            None,
            None,
            Some(10),
            None,
            None,
        ), // 01:30 EST Nov 1 (night)
        make_run(
            "FA4",
            "2026-11-02T17:00:00Z",
            EventKind::Delivered,
            None,
            "ny",
            "daily",
            None,
            None,
            Some(10),
            None,
            None,
        ), // 12:00 EST Nov 2 (afternoon)
    ];
    let fall_trend = usage_trend(&fall_runs, &ny_tz);
    assert_eq!(fall_trend.granularity, StatsTrendGranularity::Day);
    assert_eq!(fall_trend.points.len(), 3);
    assert_eq!(
        fall_trend.points[0].bucket_date,
        LocalDate::new(2026, 10, 31)
    );
    assert_eq!(
        fall_trend.points[1].bucket_date,
        LocalDate::new(2026, 11, 1)
    );
    assert_eq!(fall_trend.points[1].run_count, 2); // Both 01:30 runs merged into Nov 1!
    assert_eq!(
        fall_trend.points[2].bucket_date,
        LocalDate::new(2026, 11, 2)
    );

    let fall_rhythm = rhythm_summary(&fall_runs, &ny_tz);
    assert_eq!(fall_rhythm.active_days, 3);
    assert_eq!(fall_rhythm.longest_streak_days, 3);
    assert_eq!(fall_rhythm.night_run_count, 3);
    assert_eq!(fall_rhythm.night_share, Some(0.75));
    assert_eq!(
        fall_rhythm
            .peak_day
            .as_ref()
            .map(|p| (p.date_key.as_str(), p.run_count)),
        Some(("2026-11-01", 2))
    );
    let period_count = |p: StatsTimePeriod| {
        fall_rhythm
            .periods
            .iter()
            .find(|b| b.period == p)
            .unwrap()
            .run_count
    };
    assert_eq!(period_count(StatsTimePeriod::LateNight), 2);
    assert_eq!(period_count(StatsTimePeriod::Evening), 1);
    assert_eq!(period_count(StatsTimePeriod::Afternoon), 1);
    assert_eq!(period_count(StatsTimePeriod::Morning), 0);

    // 4. Span > 45 days switches automatically to Monday-aligned weekly buckets; span == 45 stays daily.
    let utc = glib::TimeZone::utc();
    let span45 = vec![
        make_run(
            "D0",
            "2026-01-01T12:00:00Z",
            EventKind::Delivered,
            None,
            "h1",
            "daily",
            None,
            None,
            None,
            None,
            None,
        ),
        make_run(
            "D45",
            "2026-02-15T12:00:00Z",
            EventKind::Delivered,
            None,
            "h1",
            "daily",
            None,
            None,
            None,
            None,
            None,
        ),
    ];
    let t45 = usage_trend(&span45, &utc);
    assert_eq!(t45.granularity, StatsTrendGranularity::Day);
    assert_eq!(t45.points.len(), 46);

    let span46 = vec![
        make_run(
            "W0",
            "2026-01-01T12:00:00Z",
            EventKind::Delivered,
            None,
            "h1",
            "daily",
            None,
            None,
            None,
            None,
            None,
        ),
        make_run(
            "W46",
            "2026-02-16T12:00:00Z",
            EventKind::Delivered,
            None,
            "h1",
            "daily",
            None,
            None,
            None,
            None,
            None,
        ),
    ];
    let t46 = usage_trend(&span46, &utc);
    assert_eq!(t46.granularity, StatsTrendGranularity::Week);
    assert!(
        t46.points
            .iter()
            .all(|p| p.bucket_date.weekday_index() == 0)
    );
    assert!(t46.points.len() >= 7);

    // 5. Multi-host distribution sorting (run_count desc, host asc).
    let host_runs = vec![
        make_run(
            "H1",
            "2026-04-01T10:00:00Z",
            EventKind::Delivered,
            None,
            "zeta",
            "daily",
            None,
            None,
            Some(40),
            None,
            None,
        ),
        make_run(
            "H2",
            "2026-04-01T11:00:00Z",
            EventKind::Delivered,
            None,
            "alpha",
            "daily",
            None,
            None,
            Some(20),
            None,
            None,
        ),
        make_run(
            "H3",
            "2026-04-01T12:00:00Z",
            EventKind::Delivered,
            None,
            "beta",
            "daily",
            None,
            None,
            Some(30),
            None,
            None,
        ),
        make_run(
            "H4",
            "2026-04-01T13:00:00Z",
            EventKind::Delivered,
            None,
            "beta",
            "daily",
            None,
            None,
            Some(50),
            None,
            None,
        ),
    ];
    let hosts = host_distribution(&host_runs);
    let host_names: Vec<&str> = hosts.iter().map(|h| h.host.as_str()).collect();
    assert_eq!(host_names, vec!["beta", "alpha", "zeta"]);
    assert_eq!(hosts[0].median_duration_sec, Some(40.0));

    // 6. Runs filtering removes 30-item cap and supports status + case-insensitive keyword search.
    let mut many_runs = Vec::new();
    for i in 0..35usize {
        let day = 1 + (i % 28);
        let ts = format!("2026-05-{day:02}T10:{:02}:00Z", i % 60);
        let event = match i % 5 {
            0 => EventKind::Delivered,
            1 => EventKind::VerifyRework,
            2 => EventKind::GapBlocked,
            3 => EventKind::Failed,
            _ => EventKind::NeedsHuman,
        };
        many_runs.push(make_run(
            &format!("TASK-{i:02}"),
            &ts,
            event,
            None,
            if i == 17 { "needle-host" } else { "std-host" },
            "daily",
            Some("code"),
            Some("model-x"),
            Some(15),
            None,
            if i == 23 {
                Some("Special Keyword Summary")
            } else {
                None
            },
        ));
    }
    assert_eq!(
        StatsRunStatusFilter::ALL,
        [
            StatsRunStatusFilter::All,
            StatsRunStatusFilter::Interactive,
            StatsRunStatusFilter::Passed,
            StatsRunStatusFilter::Rework,
            StatsRunStatusFilter::Blocked,
            StatsRunStatusFilter::Failed,
        ]
    );
    assert_eq!(
        filtered_runs(&many_runs, StatsRunStatusFilter::All, "").len(),
        35
    );
    assert_eq!(
        filtered_runs(&many_runs, StatsRunStatusFilter::Interactive, "").len(),
        0
    );
    let mut with_interactive = many_runs.clone();
    with_interactive.push(Run {
        role: anulus_core::Role::L1,
        ..make_run(
            "SESSION-L1-12345",
            "2026-05-20T12:00:00Z",
            EventKind::InteractiveTurn,
            None,
            "std-host",
            "daily",
            Some("general"),
            Some("model-x"),
            Some(5),
            None,
            None,
        )
    });
    assert_eq!(
        filtered_runs(&with_interactive, StatsRunStatusFilter::Interactive, "")
            .iter()
            .map(|r| r.task_id.as_str())
            .collect::<Vec<_>>(),
        vec!["SESSION-L1-12345"]
    );
    assert_eq!(
        filtered_runs(&with_interactive, StatsRunStatusFilter::Passed, "").len(),
        14
    );
    assert_eq!(
        filtered_runs(&many_runs, StatsRunStatusFilter::Passed, "").len(),
        14
    );
    assert_eq!(
        filtered_runs(&many_runs, StatsRunStatusFilter::Rework, "").len(),
        7
    );
    assert_eq!(
        filtered_runs(&many_runs, StatsRunStatusFilter::Blocked, "").len(),
        7
    );
    assert_eq!(
        filtered_runs(&many_runs, StatsRunStatusFilter::Failed, "").len(),
        7
    );
    assert_eq!(
        filtered_runs(&many_runs, StatsRunStatusFilter::All, "NEEDLE-HOST")
            .iter()
            .map(|r| r.task_id.as_str())
            .collect::<Vec<_>>(),
        vec!["TASK-17"]
    );
    assert_eq!(
        filtered_runs(&many_runs, StatsRunStatusFilter::All, "keyword summary")
            .iter()
            .map(|r| r.task_id.as_str())
            .collect::<Vec<_>>(),
        vec!["TASK-23"]
    );

    // 7. Empty boundary checks.
    assert!(usage_trend(&[], &utc).points.is_empty());
    let empty_rhythm = rhythm_summary(&[], &utc);
    assert_eq!(empty_rhythm.active_days, 0);
    assert_eq!(empty_rhythm.longest_streak_days, 0);
    assert_eq!(empty_rhythm.peak_day, None);
    assert_eq!(empty_rhythm.night_share, None);
    assert!(host_distribution(&[]).is_empty());
}

#[test]
fn anl_lnx_04_stats_analytics_quality_l3_and_cross_family_isolation() {
    use anulus_core::{
        EventKind, ReasonCode, StatsReport,
        ledger::{Timestamp, Usage},
        stats::{AttributedQuality, FamilyStats, Metrics, ModelStats, Run},
    };
    use stats_analytics::{StatsEfficiencyQuadrant, efficiency_matrix, quality_summary};

    let make_run = |id: &str,
                    event: EventKind,
                    family: &str,
                    model: &str,
                    profile: &str,
                    duration: u64,
                    cache_read: Option<u64>,
                    cost: Option<f64>| Run {
        workspace: "daily".into(),
        host: "h1".into(),
        task_id: id.into(),
        job_id: Some(format!("j-{id}")),
        brief_version: None,
        event_id: format!("e-{id}"),
        ts: Timestamp::parse_from_rfc3339("2026-06-01T12:00:00Z").unwrap(),
        latest_event: event,
        role: event.default_record_role(),
        engine: Some("acp".into()),
        model: Some(model.into()),
        model_family: Some(family.into()),
        profile: Some(profile.into()),
        duration_sec: Some(duration),
        reason_code: None,
        usage: Some(Usage {
            input_tokens: Some(500_000),
            cache_read_tokens: cache_read,
            output_tokens: Some(500_000),
            cost_usd: cost,
            ..Usage::default()
        }),
        summary: None,
    };

    let report = StatsReport {
        overall: Metrics {
            total_runs: 6,
            deliveries: 3,
            verify_passed: 3,
            verify_rework: 1,
            rework_rate: Some(0.25),
            tech_bug_rework_rate: Some(0.25),
            ..Metrics::default()
        },
        by_model_family: vec![
            FamilyStats {
                name: "alpha".into(),
                metrics: Metrics::default(),
                models: vec![ModelStats {
                    name: Some("shared-model".into()),
                    is_trial: true,
                    metrics: Metrics::default(),
                }],
            },
            FamilyStats {
                name: "beta".into(),
                metrics: Metrics::default(),
                models: vec![ModelStats {
                    name: Some("shared-model".into()),
                    is_trial: false,
                    metrics: Metrics::default(),
                }],
            },
        ],
        by_model: vec![ModelStats {
            name: Some("shared-model".into()),
            is_trial: false,
            metrics: Metrics::default(),
        }],
        by_engine: Vec::new(),
        by_profile: Vec::new(),
        by_workspace: Vec::new(),
        runs: vec![
            make_run(
                "L1",
                EventKind::Delivered,
                "alpha",
                "shared-model",
                "code",
                20,
                Some(1_000_000),
                Some(4.0),
            ),
            make_run(
                "L2",
                EventKind::Delivered,
                "beta",
                "shared-model",
                "code",
                120,
                Some(0),
                Some(10.0),
            ),
            make_run(
                "VF1",
                EventKind::Failed,
                "alpha",
                "shared-model",
                "general",
                9999,
                Some(0),
                Some(500.0),
            ),
            make_run(
                "VF2",
                EventKind::Aborted,
                "alpha",
                "shared-model",
                "verify_cross",
                8888,
                Some(0),
                Some(400.0),
            ),
            make_run(
                "G1",
                EventKind::GapBlocked,
                "alpha",
                "shared-model",
                "code",
                15,
                None,
                None,
            ),
            Run {
                reason_code: Some(ReasonCode::TechBug),
                ..make_run(
                    "VR1",
                    EventKind::VerifyRework,
                    "beta",
                    "shared-model",
                    "verify",
                    10,
                    None,
                    None,
                )
            },
        ],
        l3_attributed_quality: vec![
            AttributedQuality {
                model_family: "alpha".into(),
                model: Some("shared-model".into()),
                verify_passed: 2,
                verify_rework: 0,
                tech_bug: 0,
                rework_rate: 0.0,
                tech_bug_rework_rate: 0.0,
            },
            AttributedQuality {
                model_family: "beta".into(),
                model: Some("shared-model".into()),
                verify_passed: 1,
                verify_rework: 1,
                tech_bug: 1,
                rework_rate: 0.5,
                tech_bug_rework_rate: 0.5,
            },
        ],
    };

    let q = quality_summary(&report);
    assert_eq!(q.delivered_count, 2);
    assert_eq!(q.gap_blocked_count, 1);
    assert!((q.brief_first_start_rate.unwrap() - (2.0 / 3.0)).abs() < 1e-9);
    assert_eq!(q.verify_intercept_rate, Some(0.25));
    assert_eq!(q.tech_bug_rework_rate, Some(0.25));
    assert_eq!(q.tech_bug_count, 1);
    assert_eq!(q.spec_rework_count, 0);

    // Mixing interactive turns into report.runs must not alter any quality metric.
    let mut report_with_interactive = report.clone();
    report_with_interactive.runs.push(Run {
        role: anulus_core::Role::L1,
        ..make_run(
            "INT-1",
            EventKind::InteractiveTurn,
            "alpha",
            "shared-model",
            "general",
            12,
            None,
            None,
        )
    });
    report_with_interactive.runs.push(Run {
        role: anulus_core::Role::L2Interactive,
        ..make_run(
            "INT-2",
            EventKind::InteractiveTurn,
            "beta",
            "shared-model",
            "general",
            18,
            None,
            None,
        )
    });
    assert_eq!(quality_summary(&report_with_interactive), q);
    // When report.runs contains only interactive turns, delivered_count falls back to overall.deliveries.
    let mut only_interactive = report.clone();
    only_interactive.runs = vec![Run {
        role: anulus_core::Role::L1,
        ..make_run(
            "INT-ONLY",
            EventKind::InteractiveTurn,
            "alpha",
            "shared-model",
            "general",
            10,
            None,
            None,
        )
    }];
    assert_eq!(quality_summary(&only_interactive).delivered_count, 3);

    let matrix = efficiency_matrix(&report);
    assert_eq!(matrix.points.len(), 2);
    let alpha = matrix
        .points
        .iter()
        .find(|p| p.model_family == "alpha")
        .unwrap();
    let beta = matrix
        .points
        .iter()
        .find(|p| p.model_family == "beta")
        .unwrap();

    assert_eq!(alpha.median_duration_sec, Some(20.0));
    assert!((alpha.cache_hit_rate.unwrap() - (1_000_000.0 / 1_500_000.0)).abs() < 1e-9);
    assert!((alpha.cost_per_million_usd.unwrap() - 2.0).abs() < 1e-9);
    assert!(alpha.is_trial);

    assert_eq!(beta.median_duration_sec, Some(120.0));
    assert_eq!(beta.cache_hit_rate, Some(0.0));
    assert!((beta.cost_per_million_usd.unwrap() - 10.0).abs() < 1e-9);
    assert!(!beta.is_trial);

    assert_eq!(matrix.median_duration_reference, Some(70.0));
    assert_eq!(matrix.median_first_pass_reference, Some(0.75));
    assert_eq!(
        matrix.quadrant(alpha),
        Some(StatsEfficiencyQuadrant::FastReliable)
    );
    assert_eq!(
        matrix.quadrant(beta),
        Some(StatsEfficiencyQuadrant::SlowRisky)
    );
}

#[test]
fn anl_lnx_04_xvfb_stats_window_nonmodal_singleton_shortcuts_theme_and_parent_close() {
    use gtk4::{gdk, gio, prelude::*};
    use libadwaita::prelude::AdwApplicationWindowExt;
    use stats::{StatsSection, shortcut_section};

    let ctrl_alt = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
    assert_eq!(
        shortcut_section(gdk::Key::_1, ctrl_alt),
        Some(StatsSection::Overview)
    );
    assert_eq!(
        shortcut_section(gdk::Key::_2, ctrl_alt),
        Some(StatsSection::Usage)
    );
    assert_eq!(
        shortcut_section(gdk::Key::_3, ctrl_alt),
        Some(StatsSection::Quality)
    );
    assert_eq!(
        shortcut_section(gdk::Key::_4, ctrl_alt),
        Some(StatsSection::Rhythm)
    );
    assert_eq!(
        shortcut_section(gdk::Key::_5, ctrl_alt),
        Some(StatsSection::Runs)
    );
    assert_eq!(
        shortcut_section(gdk::Key::KP_3, ctrl_alt),
        Some(StatsSection::Quality)
    );
    assert_eq!(
        shortcut_section(gdk::Key::_1, gdk::ModifierType::CONTROL_MASK),
        None
    );
    assert_eq!(
        shortcut_section(gdk::Key::_1, ctrl_alt | gdk::ModifierType::SUPER_MASK),
        None
    );

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l1 = root.join("l1");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&l1).unwrap();
        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "l1"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestStatsWin04")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path,
                home,
                color: libadwaita::ColorScheme::ForceLight,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });

        // 1. Independent non-modal adw::Window (1040x720 default, 840x560 min).
        window.open_stats_section(StatsSection::Overview);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window
                .test_stats_controller()
                .is_some_and(|c| !c.is_loading())
        });
        let win1 = window.test_stats_window().unwrap();
        let ctrl1 = window.test_stats_controller().unwrap();
        assert!(!win1.is_modal(), "stats window must be non-modal");
        assert!(win1.is_resizable(), "stats window must be resizable");
        assert_eq!(win1.default_width(), 1040);
        assert_eq!(win1.default_height(), 720);
        assert_eq!(win1.size_request(), (840, 560));
        assert_eq!(ctrl1.active_section(), StatsSection::Overview);
        assert!(window.widget.visible_dialog().is_none());

        // 2. Repeated open reuses window, switches target section, and refreshes.
        window.open_stats_section(StatsSection::Quality);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window
                .test_stats_controller()
                .is_some_and(|c| !c.is_loading())
        });
        let win2 = window.test_stats_window().unwrap();
        assert_eq!(win1, win2, "repeated open_stats_section must reuse window");
        assert_eq!(ctrl1.active_section(), StatsSection::Quality);

        // 3. Key controllers installed on both main window and stats window.
        let has_key_ctrl = |w: &gtk4::Widget| {
            let ctrls = w.observe_controllers();
            (0..ctrls.n_items()).any(|i| {
                ctrls
                    .item(i)
                    .and_then(|o| o.downcast::<gtk4::EventControllerKey>().ok())
                    .is_some()
            })
        };
        assert!(has_key_ctrl(window.widget.upcast_ref()));
        assert!(has_key_ctrl(win1.upcast_ref()));

        // 4. Light/dark switch triggers chart redraw cleanly with zero crash.
        let sm = libadwaita::StyleManager::default();
        sm.set_color_scheme(libadwaita::ColorScheme::ForceDark);
        pump_gtk_for(std::time::Duration::from_millis(30));
        sm.set_color_scheme(libadwaita::ColorScheme::ForceLight);
        pump_gtk_for(std::time::Duration::from_millis(30));

        // 5. Closing stats window clears weak reference cleanly.
        drop(ctrl1);
        drop(win2);
        win1.close();
        drop(win1);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_stats_window().is_none()
        });

        // 6. Reopen stats window, then close main window -> stats window closed cleanly (no orphan).
        window.open_stats_section(StatsSection::Rhythm);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_stats_window().is_some()
        });
        let win3 = window.test_stats_window().unwrap();
        let weak_win3 = win3.downgrade();
        drop(win3);
        window.widget.close();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_stats_window().is_none() && weak_win3.upgrade().is_none()
        });
        drop(window);
        pump_gtk_for(std::time::Duration::from_millis(30));
    });
}

#[test]
fn anl_lnx_04_xvfb_five_modules_charts_filters_and_runs_interactions() {
    use anulus_core::ledger::Timestamp;
    use stats::{BreakdownTab, StatsSection, StatsTestHandle};
    use stats_analytics::{StatsRunStatusFilter, StatsTrendMetric};
    use std::{cell::Cell, fs};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        fs::create_dir_all(home.join("root/runs")).unwrap();

        let secret = "SECRET_RUN_SUMMARY_776655";
        let mut events = Vec::new();
        for i in 0..17usize {
            let day = 1 + i;
            let hour = if i % 3 == 0 { 22 } else { 10 };
            let host = if i % 2 == 0 {
                "workstation-a"
            } else {
                "laptop-b"
            };
            let model = if i % 2 == 0 {
                "model-fast"
            } else {
                "model-deep"
            };
            let family = if i % 2 == 0 { "alpha" } else { "beta" };
            let jid = format!("job-l3-{i}");
            events.push(serde_json::json!({
                "ts": format!("2026-12-{day:02}T{hour:02}:15:00Z"),
                "event_id": format!("ev-l3-{i}"),
                "host": host,
                "task_id": format!("ANL-{i:02}"),
                "job_id": jid,
                "brief_version": "v1",
                "event": "delivered",
                "role": "L3",
                "engine": "eng-a",
                "model": model,
                "model_family": family,
                "profile": "code",
                "duration_sec": if i % 2 == 0 { 25 } else { 95 },
                "usage": {
                    "input_tokens": 10000,
                    "cache_read_tokens": 5000,
                    "cache_write_tokens": 1000,
                    "output_tokens": 3000,
                    "reasoning_tokens": 600,
                    "cost_usd": 0.08,
                    "cost_estimated": i % 2 == 1
                },
                "summary": format!("Delivered task {i} token {secret}")
            }));
            events.push(serde_json::json!({
                "ts": format!("2026-12-{day:02}T{hour:02}:30:00Z"),
                "event_id": format!("ev-vf-{i}"),
                "host": host,
                "task_id": format!("ANL-{i:02}"),
                "job_id": format!("job-vf-{i}"),
                "parent_job_id": format!("job-l3-{i}"),
                "brief_version": "v1",
                "event": if i % 4 == 0 { "verify_rework" } else { "verify_passed" },
                "role": "VERIFY",
                "reason_code": if i % 4 == 0 { "tech_bug" } else { "ok" },
                "engine": "eng-b",
                "model": "verify-model",
                "model_family": "gamma",
                "profile": "verify_cross",
                "duration_sec": 14,
                "usage": {"input_tokens": 2000, "output_tokens": 400, "cost_usd": 0.01}
            }));
        }
        fs::write(
            home.join("root/runs/all.jsonl"),
            events.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "home/root"

[engines.eng-a]
program = "/bin/sh"
protocol = "acp"
[engines.eng-a.protocol_env]
API_SECRET = "{secret}"

[engines.eng-b]
program = "/bin/sh"
protocol = "acp"

[profiles]
code = [{{ engine = "eng-a" }}]
"#
            ),
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(std::cell::Cell::new(false));
        let cfg_clone = config_path.clone();
        let home_clone = home.clone();
        worker.call::<worker::Outcome<worker::Choices>>(
            move |state| state.start(cfg_clone, &home_clone),
            {
                let started = started.clone();
                move |res| {
                    res.expect("start host");
                    started.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            started.get()
        });

        let now_secs = Timestamp::parse_from_rfc3339("2026-12-21T00:00:00Z")
            .unwrap()
            .timestamp();
        let handle = StatsTestHandle::open_with_options(
            worker.clone(),
            vec!["daily".into()],
            StatsSection::Overview,
            now_secs,
            Some(glib::TimeZone::utc()),
            |_| {},
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_loading() && c.current_report().is_some())
        });

        let ctrl = handle.controller().unwrap();
        // Module 1: Overview (Symmetric dual Donuts + Outcome SegmentedBar)
        assert_eq!(ctrl.chart_count(), 3);
        assert_eq!(ctrl.donut_count(), 2);
        assert_eq!(ctrl.legend_dot_count(), 13); // 4 token + 4 role + 5 outcome
        let mut labels = Vec::new();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
        let texts: Vec<String> = labels.iter().map(|l| l.text().to_string()).collect();
        assert!(texts.iter().any(|t| t == text(Key::StatsCacheShortLabel)));
        assert!(texts.iter().any(|t| t == text(Key::StatsOutputShortLabel)));
        assert!(
            texts
                .iter()
                .any(|t| t == text(Key::StatsTokenCompositionTitle))
        );
        assert!(texts.iter().any(|t| t == text(Key::StatsRoleShareTitle)));
        assert!(texts.iter().any(|t| t == text(Key::StatsRoleL1)));
        assert!(texts.iter().any(|t| t == text(Key::StatsRoleL2)));
        assert!(texts.iter().any(|t| t == text(Key::StatsRoleL3)));
        assert!(texts.iter().any(|t| t == text(Key::StatsRoleVerify)));

        // Module 2: Usage (3 charts: Trend VerticalBar + Token Share Donut + Run Share Donut)
        ctrl.select_section(StatsSection::Usage);
        pump_gtk_for(std::time::Duration::from_millis(20));
        assert_eq!(ctrl.chart_count(), 3);
        assert_eq!(ctrl.donut_count(), 2);
        ctrl.set_trend_metric(StatsTrendMetric::Cost);
        pump_gtk_for(std::time::Duration::from_millis(15));
        assert_eq!(ctrl.chart_count(), 3);
        assert_eq!(ctrl.donut_count(), 2);
        for tab in BreakdownTab::ALL {
            ctrl.set_breakdown_tab(tab);
            pump_gtk_for(std::time::Duration::from_millis(10));
        }

        // Module 3: Quality (2 charts: StackedHorizontalBar + QuadrantScatter)
        ctrl.select_section(StatsSection::Quality);
        pump_gtk_for(std::time::Duration::from_millis(20));
        assert_eq!(ctrl.chart_count(), 2);
        assert!(ctrl.legend_dot_count() >= 4);
        labels.clear();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
        let q_texts: Vec<String> = labels.iter().map(|l| l.text().to_string()).collect();
        assert!(
            q_texts
                .iter()
                .any(|t| t == text(Key::StatsKpiBriefFirstStart))
        );
        assert!(
            q_texts
                .iter()
                .any(|t| t == text(Key::StatsKpiVerifyIntercept))
        );
        assert!(
            q_texts
                .iter()
                .any(|t| t == text(Key::StatsEfficiencyMatrixTitle))
        );

        // Module 4: Rhythm (2 charts: Hourly + Weekday; plus period & host tables)
        ctrl.select_section(StatsSection::Rhythm);
        pump_gtk_for(std::time::Duration::from_millis(20));
        assert_eq!(ctrl.chart_count(), 2);
        labels.clear();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
        let r_texts: Vec<String> = labels.iter().map(|l| l.text().to_string()).collect();
        assert!(
            r_texts
                .iter()
                .any(|t| t == text(Key::StatsHourlyActivityTitle))
        );
        assert!(
            r_texts
                .iter()
                .any(|t| t == text(Key::StatsWeekdayActivityTitle))
        );
        assert!(r_texts.iter().any(|t| t == "workstation-a"));
        assert!(r_texts.iter().any(|t| t == "laptop-b"));

        // Module 5: Runs (all 34 runs present -> no 30-row cap; status filter + search + row expand)
        ctrl.select_section(StatsSection::Runs);
        pump_gtk_for(std::time::Duration::from_millis(20));
        labels.clear();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
        assert!(
            labels.iter().any(|l| l.text().contains("34")),
            "expected 34 runs badge (no 30-row cap)"
        );

        ctrl.set_runs_status_filter(StatsRunStatusFilter::Rework);
        pump_gtk_for(std::time::Duration::from_millis(15));
        labels.clear();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
        assert!(labels.iter().any(|l| l.text().contains('5')));

        ctrl.set_runs_status_filter(StatsRunStatusFilter::All);
        ctrl.set_runs_search_text("ANL-00");
        pump_gtk_for(std::time::Duration::from_millis(15));
        ctrl.toggle_run_expanded("ev-l3-0");
        pump_gtk_for(std::time::Duration::from_millis(15));
        assert!(ctrl.expanded_run_ids().contains("ev-l3-0"));
        labels.clear();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
        let run_texts: Vec<String> = labels.iter().map(|l| l.text().to_string()).collect();
        assert!(
            run_texts.iter().any(|t| t.contains("Delivered task 0")),
            "expanded summary missing: {run_texts:?}"
        );
        assert!(
            !run_texts.iter().any(|t| t.contains(secret)),
            "secret leaked in expanded run summary!"
        );

        drop(ctrl);
        if let Some(w) = handle.window() {
            w.close();
        }
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle.controller().is_none()
        });
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
    });
}

#[test]
fn anl_lnx_11_xvfb_stats_interactive_rows_and_narrow_window() {
    use anulus_core::ledger::Timestamp;
    use gtk4::prelude::*;
    use stats::{StatsSection, StatsTestHandle};
    use stats_analytics::StatsRunStatusFilter;
    use std::{cell::Cell, fs};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        fs::create_dir_all(home.join("root/runs")).unwrap();

        let l1_task = "sess-l1-一二三四五六七八";
        let l2_task = "sess-l2-aabbccddeeff";
        let events = [
            serde_json::json!({
                "ts": "2026-12-20T09:00:00Z",
                "event_id": "ev-del-1",
                "host": "workstation-a",
                "task_id": "NORMAL-1",
                "job_id": "job-norm-1",
                "brief_version": "v1",
                "event": "delivered",
                "role": "L3",
                "engine": "eng-a",
                "model": "model-a",
                "model_family": "alpha",
                "profile": "code",
                "duration_sec": 30,
                "usage": {"input_tokens": 5000, "cache_read_tokens": 1000, "output_tokens": 1000, "reasoning_tokens": 200},
                "summary": "Normal delivery summary"
            }),
            serde_json::json!({
                "ts": "2026-12-20T09:30:00Z",
                "event_id": "ev-vf-1",
                "host": "workstation-a",
                "task_id": "NORMAL-1",
                "job_id": "job-vf-1",
                "parent_job_id": "job-norm-1",
                "brief_version": "v1",
                "event": "verify_passed",
                "role": "VERIFY",
                "reason_code": "ok",
                "engine": "eng-a",
                "model": "model-b",
                "model_family": "beta",
                "profile": "verify_cross",
                "duration_sec": 10,
                "usage": {"input_tokens": 1000, "output_tokens": 200}
            }),
            serde_json::json!({
                "ts": "2026-12-20T10:00:00Z",
                "event_id": "ev-int-l1",
                "host": "workstation-a",
                "task_id": l1_task,
                "event": "interactive_turn",
                "role": "L1",
                "engine": "eng-a",
                "model": "model-a",
                "model_family": "alpha",
                "profile": "general",
                "duration_sec": 12,
                "usage": {"input_tokens": 1200, "cache_read_tokens": 400, "output_tokens": 300},
                "summary": "Must never expand"
            }),
            serde_json::json!({
                "ts": "2026-12-20T11:00:00Z",
                "event_id": "ev-int-l2",
                "host": "laptop-b",
                "task_id": l2_task,
                "event": "interactive_turn",
                "role": "L2_INTERACTIVE",
                "engine": "eng-a",
                "model": "model-b",
                "model_family": "beta",
                "profile": "general",
                "duration_sec": 15,
                "usage": {"input_tokens": 800, "output_tokens": 200},
                "summary": "Must never expand either"
            }),
        ];
        fs::write(
            home.join("root/runs/all.jsonl"),
            events.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "home/root"

[engines.eng-a]
program = "/bin/sh"
protocol = "acp"

[profiles]
general = [{ engine = "eng-a" }]
"#,
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(std::cell::Cell::new(false));
        let cfg_clone = config_path.clone();
        let home_clone = home.clone();
        worker.call::<worker::Outcome<worker::Choices>>(
            move |state| state.start(cfg_clone, &home_clone),
            {
                let started = started.clone();
                move |res| {
                    res.expect("start host");
                    started.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            started.get()
        });

        let now_secs = Timestamp::parse_from_rfc3339("2026-12-21T00:00:00Z")
            .unwrap()
            .timestamp();
        let handle = StatsTestHandle::open_with_options(
            worker.clone(),
            vec!["daily".into()],
            StatsSection::Overview,
            now_secs,
            Some(glib::TimeZone::utc()),
            |_| {},
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_loading() && c.current_report().is_some())
        });

        let ctrl = handle.controller().unwrap();
        let win = handle.window().unwrap();

        // Overview: symmetric dual donuts (2 Donut charts + 1 Outcome SegmentedBar).
        assert_eq!(ctrl.chart_count(), 3);
        assert_eq!(ctrl.donut_count(), 2);
        assert_eq!(ctrl.legend_dot_count(), 13);

        // Runs module: 6 status buttons and interactive rows are non-expandable with teal dot & role prefix.
        ctrl.select_section(StatsSection::Runs);
        pump_gtk_for(std::time::Duration::from_millis(20));
        let seg_buttons = {
            let mut btns = Vec::new();
            collect_buttons_in_widget(ctrl.page_widget().upcast_ref(), &mut btns);
            btns.into_iter()
                .filter(|b| b.has_css_class("stats-seg-btn"))
                .count()
        };
        assert_eq!(seg_buttons, 6);

        // Filter to Interactive only.
        ctrl.set_runs_status_filter(StatsRunStatusFilter::Interactive);
        pump_gtk_for(std::time::Duration::from_millis(20));

        let mut buttons = Vec::new();
        collect_buttons_in_widget(ctrl.page_widget().upcast_ref(), &mut buttons);
        assert!(
            buttons
                .iter()
                .all(|b| !b.has_css_class("stats-run-row-btn")),
            "interactive rows must not be wrapped in expandable buttons"
        );

        let mut labels = Vec::new();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
        let expected_l1_prefix = format!(
            "{} {}",
            text(Key::StatsRoleL1),
            l1_task.chars().take(11).collect::<String>()
        );
        let expected_l2_prefix = format!(
            "{} {}",
            text(Key::StatsRoleL2),
            l2_task.chars().take(11).collect::<String>()
        );
        let l1_lbl = labels
            .iter()
            .find(|l| l.text() == expected_l1_prefix)
            .expect("missing L1 interactive prefix label");
        assert_eq!(l1_lbl.tooltip_text().as_deref(), Some(l1_task));
        let l2_lbl = labels
            .iter()
            .find(|l| l.text() == expected_l2_prefix)
            .expect("missing L2 interactive prefix label");
        assert_eq!(l2_lbl.tooltip_text().as_deref(), Some(l2_task));
        assert!(
            labels
                .iter()
                .any(|l| l.text() == text(Key::StatsEventInteractiveTurn))
        );

        // Count teal event dots (expect 2).
        fn count_class(w: &gtk4::Widget, class: &str) -> usize {
            let mut n = usize::from(w.has_css_class(class));
            let mut child = w.first_child();
            while let Some(c) = child {
                n += count_class(&c, class);
                child = c.next_sibling();
            }
            n
        }
        assert_eq!(
            count_class(ctrl.page_widget().upcast_ref(), "teal"),
            2,
            "expected 2 teal dots for interactive rows"
        );

        // Attempting to expand an interactive row programmatically is ignored.
        ctrl.toggle_run_expanded("ev-int-l1");
        assert!(!ctrl.expanded_run_ids().contains("ev-int-l1"));

        // Verify 840x560 narrow window sizing holds cleanly without panic/rebound.
        win.set_default_size(840, 560);
        pump_gtk_for(std::time::Duration::from_millis(40));
        ctrl.set_runs_status_filter(StatsRunStatusFilter::All);
        pump_gtk_for(std::time::Duration::from_millis(30));

        // Normal row still expands cleanly.
        ctrl.toggle_run_expanded("ev-del-1");
        pump_gtk_for(std::time::Duration::from_millis(20));
        assert!(ctrl.expanded_run_ids().contains("ev-del-1"));
        labels.clear();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
        assert!(labels.iter().any(|l| l.text() == "Normal delivery summary"));

        drop(ctrl);
        win.close();
        drop(win);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle.controller().is_none()
        });
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
    });
}

#[test]
fn anl_lnx_04_xvfb_runs_search_escape_closes_window_and_respects_popover() {
    use anulus_core::ledger::Timestamp;
    use gtk4::prelude::*;
    use stats::{StatsSection, StatsTestHandle};
    use std::{cell::Cell, fs};

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        fs::create_dir_all(home.join("root/runs")).unwrap();
        fs::write(
            home.join("root/runs/all.jsonl"),
            serde_json::json!({
                "ts": "2026-12-20T10:15:00Z",
                "event_id": "ev-audit-1",
                "host": "laptop-b",
                "task_id": "AUDIT",
                "job_id": "job-audit-1",
                "brief_version": "v1",
                "event": "delivered",
                "role": "L3",
                "engine": "eng-a",
                "model": "sample-v2",
                "model_family": "sample",
                "profile": "code",
                "duration_sec": 28,
                "usage": {"input_tokens": 12000, "output_tokens": 3000, "cost_usd": 0.05},
                "summary": "Audit run summary"
            })
            .to_string()
                + "\n",
        )
        .unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "home/root"

[engines.eng-a]
program = "/bin/sh"
protocol = "acp"

[profiles]
code = [{ engine = "eng-a" }]
"#,
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(std::cell::Cell::new(false));
        let cfg_clone = config_path.clone();
        let home_clone = home.clone();
        worker.call::<worker::Outcome<worker::Choices>>(
            move |state| state.start(cfg_clone, &home_clone),
            {
                let started = started.clone();
                move |res| {
                    res.expect("start host");
                    started.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            started.get()
        });

        let now_secs = Timestamp::parse_from_rfc3339("2026-12-21T00:00:00Z")
            .unwrap()
            .timestamp();

        // Case 1: Popover visible -> Escape / stop-search must NOT close window; after popdown,
        // Escape with non-empty text in focused SearchEntry closes stats window immediately.
        let handle = StatsTestHandle::open_with_options(
            worker.clone(),
            vec!["daily".into()],
            StatsSection::Runs,
            now_secs,
            Some(glib::TimeZone::utc()),
            |_| {},
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_loading() && c.current_report().is_some())
        });

        let ctrl = handle.controller().unwrap();
        let search = ctrl.runs_search_entry().clone();
        let pop = ctrl.export_popover().clone();
        search.grab_focus();
        search.set_text("AUDIT");
        pump_gtk_for(std::time::Duration::from_millis(25));

        pop.popup();
        pump_gtk_for(std::time::Duration::from_millis(25));
        assert!(pop.is_visible(), "export popover should be visible");
        search.emit_by_name::<()>("stop-search", &[]);
        pump_gtk_for(std::time::Duration::from_millis(25));
        assert!(
            handle.window().is_some() && handle.controller().is_some(),
            "stats window must remain open while export popover is visible"
        );

        pop.popdown();
        pump_gtk_for(std::time::Duration::from_millis(25));
        assert!(!pop.is_visible(), "export popover should close on popdown");

        search.grab_focus();
        pump_gtk_for(std::time::Duration::from_millis(20));
        drop(pop);
        drop(ctrl);
        search.emit_by_name::<()>("stop-search", &[]);
        drop(search);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle.controller().is_none() && handle.window().is_none()
        });

        // Case 2: Empty SearchEntry focused -> Escape / stop-search also closes stats window.
        let handle2 = StatsTestHandle::open_with_options(
            worker.clone(),
            vec!["daily".into()],
            StatsSection::Runs,
            now_secs,
            Some(glib::TimeZone::utc()),
            |_| {},
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle2
                .controller()
                .is_some_and(|c| !c.is_loading() && c.current_report().is_some())
        });
        let ctrl2 = handle2.controller().unwrap();
        let search2 = ctrl2.runs_search_entry().clone();
        search2.grab_focus();
        assert_eq!(search2.text(), "");
        pump_gtk_for(std::time::Duration::from_millis(20));
        drop(ctrl2);
        search2.emit_by_name::<()>("stop-search", &[]);
        drop(search2);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle2.controller().is_none() && handle2.window().is_none()
        });

        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
    });
}

#[test]
fn anl_lnx_04_xvfb_english_five_modules_min_width_within_840x560() {
    use anulus_core::ledger::Timestamp;
    use gtk4::prelude::*;
    use stats::{BreakdownTab, StatsSection, StatsTestHandle};
    use std::{cell::Cell, fs};

    run_on_test_gtk(|| {
        install_test_css_once();
        let _en = i18n::LocaleGuard::enter(Locale::En);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        fs::create_dir_all(home.join("root/runs")).unwrap();

        let events = [
            serde_json::json!({
                "ts": "2026-12-18T09:10:00Z",
                "event_id": "ev-1",
                "host": "workstation-primary-linux",
                "task_id": "ANL-LNX-04",
                "job_id": "job-1",
                "brief_version": "v1",
                "event": "delivered",
                "role": "L3",
                "engine": "acp-mock",
                "model": "sample-v2",
                "model_family": "sample",
                "profile": "code",
                "duration_sec": 34,
                "usage": {
                    "input_tokens": 52000,
                    "cache_read_tokens": 38000,
                    "cache_write_tokens": 6000,
                    "output_tokens": 14000,
                    "reasoning_tokens": 3600,
                    "cost_usd": 0.14
                },
                "summary": "Delivered actual-cost run"
            }),
            serde_json::json!({
                "ts": "2026-12-19T14:20:00Z",
                "event_id": "ev-2",
                "host": "laptop-secondary",
                "task_id": "ANL-LNX-04",
                "job_id": "job-2",
                "brief_version": "v1",
                "event": "delivered",
                "role": "L3",
                "engine": "acp-mock",
                "model": "sample-v1",
                "model_family": "sample",
                "profile": "code",
                "duration_sec": 62,
                "usage": {
                    "input_tokens": 64000,
                    "cache_read_tokens": 28000,
                    "output_tokens": 19000,
                    "cost_usd": 0.18,
                    "cost_estimated": true
                },
                "summary": "Delivered estimated-cost run"
            }),
            serde_json::json!({
                "ts": "2026-12-19T14:40:00Z",
                "event_id": "ev-3",
                "host": "laptop-secondary",
                "task_id": "ANL-LNX-04",
                "job_id": "job-3",
                "parent_job_id": "job-2",
                "brief_version": "v1",
                "event": "verify_passed",
                "role": "VERIFY",
                "reason_code": "ok",
                "engine": "codex-mock",
                "model": "review-v1",
                "model_family": "review",
                "profile": "verify_cross",
                "duration_sec": 19,
                "usage": {"input_tokens": 11000, "output_tokens": 1900, "cost_usd": 0.025}
            }),
            serde_json::json!({
                "ts": "2026-12-20T22:15:00Z",
                "event_id": "ev-4",
                "host": "workstation-primary-linux",
                "task_id": "ANL-LNX-04",
                "job_id": "job-4",
                "brief_version": "v2",
                "event": "needs_human",
                "role": "VERIFY",
                "reason_code": "human_gate",
                "engine": "codex-mock",
                "model": "fast-v1",
                "model_family": "fast",
                "profile": "fast",
                "duration_sec": 12,
                "usage": {"input_tokens": 8000, "output_tokens": 1200, "cost_usd": 0.01, "cost_estimated": true}
            }),
        ];
        fs::write(
            home.join("root/runs/all.jsonl"),
            events.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            r#"
[level1]
id = "very-long-workspace-identifier-for-narrow-check"
path = "home/root"

[engines.acp-mock]
program = "/bin/sh"
protocol = "acp"

[engines.codex-mock]
program = "/bin/sh"
protocol = "acp"

[profiles]
code = [{ engine = "acp-mock" }]
"#,
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(std::cell::Cell::new(false));
        let cfg_clone = config_path.clone();
        let home_clone = home.clone();
        worker.call::<worker::Outcome<worker::Choices>>(
            move |state| state.start(cfg_clone, &home_clone),
            {
                let started = started.clone();
                move |res| {
                    res.expect("start host");
                    started.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            started.get()
        });

        let now_secs = Timestamp::parse_from_rfc3339("2026-12-21T00:00:00Z")
            .unwrap()
            .timestamp();
        let handle = StatsTestHandle::open_with_options(
            worker.clone(),
            vec!["very-long-workspace-identifier-for-narrow-check".into()],
            StatsSection::Overview,
            now_secs,
            Some(glib::TimeZone::utc()),
            |_| {},
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_loading() && c.current_report().is_some())
        });

        let win = handle.window().unwrap();
        let ctrl = handle.controller().unwrap();

        // Check default 1040x720 has zero unneeded horizontal scrollbar on Usage breakdown table.
        ctrl.select_section(StatsSection::Usage);
        pump_gtk_for(std::time::Duration::from_millis(30));
        let mut table_scrollers = Vec::new();
        fn collect_table_scrollers(w: &gtk4::Widget, out: &mut Vec<gtk4::ScrolledWindow>) {
            if let Some(sw) = w.downcast_ref::<gtk4::ScrolledWindow>()
                && sw.has_css_class("stats-table-scroller")
            {
                out.push(sw.clone());
            }
            let mut child = w.first_child();
            while let Some(c) = child {
                collect_table_scrollers(&c, out);
                child = c.next_sibling();
            }
        }
        collect_table_scrollers(ctrl.page_widget().upcast_ref(), &mut table_scrollers);
        assert!(
            !table_scrollers.is_empty(),
            "Usage table should be wrapped in horizontal ScrolledWindow"
        );
        for sw in &table_scrollers {
            let hadj = sw.hadjustment();
            assert!(
                hadj.upper() <= hadj.page_size() + 1.0,
                "Usage table should not overflow horizontally at default 1040x720: upper={} page_size={}",
                hadj.upper(),
                hadj.page_size()
            );
        }

        // Now measure minimum width across all 5 English modules (and all Usage breakdown tabs)
        // and verify 840x560 allocation has zero horizontal overflow.
        win.set_default_size(840, 560);
        pump_gtk_for(std::time::Duration::from_millis(30));
        for section in StatsSection::ALL {
            ctrl.select_section(section);
            pump_gtk_for(std::time::Duration::from_millis(30));
            let (min_w, _, _, _) = win.measure(gtk4::Orientation::Horizontal, -1);
            let (min_h, _, _, _) = win.measure(gtk4::Orientation::Vertical, 840);
            assert!(
                min_w <= 840,
                "English {section:?} minimum width {min_w}px exceeds 840px"
            );
            assert!(
                min_h <= 560,
                "English {section:?} minimum height {min_h}px exceeds 560px"
            );
            if section == StatsSection::Usage {
                for tab in BreakdownTab::ALL {
                    ctrl.set_breakdown_tab(tab);
                    pump_gtk_for(std::time::Duration::from_millis(25));
                    let (tab_min_w, _, _, _) = win.measure(gtk4::Orientation::Horizontal, -1);
                    assert!(
                        tab_min_w <= 840,
                        "English Usage/{tab:?} minimum width {tab_min_w}px exceeds 840px"
                    );
                }
                ctrl.set_breakdown_tab(BreakdownTab::ModelFamily);
            }
        }

        drop(ctrl);
        win.close();
        drop(win);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle.controller().is_none()
        });
        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
    });
}

#[test]
fn anl_lnx_08_xvfb_sidebar_aligns_workspace_rows_across_sections() {
    use anulus_core::{
        AccessMode, HostOverview, ProtocolKind, ProtocolSessionOverview, Role, SessionOverview,
        WorkspaceOverview,
        agent::{PermissionMode, SessionState},
    };
    use std::time::Duration;

    run_on_test_gtk(|| {
        install_test_css_once();
        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestSidebar08")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let root = tempfile::tempdir().unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: root.path().join("config.toml"),
                home: root.path().to_owned(),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();

        // Simulate a theme giving icon buttons a wider minimum than a spacer.
        let theme = gtk4::CssProvider::new();
        theme.load_from_string(
            "button { min-width: 36px; padding: 6px 12px; } button.flat { background-color: transparent; background-image: none; }",
        );
        gtk4::style_context_add_provider_for_display(
            &gtk4::prelude::WidgetExt::display(&window.widget),
            &theme,
            gtk4::STYLE_PROVIDER_PRIORITY_USER,
        );
        let workspace = |id: &str, role| WorkspaceOverview {
            id: id.into(),
            path: root.path().to_owned(),
            role,
            parent: None,
        };
        let session = SessionOverview {
            session_id: "dev-session".into(),
            label: None,
            title: None,
            brief_version: None,
            role: Role::L2Interactive,
            workspace: "dev".into(),
            cwd: root.path().to_owned(),
            engine: "mock".into(),
            model: None,
            requested_model: None,
            job_id: None,
            task_id: None,
            governance_workspace: None,
            parent_session_id: None,
            parent_job_id: None,
            handoff_origin: None,
            batch_id: None,
            waiting_reply: false,
            protocol: ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state: SessionState::Ready,
                pending_approvals: Vec::new(),
                pending_inbox_count: 0,
                queued_user_turns: Vec::new(),
                permission_mode: PermissionMode::Interactive,
                access_mode: AccessMode::Write,
                permission_locked: false,
                can_switch_permission_live: true,
                controls: Default::default(),
                active_turn: None,
                capabilities: None,
                engine_session_id: None,
                exit: None,
            },
        };
        let mut overview = HostOverview {
            workspaces: vec![
                workspace("daily", Role::L1),
                workspace("dev", Role::L2Interactive),
            ],
            tasks: Vec::new(),
            sessions: Vec::new(),
            pending_dispatches: Vec::new(),
            batches: Vec::new(),
            locks: Vec::new(),
            undelivered_receipts: Vec::new(),
            diagnostics: Default::default(),
        };
        sidebar::render(&window, &overview);
        pump_gtk_for(Duration::from_millis(40));
        let tree = &window.tree;
        let empty_disclosures = find_widgets_with_class(tree.upcast_ref(), "workspace-disclosure");
        assert!(empty_disclosures.iter().all(|widget| widget.width() <= 18));
        for empty in &empty_disclosures {
            assert!(!empty.is_focusable());
            assert!(!empty.has_css_class("workspace-disclosure-interactive"));
            assert_ne!(empty.accessible_role(), gtk4::AccessibleRole::Button);
            assert!(empty.tooltip_text().is_none());
            assert!(empty.cursor().is_none());
            let controllers = empty.observe_controllers();
            for idx in 0..controllers.n_items() {
                let ctrl = controllers.item(idx).unwrap();
                assert!(!ctrl.is::<gtk4::GestureClick>());
                assert!(!ctrl.is::<gtk4::EventControllerKey>());
            }
        }
        assert!(window.collapsed_workspaces.borrow().is_empty());
        let empty_coords = empty_disclosures
            .iter()
            .map(|disclosure| {
                let row = disclosure.parent().unwrap();
                [
                    find_widget_with_class(&row, "tree-icon-folder").unwrap(),
                    find_widget_with_class(&row, "workspace-name").unwrap(),
                ]
                .map(|widget| widget.compute_bounds(tree).unwrap().x())
            })
            .collect::<Vec<_>>();
        let mut session2 = session.clone();
        session2.session_id = "dev-session-2".into();
        session2.label = Some("child-two".into());
        session2.parent_session_id = Some("dev-session".into());
        overview.sessions.push(session);
        overview.sessions.push(session2);
        window.test_render_overview(overview.clone());
        pump_gtk_for(Duration::from_millis(40));
        let disclosures = find_widgets_with_class(tree.upcast_ref(), "workspace-disclosure");
        assert_eq!(disclosures.len(), 2);
        let collapse = disclosures
            .iter()
            .find(|widget| widget.first_child().is_some())
            .unwrap()
            .clone();
        let spacer = disclosures
            .iter()
            .find(|widget| widget.first_child().is_none())
            .unwrap()
            .clone();
        assert!(!spacer.is_focusable());
        assert!(!spacer.has_css_class("workspace-disclosure-interactive"));
        assert_ne!(spacer.accessible_role(), gtk4::AccessibleRole::Button);
        assert!(spacer.tooltip_text().is_none());
        assert!(spacer.cursor().is_none());
        assert!(collapse.is_focusable());
        assert!(collapse.has_css_class("workspace-disclosure-interactive"));
        assert_eq!(collapse.accessible_role(), gtk4::AccessibleRole::Button);
        assert!(collapse.tooltip_text().is_some());
        assert!(collapse.cursor().is_some());
        let coordinates = |first: &gtk4::Widget| {
            let row = first.parent().unwrap();
            let icon = find_widget_with_class(&row, "tree-icon-folder")
                .unwrap()
                .downcast::<gtk4::Image>()
                .unwrap();
            assert_eq!(icon.pixel_size(), 14);
            let name = find_widget_with_class(&row, "workspace-name").unwrap();
            [icon.upcast::<gtk4::Widget>(), name].map(|item| {
                let bounds = item.compute_bounds(tree).unwrap();
                assert!(bounds.width() > 0.0 && bounds.height() > 0.0);
                bounds.x()
            })
        };
        assert_eq!(collapse.width(), spacer.width());
        assert!(collapse.width() <= 18);
        let with_session = [coordinates(&collapse), coordinates(&spacer)];
        for (current, empty) in with_session.iter().zip(empty_coords) {
            assert!((current[0] - empty[0]).abs() <= 0.5);
            assert!((current[1] - empty[1]).abs() <= 0.5);
        }
        let arrow = collapse
            .first_child()
            .unwrap()
            .downcast::<gtk4::Image>()
            .unwrap();
        assert_eq!(arrow.pixel_size(), 12);
        assert!(arrow.hexpands());
        assert_eq!(arrow.halign(), gtk4::Align::Center);
        assert_eq!(arrow.valign(), gtk4::Align::Center);
        let collapse_bounds = collapse.compute_bounds(tree).unwrap();
        let arrow_bounds = arrow.compute_bounds(tree).unwrap();
        let arrow_cx = arrow_bounds.x() + arrow_bounds.width() * 0.5;
        let collapse_cx = collapse_bounds.x() + collapse_bounds.width() * 0.5;
        assert!(
            (arrow_cx - collapse_cx).abs() <= 0.5,
            "arrow center {arrow_cx} must center inside disclosure {collapse_cx}"
        );
        let arrow_cy = arrow_bounds.y() + arrow_bounds.height() * 0.5;
        let collapse_cy = collapse_bounds.y() + collapse_bounds.height() * 0.5;
        assert!(
            (arrow_cy - collapse_cy).abs() <= 0.5,
            "arrow vertical center {arrow_cy} must center inside disclosure {collapse_cy}"
        );

        let sessions_containers = find_widgets_with_class(tree.upcast_ref(), "workspace-sessions");
        assert_eq!(sessions_containers.len(), 1);
        let sessions_bounds = sessions_containers[0].compute_bounds(tree).unwrap();
        let guide_cx = sessions_bounds.x() + 0.5;
        assert!(
            (guide_cx - arrow_cx).abs() <= 1.5,
            "guide line center {guide_cx} must align with arrow center {arrow_cx}"
        );

        let lamp_slots = find_widgets_with_class(tree.upcast_ref(), "session-lamp-slot");
        assert_eq!(lamp_slots.len(), 2);
        let dev_folder = find_widget_with_class(&collapse.parent().unwrap(), "tree-icon-folder")
            .unwrap()
            .compute_bounds(tree)
            .unwrap();
        let dev_folder_cx = dev_folder.x() + dev_folder.width() * 0.5;
        for slot in &lamp_slots {
            assert!(!slot.hexpands(), "lamp slot must not expand across the row");
            let slot_bounds = slot.compute_bounds(tree).unwrap();
            assert!(
                slot_bounds.width() <= 16.0,
                "lamp slot must stay fixed at ~14px, got {slot_bounds:?}"
            );
            assert!(
                slot_bounds.x() > arrow_cx,
                "lamp slot {slot_bounds:?} must sit right of arrow center {arrow_cx}"
            );
            let slot_cx = slot_bounds.x() + slot_bounds.width() * 0.5;
            // Under the simulated user theme (`button { padding: 6px 12px }`),
            // `.workspace-root` shifts +4px relative to the default 8px padding.
            assert!(
                (slot_cx - dev_folder_cx).abs() <= 6.0,
                "lamp slot center {slot_cx} must align near parent folder center {dev_folder_cx}"
            );
            let lamp = slot.first_child().unwrap();
            assert!(lamp.has_css_class("lamp"));
            assert!(lamp.hexpands());
            assert_eq!(lamp.halign(), gtk4::Align::Center);
            assert_eq!(lamp.valign(), gtk4::Align::Center);
            let lamp_bounds = lamp.compute_bounds(tree).unwrap();
            let lamp_cx = lamp_bounds.x() + lamp_bounds.width() * 0.5;
            let slot_cy = slot_bounds.y() + slot_bounds.height() * 0.5;
            let lamp_cy = lamp_bounds.y() + lamp_bounds.height() * 0.5;
            assert!(
                (lamp_cx - slot_cx).abs() <= 0.5 && (lamp_cy - slot_cy).abs() <= 0.5,
                "lamp {lamp_bounds:?} must center inside slot {slot_bounds:?}"
            );
            let name_widget = slot.next_sibling().unwrap();
            assert!(name_widget.has_css_class("session-name"));
            let name_bounds = name_widget.compute_bounds(tree).unwrap();
            assert!(
                name_bounds.x() - (slot_bounds.x() + slot_bounds.width()) <= 8.0,
                "session name {name_bounds:?} must sit directly after lamp slot {slot_bounds:?}"
            );
        }

        // Click first session row to select it and verify opaque background despite user theme.
        let trigger_left_click = |widget: &gtk4::Widget| {
            let controllers = widget.observe_controllers();
            let mut fired = false;
            for idx in 0..controllers.n_items() {
                if let Ok(click) = controllers
                    .item(idx)
                    .unwrap()
                    .downcast::<gtk4::GestureClick>()
                    && click.button() != 3
                {
                    click.emit_by_name::<()>("released", &[&1i32, &8.0f64, &8.0f64]);
                    fired = true;
                    break;
                }
            }
            assert!(fired, "expected non-right GestureClick controller");
        };
        let has_right_click = |widget: &gtk4::Widget| {
            let controllers = widget.observe_controllers();
            (0..controllers.n_items()).any(|idx| {
                controllers
                    .item(idx)
                    .unwrap()
                    .downcast::<gtk4::GestureClick>()
                    .is_ok_and(|click| click.button() == 3)
            })
        };
        let rows = find_widgets_with_class(tree.upcast_ref(), "session-row");
        assert_eq!(rows.len(), 2);
        assert!(has_right_click(&rows[0]));
        trigger_left_click(&rows[0]);
        pump_gtk_for(Duration::from_millis(60));
        assert_eq!(window.active.borrow().as_deref(), Some("dev-session"));
        let selected_rows = find_widgets_with_class(tree.upcast_ref(), "selected-session");
        assert_eq!(selected_rows.len(), 1);
        {
            use gtk4::cairo::{Context, Format, ImageSurface};
            use gtk4::gdk::prelude::PaintableExt;
            let row = &selected_rows[0];
            let rw = row.width().max(1);
            let rh = row.height().max(1);
            let paintable = gtk4::WidgetPaintable::new(Some(row));
            let snapshot = gtk4::Snapshot::new();
            paintable.snapshot(&snapshot, rw as f64, rh as f64);
            let node = snapshot.to_node().unwrap();
            let mut pixels = ImageSurface::create(Format::ARgb32, rw, rh).unwrap();
            node.draw(&Context::new(&pixels).unwrap());
            let stride = pixels.stride() as usize;
            let data = pixels.data().unwrap();
            let sx = (rw - 8).max(0) as usize;
            let sy = (rh / 2) as usize;
            let offset = sy * stride + sx * 4;
            let px = u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap());
            let alpha = (px >> 24) & 0xff;
            assert!(
                alpha >= 10,
                "selected session row background must be non-transparent (got alpha={alpha})"
            );
        }

        // Click second row to switch selection.
        let rows = find_widgets_with_class(tree.upcast_ref(), "session-row");
        trigger_left_click(&rows[1]);
        pump_gtk_for(Duration::from_millis(60));
        assert_eq!(window.active.borrow().as_deref(), Some("dev-session-2"));

        // Right-click context menu opens and dismisses cleanly.
        let rows = find_widgets_with_class(tree.upcast_ref(), "session-row");
        assert!(has_right_click(&rows[1]));
        window.test_show_session_context_menu(&rows[1], "dev-session-2".into());
        assert!(window.test_has_session_context_popover());
        window.dismiss_session_context_popover();
        assert!(!window.test_has_session_context_popover());

        // Clicking disclosure collapses; pressing Return on disclosure expands.
        let collapse_now =
            find_widgets_with_class(tree.upcast_ref(), "workspace-disclosure-interactive")
                .into_iter()
                .next()
                .unwrap();
        trigger_left_click(&collapse_now);
        pump_gtk_for(Duration::from_millis(40));
        assert!(window.collapsed_workspaces.borrow().contains("dev"));
        assert!(find_widgets_with_class(tree.upcast_ref(), "workspace-sessions").is_empty());

        let collapse_after =
            find_widgets_with_class(tree.upcast_ref(), "workspace-disclosure-interactive")
                .into_iter()
                .next()
                .unwrap();
        let controllers = collapse_after.observe_controllers();
        let mut key_fired = false;
        for idx in 0..controllers.n_items() {
            if let Ok(key_ctrl) = controllers
                .item(idx)
                .unwrap()
                .downcast::<gtk4::EventControllerKey>()
            {
                use gtk4::glib::translate::IntoGlib;
                let handled: bool = key_ctrl.emit_by_name(
                    "key-pressed",
                    &[
                        &gtk4::gdk::Key::Return.into_glib(),
                        &0u32,
                        &gtk4::gdk::ModifierType::empty(),
                    ],
                );
                assert!(handled);
                key_fired = true;
                break;
            }
        }
        assert!(
            key_fired,
            "expected EventControllerKey on interactive disclosure"
        );
        pump_gtk_for(Duration::from_millis(40));
        assert!(!window.collapsed_workspaces.borrow().contains("dev"));
        assert_eq!(
            find_widgets_with_class(tree.upcast_ref(), "workspace-sessions").len(),
            1
        );

        gtk4::style_context_remove_provider_for_display(
            &gtk4::prelude::WidgetExt::display(&window.widget),
            &theme,
        );
        window.widget.close();
    });
}

#[test]
fn anl_lnx_08_xvfb_header_filters_kpis_and_role_share() {
    use anulus_core::ledger::Timestamp;
    use gtk4::{gdk, glib::translate::IntoGlib};
    use stats::{StatsSection, StatsTestHandle};
    use std::{fs, time::Duration};

    run_on_test_gtk(|| {
        let _locale = i18n::LocaleGuard::enter(i18n::Locale::En);
        install_test_css_once();
        let root = tempfile::tempdir().unwrap();
        let runs = root.path().join("ledger/runs");
        fs::create_dir_all(&runs).unwrap();
        let run = |id, host, usage: Value| {
            serde_json::json!({
                "ts": "2026-12-19T09:10:00Z",
                "event_id": id,
                "job_id": id,
                "task_id": id,
                "host": host,
                "event": "delivered",
                "role": "L3",
                "duration_sec": 42,
                "usage": usage,
            })
        };
        let empty = run(
            "uncosted",
            "local",
            serde_json::json!({
                "input_tokens": 500, "cache_read_tokens": 500, "output_tokens": 100, "reasoning_tokens": 25
            }),
        );
        let zero = run(
            "free",
            "remote",
            serde_json::json!({
                "input_tokens": 1_000_000, "cost_usd": 0.0
            }),
        );
        fs::write(runs.join("fixture.jsonl"), format!("{empty}\n{zero}\n")).unwrap();
        let config = root.path().join("config.toml");
        fs::write(
            &config,
            r#"
[level1]
id = "daily"
path = "ledger"

[engines.local]
program = "/bin/sh"
protocol = "acp"

[profiles]
general = [{ engine = "local" }]
"#,
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(std::cell::Cell::new(false));
        let home = root.path().to_owned();
        worker.call::<worker::Outcome<worker::Choices>>(move |state| state.start(config, &home), {
            let started = started.clone();
            move |result| {
                result.unwrap();
                started.set(true);
            }
        });
        wait_until(|| {
            pump_gtk_for(Duration::from_millis(16));
            started.get()
        });
        let handle = StatsTestHandle::open_with_clock(
            worker.clone(),
            vec!["daily".into()],
            Timestamp::parse_from_rfc3339("2026-12-21T00:00:00Z")
                .unwrap()
                .timestamp(),
            |_| {},
        );
        let win = handle.window().unwrap();
        let ctrl = handle.controller().unwrap();
        let wait_loaded = || {
            wait_until(|| {
                pump_gtk_for(Duration::from_millis(20));
                !ctrl.is_loading() && ctrl.current_report().is_some()
            })
        };
        wait_loaded();

        let filter = find_widget_with_class(win.upcast_ref(), "stats-filter-btn")
            .unwrap()
            .downcast::<gtk4::MenuButton>()
            .unwrap();
        let popover = filter.popover().unwrap();
        assert!(find_widget_with_class(win.upcast_ref(), "stats-filter-bar").is_none());
        let mut ancestor = filter.parent();
        let title = loop {
            let current = ancestor.unwrap();
            if let Some(header) = current.downcast_ref::<libadwaita::HeaderBar>() {
                break header
                    .title_widget()
                    .unwrap()
                    .downcast::<libadwaita::WindowTitle>()
                    .unwrap();
            }
            ancestor = current.parent();
        };
        assert_eq!(title.title(), "Overview");
        assert_eq!(title.subtitle(), "All Time");
        assert!(!filter.has_css_class("stats-filter-active"));
        let find_option = |label: &str| {
            let mut buttons = Vec::new();
            collect_buttons_in_widget(popover.upcast_ref(), &mut buttons);
            buttons.into_iter().find(|btn| {
                btn.has_css_class("stats-filter-item")
                    && btn.tooltip_text().as_deref() == Some(label)
            })
        };
        let choose = |label: &str| {
            filter.popup();
            pump_gtk_for(Duration::from_millis(20));
            assert!(popover.is_visible());
            find_option(label).unwrap().emit_clicked();
            assert!(!popover.is_visible());
        };
        let labels_in = |widget: &gtk4::Widget| {
            let mut labels = Vec::new();
            collect_labels_in_widget(widget, &mut labels);
            labels
                .into_iter()
                .map(|label| label.text().to_string())
                .collect::<Vec<_>>()
        };
        assert!(find_option("Reset Filters").is_none());
        for default in ["All Time", "All Workspaces", "All Hosts"] {
            assert!(
                find_widget_with_class(
                    find_option(default).unwrap().upcast_ref(),
                    "stats-filter-check"
                )
                .is_some()
            );
        }
        choose("7 Days");
        choose("daily");
        choose("local");
        assert_eq!(title.subtitle(), "7 Days · daily · local");
        assert!(filter.has_css_class("stats-filter-active"));
        for selected in ["7 Days", "daily", "local"] {
            assert!(
                find_widget_with_class(
                    find_option(selected).unwrap().upcast_ref(),
                    "stats-filter-check"
                )
                .is_some()
            );
        }
        wait_loaded();
        assert_eq!(ctrl.current_report().unwrap().overall.total_runs, 1);

        let kpis = find_widget_with_class(ctrl.page_widget().upcast_ref(), "stats-kpi-band")
            .unwrap()
            .downcast::<gtk4::Grid>()
            .unwrap();
        let text_in = |column| labels_in(&kpis.child_at(column, 0).unwrap());
        assert_eq!(text_in(3), ["Median Duration", "42s", "P90 42s"]);
        assert_eq!(text_in(2)[2], "Cache Hit 50.0%");
        assert!(
            find_widget_with_class(ctrl.page_widget().upcast_ref(), "stats-role-share").is_none(),
            "legacy stats-role-share grid must be removed"
        );
        assert!(
            find_widget_with_class(ctrl.page_widget().upcast_ref(), "stats-role-share-bar")
                .is_none(),
            "legacy stats-role-share-bar must be removed"
        );
        assert_eq!(ctrl.chart_count(), 2); // filtered run is Delivered only, so Outcome card is empty
        assert_eq!(ctrl.donut_count(), 2);
        let role_title = {
            let mut labels = Vec::new();
            collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
            labels
                .into_iter()
                .find(|l| l.text() == "Role Share")
                .unwrap()
        };
        let role_card = role_title.parent().unwrap().parent().unwrap();
        let role_texts = labels_in(&role_card);
        for (role, share) in [
            ("L1", "0.0%"),
            ("L2", "0.0%"),
            ("L3", "100.0%"),
            ("Verify", "0.0%"),
        ] {
            let pos = role_texts.iter().position(|t| t == role).unwrap();
            assert_eq!(role_texts[pos + 2], share, "role {role}: {role_texts:?}");
        }

        choose("remote");
        wait_loaded();
        let band =
            find_widget_with_class(ctrl.page_widget().upcast_ref(), "stats-kpi-band").unwrap();
        let band_labels = labels_in(&band);
        assert!(band_labels.iter().any(|label| label == "Avg $0.00/M"));
        assert!(!band_labels.iter().any(|label| label.contains("Median 42s")));
        choose("Reset Filters");
        assert_eq!(title.subtitle(), "All Time");
        assert!(!filter.has_css_class("stats-filter-active"));
        assert!(find_option("Reset Filters").is_none());
        wait_loaded();
        assert_eq!(ctrl.current_report().unwrap().overall.total_runs, 2);

        for (index, expected_title) in ["Overview", "Usage", "Quality", "Activity", "Runs"]
            .into_iter()
            .enumerate()
        {
            let nav = find_widget_with_class(win.upcast_ref(), "stats-nav-sidebar")
                .unwrap()
                .downcast::<gtk4::ListBox>()
                .unwrap();
            nav.select_row(nav.row_at_index(index as i32).as_ref());
            assert_eq!(title.title(), expected_title);
            assert_eq!(title.subtitle(), "All Time");
            let band = find_widget_with_class(ctrl.page_widget().upcast_ref(), "stats-kpi-band");
            let expected_band = matches!(
                StatsSection::ALL[index],
                StatsSection::Overview | StatsSection::Quality | StatsSection::Rhythm
            );
            assert_eq!(band.is_some(), expected_band);
            if let Some(band) = band {
                assert!(find_widget_with_class(&band, "kpi-badge").is_none());
                assert!(find_widget_with_class(&band, "summary-card").is_none());
            }
        }

        let controllers = win.observe_controllers();
        let shortcuts = (0..controllers.n_items())
            .filter_map(|index| {
                controllers
                    .item(index)?
                    .downcast::<gtk4::EventControllerKey>()
                    .ok()
            })
            .find(|controller| controller.propagation_phase() == gtk4::PropagationPhase::Capture)
            .unwrap();
        let search = ctrl.runs_search_entry();
        for popup in [popover, ctrl.export_popover().clone()] {
            popup.popup();
            pump_gtk_for(Duration::from_millis(20));
            assert!(popup.is_visible());
            search.emit_by_name::<()>("stop-search", &[]);
            assert!(win.is_visible());
            assert!(shortcuts.emit_by_name::<bool>(
                "key-pressed",
                &[
                    &gdk::Key::Escape.into_glib(),
                    &9u32,
                    &gdk::ModifierType::empty()
                ],
            ));
            pump_gtk_for(Duration::from_millis(20));
            assert!(!popup.is_visible() && win.is_visible());
        }
        win.close();
    });
}

#[test]
fn anl_lnx_08_quadrant_duration_axis_descends_toward_fast_quadrants() {
    use stats_charts::QuadrantScatterData;

    let _locale = i18n::LocaleGuard::enter(i18n::Locale::En);
    let data = QuadrantScatterData {
        points: Vec::new(),
        x_max: 120.0,
        y_max: 108.0,
        ref_x: Some(60.0),
        ref_y: Some(80.0),
        x_ticks: stats::quadrant_duration_ticks(120.0),
        y_ticks: Vec::new(),
        quadrant_labels: stats::quadrant_labels(),
    };
    let x = |seconds| data.x_position(seconds, 30.0, 180.0);
    assert_eq!(x(0.0), 210.0);
    assert_eq!(x(data.x_max), 30.0);
    assert_eq!(x(data.ref_x.unwrap()), 120.0);
    for ((value, _), expected) in data.x_ticks.iter().zip([30.0, 90.0, 150.0, 210.0]) {
        assert!((x(*value) - expected).abs() < 1e-9);
    }
    assert_eq!(
        data.x_ticks
            .iter()
            .map(|(_, label)| label.as_str())
            .collect::<Vec<_>>(),
        ["2m 0s", "1m 20s", "40s", "0s"],
    );
    assert!(x(90.0) < x(data.ref_x.unwrap()) && x(data.ref_x.unwrap()) < x(30.0));
    assert_eq!(
        data.quadrant_labels,
        [
            "Slow, Reliable",
            "Fast, Reliable",
            "Slow, High Rework",
            "Fast, High Rework"
        ]
    );

    let _locale = i18n::LocaleGuard::enter(i18n::Locale::ZhHans);
    assert_eq!(
        stats::quadrant_labels(),
        ["稳但偏慢", "稳且快", "偏慢易返工", "快但易返工"]
    );
}

#[test]
fn anl_lnx_04_xvfb_usage_table_mixed_estimated_columns_align_pixel_exact() {
    use anulus_core::ledger::Timestamp;
    use gtk4::prelude::*;
    use stats::{StatsSection, StatsTestHandle};
    use std::{cell::Cell, fs};

    fn collect_boxes_by_class(w: &gtk4::Widget, css: &str, out: &mut Vec<gtk4::Box>) {
        if let Some(bx) = w.downcast_ref::<gtk4::Box>()
            && bx.has_css_class(css)
        {
            out.push(bx.clone());
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            collect_boxes_by_class(&c, css, out);
            child = c.next_sibling();
        }
    }

    fn direct_children(bx: &gtk4::Box) -> Vec<gtk4::Widget> {
        let mut out = Vec::new();
        let mut child = bx.first_child();
        while let Some(c) = child {
            out.push(c.clone());
            child = c.next_sibling();
        }
        out
    }

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        fs::create_dir_all(home.join("root/runs")).unwrap();

        let events = [
            // Family "alpha": actual cost only (ordinary row, no badge)
            serde_json::json!({
                "ts": "2026-12-18T10:00:00Z",
                "event_id": "ev-alpha-1",
                "host": "h1",
                "task_id": "T1",
                "job_id": "j1",
                "event": "delivered",
                "role": "L3",
                "engine": "eng-a",
                "model": "alpha-v1",
                "model_family": "alpha",
                "profile": "code",
                "duration_sec": 20,
                "usage": {"input_tokens": 40000, "cache_read_tokens": 20000, "output_tokens": 8000, "cost_usd": 0.12}
            }),
            // Family "beta": estimated cost only ("Estimated" / "估算" badge)
            serde_json::json!({
                "ts": "2026-12-19T10:00:00Z",
                "event_id": "ev-beta-1",
                "host": "h1",
                "task_id": "T2",
                "job_id": "j2",
                "event": "delivered",
                "role": "L3",
                "engine": "eng-a",
                "model": "beta-v1",
                "model_family": "beta",
                "profile": "code",
                "duration_sec": 30,
                "usage": {"input_tokens": 30000, "cache_read_tokens": 10000, "output_tokens": 6000, "cost_usd": 0.09, "cost_estimated": true}
            }),
            // Family "sample": actual + estimated ("Mixed" / "混合" badge) + 2 child models
            serde_json::json!({
                "ts": "2026-12-20T10:00:00Z",
                "event_id": "ev-sample-1",
                "host": "h1",
                "task_id": "T3",
                "job_id": "j3",
                "event": "delivered",
                "role": "L3",
                "engine": "eng-a",
                "model": "sample-actual",
                "model_family": "sample",
                "profile": "code",
                "duration_sec": 25,
                "usage": {"input_tokens": 80000, "cache_read_tokens": 40000, "output_tokens": 16000, "cost_usd": 0.25}
            }),
            serde_json::json!({
                "ts": "2026-12-20T11:00:00Z",
                "event_id": "ev-sample-2",
                "host": "h1",
                "task_id": "T4",
                "job_id": "j4",
                "event": "delivered",
                "role": "L3",
                "engine": "eng-a",
                "model": "sample-est",
                "model_family": "sample",
                "profile": "code",
                "duration_sec": 45,
                "usage": {"input_tokens": 60000, "cache_read_tokens": 25000, "output_tokens": 14000, "cost_usd": 0.19, "cost_estimated": true}
            }),
        ];
        fs::write(
            home.join("root/runs/all.jsonl"),
            events.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "home/root"

[engines.eng-a]
program = "/bin/sh"
protocol = "acp"

[profiles]
code = [{ engine = "eng-a" }]
"#,
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(std::cell::Cell::new(false));
        let cfg_clone = config_path.clone();
        let home_clone = home.clone();
        worker.call::<worker::Outcome<worker::Choices>>(
            move |state| state.start(cfg_clone, &home_clone),
            {
                let started = started.clone();
                move |res| {
                    res.expect("start host");
                    started.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            started.get()
        });

        let now_secs = Timestamp::parse_from_rfc3339("2026-12-21T00:00:00Z")
            .unwrap()
            .timestamp();

        for locale in [Locale::ZhHans, Locale::En] {
            let _guard = i18n::LocaleGuard::enter(locale);
            let handle = StatsTestHandle::open_with_options(
                worker.clone(),
                vec!["daily".into()],
                StatsSection::Usage,
                now_secs,
                Some(glib::TimeZone::utc()),
                |_| {},
            );
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                handle
                    .controller()
                    .is_some_and(|c| !c.is_loading() && c.current_report().is_some())
            });

            let ctrl = handle.controller().unwrap();
            // Ensure the Mixed family ("sample") is expanded so parent + child rows are both measured.
            if !ctrl.expanded_families().contains("sample") {
                ctrl.toggle_family("sample");
            }
            pump_gtk_for(std::time::Duration::from_millis(40));

            let mut headers = Vec::new();
            let mut rows = Vec::new();
            collect_boxes_by_class(
                ctrl.page_widget().upcast_ref(),
                "stats-table-header",
                &mut headers,
            );
            collect_boxes_by_class(
                ctrl.page_widget().upcast_ref(),
                "stats-table-row",
                &mut rows,
            );
            assert_eq!(headers.len(), 1, "expected 1 Usage breakdown header");
            assert!(
                rows.len() >= 5,
                "expected >= 5 rows (3 families + >=2 expanded children), got {}",
                rows.len()
            );

            // Verify both Mixed and Estimated badges are actually present in the rendered table.
            let mut all_labels = Vec::new();
            collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut all_labels);
            let label_texts: Vec<String> = all_labels.iter().map(|l| l.text().into()).collect();
            assert!(
                label_texts
                    .iter()
                    .any(|t| t == text(Key::StatsCostMixedLabel)),
                "{locale:?}: expected Mixed badge in Usage table"
            );
            assert!(
                label_texts
                    .iter()
                    .any(|t| t == text(Key::StatsCostEstimatedLabel)),
                "{locale:?}: expected Estimated badge in Usage table"
            );

            let table_root = ctrl.page_widget();
            let hdr_cells = direct_children(&headers[0]);
            assert_eq!(hdr_cells.len(), 8);
            let hdr_bounds: Vec<_> = hdr_cells
                .iter()
                .map(|c| c.compute_bounds(table_root).expect("header cell bounds"))
                .collect();

            for (row_idx, row) in rows.iter().enumerate() {
                let row_cells = direct_children(row);
                assert_eq!(
                    row_cells.len(),
                    8,
                    "{locale:?}: row {row_idx} cell count mismatch"
                );
                for col in 1..8 {
                    let rb = row_cells[col]
                        .compute_bounds(table_root)
                        .expect("row cell bounds");
                    let hb = &hdr_bounds[col];
                    assert!(
                        (rb.x() - hb.x()).abs() <= 1.0,
                        "{locale:?}: row {row_idx} col {col} X misaligned: row_x={} vs hdr_x={} (row_w={}, hdr_w={})\n  hdr={hdr_bounds:?}\n  row={:?}",
                        rb.x(),
                        hb.x(),
                        rb.width(),
                        hb.width(),
                        row_cells
                            .iter()
                            .map(|c| c.compute_bounds(table_root))
                            .collect::<Vec<_>>()
                    );
                    assert!(
                        (rb.width() - hb.width()).abs() <= 1.0,
                        "{locale:?}: row {row_idx} col {col} width misaligned: row_w={} vs hdr_w={}",
                        rb.width(),
                        hb.width()
                    );
                }
            }

            drop(ctrl);
            if let Some(w) = handle.window() {
                w.close();
            }
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                handle.controller().is_none()
            });
        }

        let cleared = Rc::new(Cell::new(false));
        worker.call(|state| state.clear_host(), {
            let cleared = cleared.clone();
            move |()| cleared.set(true)
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            cleared.get()
        });
    });
}

#[test]
fn single_instance_and_hide_on_close_policy_rules() {
    assert!(should_use_single_instance(false, false));
    assert!(!should_use_single_instance(true, false));
    assert!(!should_use_single_instance(false, true));
    assert!(!should_use_single_instance(true, true));

    assert!(window::should_hide_on_close(false, true));
    assert!(!window::should_hide_on_close(false, false));
    assert!(!window::should_hide_on_close(true, true));
    assert!(!window::should_hide_on_close(true, false));
}

#[test]
fn active_running_session_count_matches_macos_semantics() {
    use anulus_core::{
        AccessMode, HostOverview, PendingDispatch, ProtocolSessionOverview, QueuedUserTurn, Role,
        SessionExit, SessionOverview,
        agent::{PermissionMode, SessionControls, SessionState},
        config::ProtocolKind,
        guardrails::WorkspaceLock,
    };
    use std::collections::BTreeMap;

    let make_session = |id: &str,
                        state: SessionState,
                        queued: usize,
                        inbox: usize,
                        exited: bool|
     -> SessionOverview {
        SessionOverview {
            session_id: id.to_owned(),
            role: Role::L2Interactive,
            workspace: "daily".to_owned(),
            cwd: PathBuf::from("/tmp/daily"),
            engine: "acp-mock".to_owned(),
            requested_model: None,
            model: None,
            label: None,
            title: None,
            job_id: None,
            task_id: None,
            brief_version: None,
            governance_workspace: None,
            batch_id: None,
            parent_session_id: None,
            parent_job_id: None,
            handoff_origin: None,
            waiting_reply: false,
            protocol: ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state,
                pending_approvals: Vec::new(),
                pending_inbox_count: inbox,
                queued_user_turns: (0..queued)
                    .map(|idx| QueuedUserTurn {
                        id: idx as u64 + 1,
                        text: format!("turn-{idx}"),
                    })
                    .collect(),
                permission_mode: PermissionMode::Interactive,
                access_mode: AccessMode::Write,
                permission_locked: false,
                can_switch_permission_live: true,
                controls: SessionControls::default(),
                active_turn: None,
                capabilities: None,
                engine_session_id: None,
                exit: exited.then_some(SessionExit {
                    exit_code: Some(0),
                    signal: None,
                }),
            },
        }
    };

    let empty = HostOverview {
        workspaces: Vec::new(),
        tasks: Vec::new(),
        sessions: Vec::new(),
        pending_dispatches: Vec::new(),
        batches: Vec::new(),
        locks: Vec::new(),
        undelivered_receipts: Vec::new(),
        diagnostics: BTreeMap::new(),
    };
    assert_eq!(window::active_running_session_count(&empty), 0);

    // Idle states without queued turns or inbox count as 0.
    let mut idle = empty.clone();
    idle.sessions
        .push(make_session("s1", SessionState::Ready, 0, 0, false));
    idle.sessions
        .push(make_session("s2", SessionState::Closing, 0, 0, false));
    idle.sessions
        .push(make_session("s3", SessionState::Exited, 2, 3, false));
    idle.sessions
        .push(make_session("s4", SessionState::Running, 1, 1, true));
    assert_eq!(window::active_running_session_count(&idle), 0);

    // Every active protocol state counts as 1.
    for state in [
        SessionState::Starting,
        SessionState::Handshaking,
        SessionState::Opening,
        SessionState::Running,
        SessionState::AwaitingApproval,
        SessionState::Cancelling,
    ] {
        let mut ov = empty.clone();
        ov.sessions.push(make_session("s", state, 0, 0, false));
        assert_eq!(window::active_running_session_count(&ov), 1, "{state:?}");
    }

    // Ready / Closing with queued user turns or pending inbox also count.
    let mut queued_ov = empty.clone();
    queued_ov
        .sessions
        .push(make_session("q1", SessionState::Ready, 1, 0, false));
    queued_ov
        .sessions
        .push(make_session("q2", SessionState::Ready, 0, 2, false));
    queued_ov
        .sessions
        .push(make_session("q3", SessionState::Closing, 1, 0, false));
    assert_eq!(window::active_running_session_count(&queued_ov), 3);

    // Pending dispatches or workspace locks count as 1 when no sessions are busy.
    let mut dispatch_ov = empty.clone();
    dispatch_ov.pending_dispatches.push(PendingDispatch {
        job_id: "job-1".to_owned(),
        task_id: "T1".to_owned(),
        target: "daily".to_owned(),
        role: Role::L3,
        parent_session_id: "s0".to_owned(),
    });
    assert_eq!(window::active_running_session_count(&dispatch_ov), 1);

    let mut lock_ov = empty.clone();
    lock_ov.locks.push(WorkspaceLock {
        path: PathBuf::from("/tmp/daily"),
        job_id: "job-1".to_owned(),
        role: Role::L3,
        access_mode: AccessMode::Write,
    });
    assert_eq!(window::active_running_session_count(&lock_ov), 1);

    // When active sessions > 0, pending dispatches/locks do not add extra counts.
    let mut combined = queued_ov.clone();
    combined.pending_dispatches = dispatch_ov.pending_dispatches.clone();
    combined.locks = lock_ov.locks.clone();
    assert_eq!(window::active_running_session_count(&combined), 3);
}

#[test]
fn tray_icon_pixmap_renders_valid_argb32_network_byte_order() {
    let (w, h, bytes) = tray::render_tray_icon_pixmap();
    assert_eq!((w, h), (24, 24));
    assert_eq!(bytes.len(), (w * h * 4) as usize);

    // Corner (0, 0) outside the rounded plate is transparent.
    assert_eq!(bytes[0], 0, "top-left corner alpha must be 0");

    // Center core dot (12, 12) is opaque bright cream in big-endian [A, R, G, B].
    let center = ((12 * 24 + 12) * 4) as usize;
    let [a, r, g, b] = [
        bytes[center],
        bytes[center + 1],
        bytes[center + 2],
        bytes[center + 3],
    ];
    assert_eq!(a, 255, "center core alpha should be opaque");
    assert!(
        r > 220 && g > 220 && b > 205,
        "unexpected center ARGB32 pixel: [{a}, {r}, {g}, {b}]"
    );
}

#[test]
fn tray_sni_dbusmenu_protocol_and_watcher_recovery_on_isolated_bus() {
    run_on_test_gtk(|| {
        use std::cell::{Cell, RefCell};
        use std::collections::BTreeMap;

        let bus_addr = std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .expect("DBUS_SESSION_BUS_ADDRESS required in isolated test");
        let open_conn = || {
            gio::DBusConnection::for_address_sync(
                &bus_addr,
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                    | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                None::<&gio::DBusAuthObserver>,
                gio::Cancellable::NONE,
            )
            .expect("open isolated session D-Bus connection")
        };

        const MOCK_WATCHER_XML: &str = r#"
<node>
  <interface name="org.kde.StatusNotifierWatcher">
    <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    <method name="RegisterStatusNotifierItem">
      <arg name="service" type="s" direction="in"/>
    </method>
    <signal name="StatusNotifierHostRegistered"/>
    <signal name="StatusNotifierHostUnregistered"/>
  </interface>
</node>
"#;

        struct MockWatcher {
            conn: gio::DBusConnection,
            reg_id: Option<gio::RegistrationId>,
            owner_id: Option<gio::OwnerId>,
            host_registered: Rc<Cell<bool>>,
            registered_items: Rc<RefCell<Vec<String>>>,
        }

        impl MockWatcher {
            fn start(conn: gio::DBusConnection, initial_host_registered: bool) -> Self {
                let host_registered = Rc::new(Cell::new(initial_host_registered));
                let registered_items = Rc::new(RefCell::new(Vec::new()));
                let node = gio::DBusNodeInfo::for_xml(MOCK_WATCHER_XML).unwrap();
                let iface = node.lookup_interface(tray::WATCHER_INTERFACE).unwrap();
                let items_ref = registered_items.clone();
                let host_ref = host_registered.clone();
                let reg_id = conn
                    .register_object(tray::WATCHER_OBJECT_PATH, &iface)
                    .method_call(move |_c, _s, _p, _i, method, params, invocation| {
                        if method == "RegisterStatusNotifierItem" {
                            if let Some((service,)) = params.get::<(String,)>() {
                                items_ref.borrow_mut().push(service);
                            }
                            invocation.return_value(None);
                        } else {
                            invocation.return_dbus_error(
                                "org.freedesktop.DBus.Error.UnknownMethod",
                                "unknown",
                            );
                        }
                    })
                    .property(move |_c, _s, _p, _i, prop| {
                        if prop == "IsStatusNotifierHostRegistered" {
                            host_ref.get().to_variant()
                        } else {
                            false.to_variant()
                        }
                    })
                    .build()
                    .expect("register mock StatusNotifierWatcher");
                let owner_acquired = Rc::new(Cell::new(false));
                let owner_flag = owner_acquired.clone();
                let owner_id = gio::bus_own_name_on_connection(
                    &conn,
                    tray::WATCHER_BUS_NAME,
                    gio::BusNameOwnerFlags::NONE,
                    move |_, _| owner_flag.set(true),
                    |_, _| {},
                );
                wait_until(|| {
                    pump_gtk_for(std::time::Duration::from_millis(10));
                    owner_acquired.get()
                });
                Self {
                    conn,
                    reg_id: Some(reg_id),
                    owner_id: Some(owner_id),
                    host_registered,
                    registered_items,
                }
            }

            fn emit_host_signal(&self, name: &str) {
                self.conn
                    .emit_signal(
                        None,
                        tray::WATCHER_OBJECT_PATH,
                        tray::WATCHER_INTERFACE,
                        name,
                        None,
                    )
                    .expect("emit watcher host signal");
            }

            fn stop(mut self) {
                if let Some(owner) = self.owner_id.take() {
                    gio::bus_unown_name(owner);
                }
                if let Some(reg) = self.reg_id.take() {
                    let _ = self.conn.unregister_object(reg);
                }
                let _ = self.conn.close_sync(gio::Cancellable::NONE);
            }
        }

        let call_async = |conn: &gio::DBusConnection,
                          dest: &str,
                          path: &str,
                          iface: &str,
                          method: &str,
                          params: Option<&glib::Variant>|
         -> Result<glib::Variant, glib::Error> {
            let result_slot: Rc<RefCell<Option<Result<glib::Variant, glib::Error>>>> =
                Rc::new(RefCell::new(None));
            let slot = result_slot.clone();
            conn.call(
                Some(dest),
                path,
                iface,
                method,
                params,
                None,
                gio::DBusCallFlags::NONE,
                5_000,
                gio::Cancellable::NONE,
                move |res| {
                    *slot.borrow_mut() = Some(res);
                },
            );
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(10));
                result_slot.borrow().is_some()
            });
            result_slot.borrow_mut().take().unwrap()
        };

        let _locale_guard = i18n::LocaleGuard::enter(Locale::ZhHans);
        let watcher1 = MockWatcher::start(open_conn(), true);
        let client_conn = open_conn();
        let tray_conn = open_conn();

        let show_clicks = Rc::new(Cell::new(0usize));
        let stats_clicks = Rc::new(Cell::new(0usize));
        let quit_clicks = Rc::new(Cell::new(0usize));
        let availability_log = Rc::new(RefCell::new(Vec::<bool>::new()));

        let tray = tray::TrayController::start_on_connection(
            tray_conn.clone(),
            tray::TrayCallbacks {
                on_show_window: {
                    let c = show_clicks.clone();
                    Rc::new(move || c.set(c.get() + 1))
                },
                on_open_stats: {
                    let c = stats_clicks.clone();
                    Rc::new(move || c.set(c.get() + 1))
                },
                on_request_quit: {
                    let c = quit_clicks.clone();
                    Rc::new(move || c.set(c.get() + 1))
                },
                on_host_availability_changed: {
                    let log = availability_log.clone();
                    Rc::new(move |avail| log.borrow_mut().push(avail))
                },
            },
        );
        let bus_name = tray.bus_name().to_owned();

        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(10));
            watcher1.registered_items.borrow().contains(&bus_name) && tray.host_available()
        });
        assert_eq!(*availability_log.borrow(), vec![true]);

        // 1. Inspect all org.kde.StatusNotifierItem properties.
        let sni_props_reply = call_async(
            &client_conn,
            &bus_name,
            tray::SNI_OBJECT_PATH,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&(tray::SNI_INTERFACE,).to_variant()),
        )
        .expect("GetAll StatusNotifierItem");
        let (sni_props,): (BTreeMap<String, glib::Variant>,) = sni_props_reply.get().unwrap();
        assert_eq!(
            sni_props["Category"].get::<String>().as_deref(),
            Some("ApplicationStatus")
        );
        assert_eq!(
            sni_props["Id"].get::<String>().as_deref(),
            Some(tray::APP_ID)
        );
        assert_eq!(
            sni_props["Title"].get::<String>().as_deref(),
            Some(text(Key::AppTitle))
        );
        assert_eq!(
            sni_props["Status"].get::<String>().as_deref(),
            Some("Active")
        );
        assert_eq!(
            sni_props["IconName"].get::<String>().as_deref(),
            Some(tray::APP_ID)
        );
        assert_eq!(
            sni_props["OverlayIconName"].get::<String>().as_deref(),
            Some("")
        );
        assert_eq!(
            sni_props["AttentionIconName"].get::<String>().as_deref(),
            Some("")
        );
        assert_eq!(sni_props["ItemIsMenu"].get::<bool>(), Some(false));
        assert_eq!(
            sni_props["Menu"]
                .get::<glib::variant::ObjectPath>()
                .as_deref(),
            Some(tray::MENU_OBJECT_PATH)
        );
        type SniPixmap = (i32, i32, Vec<u8>);
        type SniToolTip = (String, Vec<SniPixmap>, String, String);
        type MenuLayoutNode = (i32, BTreeMap<String, glib::Variant>, Vec<glib::Variant>);

        let pixmaps: Vec<SniPixmap> = sni_props["IconPixmap"].get().unwrap();
        assert_eq!(pixmaps.len(), 1);
        assert_eq!((pixmaps[0].0, pixmaps[0].1), (24, 24));
        assert_eq!(pixmaps[0].2.len(), 24 * 24 * 4);
        let (tt_icon, tt_pix, tt_title, tt_sub): SniToolTip = sni_props["ToolTip"].get().unwrap();
        assert_eq!(tt_icon, tray::APP_ID);
        assert_eq!(tt_pix.len(), 1);
        assert_eq!(tt_title, text(Key::AppTitle));
        assert_eq!(tt_sub, text(Key::TrayStatusIdle));

        // 2. SNI methods: Activate / SecondaryActivate / ContextMenu / Scroll.
        call_async(
            &client_conn,
            &bus_name,
            tray::SNI_OBJECT_PATH,
            tray::SNI_INTERFACE,
            "Activate",
            Some(&(10i32, 20i32).to_variant()),
        )
        .expect("Activate");
        call_async(
            &client_conn,
            &bus_name,
            tray::SNI_OBJECT_PATH,
            tray::SNI_INTERFACE,
            "SecondaryActivate",
            Some(&(10i32, 20i32).to_variant()),
        )
        .expect("SecondaryActivate");
        call_async(
            &client_conn,
            &bus_name,
            tray::SNI_OBJECT_PATH,
            tray::SNI_INTERFACE,
            "ContextMenu",
            Some(&(10i32, 20i32).to_variant()),
        )
        .expect("ContextMenu");
        call_async(
            &client_conn,
            &bus_name,
            tray::SNI_OBJECT_PATH,
            tray::SNI_INTERFACE,
            "Scroll",
            Some(&(1i32, "vertical").to_variant()),
        )
        .expect("Scroll");
        assert_eq!(show_clicks.get(), 2);

        // 3. Inspect com.canonical.dbusmenu properties and methods.
        let menu_props_reply = call_async(
            &client_conn,
            &bus_name,
            tray::MENU_OBJECT_PATH,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&(tray::MENU_INTERFACE,).to_variant()),
        )
        .expect("GetAll dbusmenu");
        let (menu_props,): (BTreeMap<String, glib::Variant>,) = menu_props_reply.get().unwrap();
        assert_eq!(menu_props["Version"].get::<u32>(), Some(3));
        assert_eq!(
            menu_props["TextDirection"].get::<String>().as_deref(),
            Some("ltr")
        );
        assert_eq!(
            menu_props["Status"].get::<String>().as_deref(),
            Some("normal")
        );
        assert_eq!(
            menu_props["IconThemePath"].get::<Vec<String>>(),
            Some(Vec::new())
        );

        let layout_reply = call_async(
            &client_conn,
            &bus_name,
            tray::MENU_OBJECT_PATH,
            tray::MENU_INTERFACE,
            "GetLayout",
            Some(&(0i32, -1i32, Vec::<String>::new()).to_variant()),
        )
        .expect("GetLayout");
        let (rev, (root_id, _root_props, children)): (u32, MenuLayoutNode) =
            layout_reply.get().unwrap();
        assert_eq!(rev, 1);
        assert_eq!(root_id, 0);
        assert_eq!(children.len(), 6);
        let child_ids: Vec<i32> = children
            .iter()
            .map(|c| {
                let (id, _, _): MenuLayoutNode = c.get().unwrap();
                id
            })
            .collect();
        assert_eq!(child_ids, vec![1, 2, 3, 4, 5, 6]);

        let grp_reply = call_async(
            &client_conn,
            &bus_name,
            tray::MENU_OBJECT_PATH,
            tray::MENU_INTERFACE,
            "GetGroupProperties",
            Some(&(vec![1i32, 3, 4, 6], vec!["label", "enabled"]).to_variant()),
        )
        .expect("GetGroupProperties");
        let (grp,): (Vec<(i32, BTreeMap<String, glib::Variant>)>,) = grp_reply.get().unwrap();
        assert_eq!(grp.len(), 4);
        assert_eq!(grp[0].1["enabled"].get::<bool>(), Some(false));
        assert_eq!(
            grp[0].1["label"].get::<String>().as_deref(),
            Some(text(Key::TrayStatusIdle))
        );
        assert_eq!(
            grp[1].1["label"].get::<String>().as_deref(),
            Some(text(Key::TrayShowWindowMenu))
        );
        assert_eq!(
            grp[2].1["label"].get::<String>().as_deref(),
            Some(text(Key::TrayOpenStatsMenu))
        );
        assert_eq!(
            grp[3].1["label"].get::<String>().as_deref(),
            Some(text(Key::QuitBtn))
        );

        let prop_reply = call_async(
            &client_conn,
            &bus_name,
            tray::MENU_OBJECT_PATH,
            tray::MENU_INTERFACE,
            "GetProperty",
            Some(&(3i32, "label").to_variant()),
        )
        .expect("GetProperty");
        let (prop_val,): (glib::Variant,) = prop_reply.get().unwrap();
        assert_eq!(
            prop_val.get::<String>().as_deref(),
            Some(text(Key::TrayShowWindowMenu))
        );

        let about_reply = call_async(
            &client_conn,
            &bus_name,
            tray::MENU_OBJECT_PATH,
            tray::MENU_INTERFACE,
            "AboutToShow",
            Some(&(0i32,).to_variant()),
        )
        .expect("AboutToShow");
        assert_eq!(about_reply.get::<(bool,)>(), Some((false,)));

        let about_grp_reply = call_async(
            &client_conn,
            &bus_name,
            tray::MENU_OBJECT_PATH,
            tray::MENU_INTERFACE,
            "AboutToShowGroup",
            Some(&(vec![0i32, 999],).to_variant()),
        )
        .expect("AboutToShowGroup");
        assert_eq!(
            about_grp_reply.get::<(Vec<i32>, Vec<i32>)>(),
            Some((Vec::new(), vec![999]))
        );

        // Event & EventGroup dispatch callbacks.
        for id in [3i32, 4, 6] {
            call_async(
                &client_conn,
                &bus_name,
                tray::MENU_OBJECT_PATH,
                tray::MENU_INTERFACE,
                "Event",
                Some(&(id, "clicked", "".to_variant(), 0u32).to_variant()),
            )
            .expect("Event");
        }
        assert_eq!(show_clicks.get(), 3);
        assert_eq!(stats_clicks.get(), 1);
        assert_eq!(quit_clicks.get(), 1);

        let ev_grp_reply = call_async(
            &client_conn,
            &bus_name,
            tray::MENU_OBJECT_PATH,
            tray::MENU_INTERFACE,
            "EventGroup",
            Some(
                &(vec![
                    (3i32, "clicked".to_owned(), "".to_variant(), 0u32),
                    (999i32, "clicked".to_owned(), "".to_variant(), 0u32),
                ],)
                    .to_variant(),
            ),
        )
        .expect("EventGroup");
        assert_eq!(ev_grp_reply.get::<(Vec<i32>,)>(), Some((vec![999],)));
        assert_eq!(show_clicks.get(), 4);

        // 4. Signal emission on status update.
        let signals = Rc::new(RefCell::new(Vec::<String>::new()));
        let sig_log = signals.clone();
        let _sni_sig_sub = client_conn.subscribe_to_signal(
            None,
            Some(tray::SNI_INTERFACE),
            None,
            Some(tray::SNI_OBJECT_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |sig| sig_log.borrow_mut().push(sig.signal_name.to_owned()),
        );
        let sig_log2 = signals.clone();
        let _menu_sig_sub = client_conn.subscribe_to_signal(
            None,
            Some(tray::MENU_INTERFACE),
            None,
            Some(tray::MENU_OBJECT_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |sig| sig_log2.borrow_mut().push(sig.signal_name.to_owned()),
        );

        tray.update_running_count(2);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(10));
            let s = signals.borrow();
            [
                "NewTitle",
                "NewToolTip",
                "NewStatus",
                "ItemsPropertiesUpdated",
                "LayoutUpdated",
            ]
            .iter()
            .all(|wanted| s.iter().any(|got| got == wanted))
        });
        assert_eq!(tray.menu_revision(), 2);
        assert_eq!(tray.status_summary(), "2 个会话运行中");

        let updated_label_reply = call_async(
            &client_conn,
            &bus_name,
            tray::MENU_OBJECT_PATH,
            tray::MENU_INTERFACE,
            "GetProperty",
            Some(&(1i32, "label").to_variant()),
        )
        .expect("GetProperty updated status");
        let (updated_label,): (glib::Variant,) = updated_label_reply.get().unwrap();
        assert_eq!(
            updated_label.get::<String>().as_deref(),
            Some("2 个会话运行中")
        );

        // 5. Host unregistered / re-registered signals update tray_host_available.
        watcher1.host_registered.set(false);
        watcher1.emit_host_signal("StatusNotifierHostUnregistered");
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(10));
            !tray.host_available()
        });

        watcher1.host_registered.set(true);
        watcher1.emit_host_signal("StatusNotifierHostRegistered");
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(10));
            tray.host_available()
        });

        // 6. Simulate Watcher crash and restart (Waybar reload) -> automatic re-registration.
        watcher1.stop();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(10));
            !tray.host_available()
        });

        let watcher2 = MockWatcher::start(open_conn(), true);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(10));
            watcher2.registered_items.borrow().contains(&bus_name) && tray.host_available()
        });

        // 7. Teardown releases both D-Bus objects and the owned bus name cleanly.
        tray.teardown();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(10));
            let reply = call_async(
                &client_conn,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                Some(&(bus_name.as_str(),).to_variant()),
            )
            .expect("NameHasOwner");
            reply.get::<(bool,)>() == Some((false,))
        });
        assert!(
            call_async(
                &client_conn,
                &bus_name,
                tray::SNI_OBJECT_PATH,
                tray::SNI_INTERFACE,
                "Activate",
                Some(&(0i32, 0i32).to_variant()),
            )
            .is_err()
        );

        watcher2.stop();
        let _ = client_conn.close_sync(gio::Cancellable::NONE);
        let _ = tray_conn.close_sync(gio::Cancellable::NONE);
    });
}

#[test]
fn window_tray_hide_restore_stats_quit_confirm_and_sleep_inhibitor() {
    run_on_test_gtk(|| {
        use anulus_core::{
            AccessMode, HostOverview, ProtocolSessionOverview, Role, SessionOverview,
            agent::{PermissionMode, SessionControls, SessionState},
            config::ProtocolKind,
        };
        use libadwaita::prelude::{AdwApplicationWindowExt, AdwDialogExt};
        use std::collections::BTreeMap;
        use std::fs;

        struct MockSleepInhibitor {
            events: Rc<RefCell<Vec<String>>>,
        }

        impl tray::SleepInhibitor for MockSleepInhibitor {
            fn acquire(&mut self, reason: &str) {
                self.events.borrow_mut().push(format!("acquire:{reason}"));
            }

            fn release(&mut self) {
                self.events.borrow_mut().push("release".to_owned());
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        fs::create_dir_all(home.join("root/runs")).unwrap();
        let sample_file = home.join("root/note.md");
        fs::write(&sample_file, "# original\n").unwrap();
        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "home/root"

[engines.eng-a]
program = "/bin/sh"
protocol = "acp"

[profiles]
general = [{ engine = "eng-a" }]
"#,
        )
        .unwrap();

        let _locale_guard = i18n::LocaleGuard::enter(Locale::ZhHans);
        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TrayWindowTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();

        let window = window::Window::new(
            &app,
            Options {
                config: config_path,
                home: home.clone(),
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        pump_gtk_for(std::time::Duration::from_millis(80));

        // Verify Ctrl+Q accelerator is registered on app.quit (GTK4 normalizes <Primary> -> <Control> on Linux).
        assert_eq!(
            app.accels_for_action("app.quit")
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>(),
            vec!["<Control>q"]
        );

        // Attach a test-owned TrayController on the isolated session bus so we also verify
        // real-time status summary & LayoutUpdated notifications from Window::render.
        let bus_addr = std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .expect("DBUS_SESSION_BUS_ADDRESS required in isolated test");
        let tray_conn = gio::DBusConnection::for_address_sync(
            &bus_addr,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None::<&gio::DBusAuthObserver>,
            gio::Cancellable::NONE,
        )
        .expect("open tray test connection");
        let client_conn = gio::DBusConnection::for_address_sync(
            &bus_addr,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None::<&gio::DBusAuthObserver>,
            gio::Cancellable::NONE,
        )
        .expect("open client test connection");
        let layout_revisions = Rc::new(RefCell::new(Vec::<u32>::new()));
        let revs_ref = layout_revisions.clone();
        let _layout_sub = client_conn.subscribe_to_signal(
            None,
            Some(tray::MENU_INTERFACE),
            Some("LayoutUpdated"),
            Some(tray::MENU_OBJECT_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |sig| {
                if let Some((rev, _parent)) = sig.parameters.get::<(u32, i32)>() {
                    revs_ref.borrow_mut().push(rev);
                }
            },
        );
        let test_tray = tray::TrayController::start_on_connection(
            tray_conn.clone(),
            window.test_tray_callbacks(&app),
        );
        window.test_replace_tray(test_tray.clone());

        // Inject mock SleepInhibitor and test 0 -> 2 -> 1 -> 0 transitions.
        let inhibit_events = Rc::new(RefCell::new(Vec::<String>::new()));
        window.test_set_sleep_inhibitor(Box::new(MockSleepInhibitor {
            events: inhibit_events.clone(),
        }));

        let make_overview = |running_n: usize| -> HostOverview {
            let sessions = (0..running_n)
                .map(|idx| SessionOverview {
                    session_id: format!("sess-{idx}"),
                    role: Role::L2Interactive,
                    workspace: "daily".to_owned(),
                    cwd: home.join("root"),
                    engine: "eng-a".to_owned(),
                    requested_model: None,
                    model: None,
                    label: None,
                    title: None,
                    job_id: None,
                    task_id: None,
                    brief_version: None,
                    governance_workspace: None,
                    batch_id: None,
                    parent_session_id: None,
                    parent_job_id: None,
                    handoff_origin: None,
                    waiting_reply: false,
                    protocol: ProtocolSessionOverview {
                        protocol: ProtocolKind::Acp,
                        state: SessionState::Running,
                        pending_approvals: Vec::new(),
                        pending_inbox_count: 0,
                        queued_user_turns: Vec::new(),
                        permission_mode: PermissionMode::Interactive,
                        access_mode: AccessMode::Write,
                        permission_locked: false,
                        can_switch_permission_live: true,
                        controls: SessionControls::default(),
                        active_turn: Some(1),
                        capabilities: None,
                        engine_session_id: None,
                        exit: None,
                    },
                })
                .collect();
            HostOverview {
                workspaces: Vec::new(),
                tasks: Vec::new(),
                sessions,
                pending_dispatches: Vec::new(),
                batches: Vec::new(),
                locks: Vec::new(),
                undelivered_receipts: Vec::new(),
                diagnostics: BTreeMap::new(),
            }
        };

        let expected_reason = format!("acquire:{}", text(Key::TraySleepInhibitReason));
        window.test_render_overview(make_overview(0));
        assert!(inhibit_events.borrow().is_empty());
        assert!(!window.test_sleep_inhibit_active());
        assert_eq!(test_tray.status_summary(), text(Key::TrayStatusIdle));

        window.test_render_overview(make_overview(2));
        assert_eq!(*inhibit_events.borrow(), vec![expected_reason.clone()]);
        assert!(window.test_sleep_inhibit_active());
        assert_eq!(test_tray.status_summary(), "2 个会话运行中");

        // 2 -> 1 must NOT acquire a second time, but still updates tray summary.
        window.test_render_overview(make_overview(1));
        assert_eq!(*inhibit_events.borrow(), vec![expected_reason.clone()]);
        assert!(window.test_sleep_inhibit_active());
        assert_eq!(test_tray.status_summary(), "1 个会话运行中");

        // 1 -> 0 releases immediately and restores idle tray summary.
        window.test_render_overview(make_overview(0));
        assert_eq!(
            *inhibit_events.borrow(),
            vec![expected_reason.clone(), "release".to_owned()]
        );
        assert!(!window.test_sleep_inhibit_active());
        assert_eq!(test_tray.status_summary(), text(Key::TrayStatusIdle));
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(10));
            layout_revisions.borrow().len() >= 3
        });

        // Enable hide-on-close with simulated tray host available.
        window.test_set_allow_hide_on_close(true);
        window.test_set_tray_host_available(true);
        assert!(window.test_tray_host_available());

        // Closing main window hides it instead of quitting, and holds ApplicationHoldGuard.
        window.widget.close();
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert!(!window.test_is_closing());
        assert!(window.test_is_hidden_to_tray());
        assert!(!window.widget.is_visible());
        assert!(window.test_has_hold_guard());

        // While hidden, tray "Statistics" callback opens independent stats window bound to app.
        let cbs = window.test_tray_callbacks(&app);
        (cbs.on_open_stats)();
        pump_gtk_for(std::time::Duration::from_millis(60));
        let stats_win = window
            .test_stats_window()
            .expect("stats window should open while main window is hidden");
        assert!(stats_win.is_visible());
        assert!(
            stats_win.application().is_some(),
            "stats window must bind application so Ctrl+Q works"
        );
        assert!(!window.widget.is_visible());

        // Closing stats window keeps main window hidden and hold guard active.
        stats_win.close();
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert!(window.test_stats_window().is_none());
        assert!(window.test_is_hidden_to_tray());
        assert!(window.test_has_hold_guard());

        // Watcher vanishing in non-single-instance mode while hidden restores main window automatically.
        window.test_set_tray_host_available(false);
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert!(!window.test_is_hidden_to_tray());
        assert!(window.widget.is_visible());
        assert!(!window.test_has_hold_guard());

        // Re-enable tray host, hide again, and restore via tray Show Window callback.
        window.test_set_tray_host_available(true);
        window.widget.close();
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert!(window.test_is_hidden_to_tray());
        (cbs.on_show_window)();
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert!(!window.test_is_hidden_to_tray());
        assert!(window.widget.is_visible());
        assert!(!window.test_has_hold_guard());

        // Hidden window + unsaved editor edit + app.quit -> restores main window first & shows AlertDialog.
        window.test_editor().open(location::Location {
            path: sample_file.clone(),
            line: None,
            col: None,
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            window.test_editor().test_document_path() == Some(sample_file.clone())
        });
        window
            .test_editor()
            .test_set_buffer_text("# edited unsaved\n");
        pump_gtk_for(std::time::Duration::from_millis(20));
        assert!(window.test_editor().is_dirty());

        window.widget.close();
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert!(window.test_is_hidden_to_tray());
        assert!(!window.widget.is_visible());

        app.activate_action("quit", None);
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.widget.is_visible() && window.widget.visible_dialog().is_some()
        });
        assert!(!window.test_is_hidden_to_tray());
        // Cancel the quit dialog -> closing resets to false (never stuck).
        let dialog = window.widget.visible_dialog().unwrap();
        dialog.close();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !window.test_is_closing()
        });

        // Re-acquire sleep inhibit, then shutdown -> must release sleep inhibit cleanly.
        window.test_render_overview(make_overview(1));
        assert!(window.test_sleep_inhibit_active());
        let releases_before = inhibit_events
            .borrow()
            .iter()
            .filter(|e| e.as_str() == "release")
            .count();
        window.test_shutdown(&app);
        pump_gtk_for(std::time::Duration::from_millis(60));
        assert!(!window.test_sleep_inhibit_active());
        let releases_after = inhibit_events
            .borrow()
            .iter()
            .filter(|e| e.as_str() == "release")
            .count();
        assert_eq!(releases_after, releases_before + 1);

        let _ = client_conn.close_sync(gio::Cancellable::NONE);
        let _ = tray_conn.close_sync(gio::Cancellable::NONE);
    });
}

#[test]
fn anl_lnx_12_presets_connection_probe_and_auth_required() {
    use anulus_core::agent::{
        Adapter, AgentServerInfo, Capabilities, ErrorCode, ProbeOutcome, RuntimeError,
    };
    use chat::errors::{localize_host_error, localize_runtime_error};
    use i18n::{Key, Locale, LocaleGuard, text};
    use settings::{
        SettingsTestHandle,
        model::{
            ConnectionProbeState, ConnectionProbeSuccess, EngineDraft,
            classify_catalog_probe_error, classify_connection_probe_error,
            validate_draft_for_connection_probe,
        },
    };

    // 1. Single-source 13 presets and draft constructors.
    let presets = anulus_core::protocol_agent_presets();
    assert_eq!(presets.len(), 13);
    for preset in presets {
        let draft = EngineDraft::from_protocol_preset(1, preset.id.into(), preset);
        assert_eq!(draft.program, preset.command);
        assert_eq!(draft.protocol, preset.protocol);
        assert_eq!(draft.base.adapter, Some(preset.adapter));
    }
    let custom = EngineDraft::from_custom(2, "custom".into());
    assert!(custom.program.is_empty());
    assert_eq!(custom.protocol, anulus_core::ProtocolKind::Acp);

    // 2. auth_required and active-workspace reload localization in both locales.
    {
        let _zh = LocaleGuard::enter(Locale::ZhHans);
        let rt_err = RuntimeError::new(ErrorCode::ProtocolError, "auth_required");
        let loc_rt = localize_runtime_error(&rt_err);
        assert_eq!(
            loc_rt.message,
            "需要登录认证，请先在该命令行工具中完成登录。"
        );
        assert!(!loc_rt.retryable);
        let loc_host = localize_host_error("ACP init failed: auth_required");
        assert_eq!(
            loc_host.message,
            "需要登录认证，请先在该命令行工具中完成登录。"
        );
        assert!(!loc_host.retryable);
        let loc_reload = localize_host_error(
            "workspace daily has an active session, job, or directory lock and cannot be changed",
        );
        assert_eq!(
            loc_reload.message,
            "存在运行中的会话、任务或目录锁，无法修改对应工作区。"
        );
        assert!(!loc_reload.retryable);
        assert_eq!(
            classify_catalog_probe_error("auth_required"),
            Key::ChatErrAuthRequired
        );
        assert_eq!(
            classify_connection_probe_error("auth_required"),
            Key::ChatErrAuthRequired
        );
    }
    {
        let _en = LocaleGuard::enter(Locale::En);
        let rt_err = RuntimeError::new(ErrorCode::ProtocolError, "auth_required");
        let loc_rt = localize_runtime_error(&rt_err);
        assert_eq!(
            loc_rt.message,
            "Authentication required. Sign in with this CLI tool first."
        );
        assert!(!loc_rt.retryable);
        let loc_reload = localize_host_error(
            "workspace daily has an active session, job, or directory lock and cannot be changed",
        );
        assert_eq!(
            loc_reload.message,
            "Cannot modify a workspace that has an active session, job, or directory lock."
        );
    }

    // 3. ConnectionProbeSuccess server fallback & true-only capability pills.
    let outcome = ProbeOutcome {
        adapter: Adapter::Codex,
        server: AgentServerInfo {
            name: None,
            version: Some("1.2.3".into()),
            title: None,
        },
        capabilities: Capabilities {
            load_session: false,
            resume_session: true,
            close_session: false,
            mcp_stdio: true,
            mcp_http: false,
            mcp_sse: false,
            interactive_approval: false,
            read_only: true,
        },
        auth_methods: Vec::new(),
    };
    let success = ConnectionProbeSuccess::from_outcome(&outcome);
    assert_eq!(success.server_label, "Codex 1.2.3");
    assert_eq!(
        success.capability_keys,
        vec![
            Key::SettingsConnectionCapResume,
            Key::SettingsConnectionCapMcp,
            Key::SettingsConnectionCapReadOnly,
        ]
    );

    // 4. Draft validation rejects invalid draft and invalid proxy TOML before spawning.
    let bad_draft = EngineDraft::from_custom(3, "bad".into());
    assert!(validate_draft_for_connection_probe(&bad_draft, "").is_err());
    let valid_draft = EngineDraft::from_protocol_preset(4, "codex".into(), &presets[2]);
    assert!(validate_draft_for_connection_probe(&valid_draft, "strict_direct = [").is_err());

    // 5. Real GTK settings test: zero passive probes, explicit unsaved draft test,
    // auth_required error, secret redaction, edit invalidation, cancel.
    run_on_test_gtk(|| {
        install_test_css_once();
        let _zh = LocaleGuard::enter(Locale::ZhHans);
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let root_dir = temp.path().join("root");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(root_dir.join("runs")).unwrap();
        let probe_log = temp.path().join("probe.log");
        let mock_script = temp.path().join("conn_probe_mock.sh");
        let script = r#"#!/bin/sh
if [ -n "${PROBE_LOG:-}" ]; then
    printf 'call\n' >> "$PROBE_LOG"
fi
mode="${1:-ok}"
while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
        *'"method":"initialize"'*)
            id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
            if [ "$mode" = "auth" ]; then
                printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"auth_required %s"}}\n' "$id" "${TEST_SECRET_KEY:-}"
                break
            fi
            if [ "$mode" = "slow" ]; then
                sleep 5
            fi
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"mock-acp","title":"Mock Agent","version":"2.0"},"agentCapabilities":{"loadSession":true,"mcpCapabilities":{"stdio":true}}}}\n' "$id"
            ;;
    esac
done
"#;
        std::fs::write(&mock_script, script).unwrap();

        let config_path = temp.path().join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "root"

[engines.alpha]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]
"#,
        )
        .unwrap();
        let cfg = anulus_core::Config::load(&config_path, &home).unwrap();
        let runtime_settings = cfg.runtime_settings();
        let workspaces = cfg.configured_workspaces().clone();
        let engines = cfg.engines.clone();
        let profiles = cfg.profiles.clone();
        let options = anulus_core::orchestrator::HostOptions::new(
            "test-host",
            temp.path().join("anulus-cli"),
            temp.path().join("skills"),
        );
        let host = std::sync::Arc::new(anulus_core::AnulusHost::new(cfg, options).unwrap());
        let worker = worker::Worker::new();
        let seed_host = host.clone();
        let seed_cfg = config_path.clone();
        worker.post(move |state| {
            state.host = Some(seed_host);
            state.config_path = seed_cfg;
        });
        let parent = gtk4::Window::new();
        let handle = SettingsTestHandle::open_full_with_host(
            &parent,
            worker,
            home,
            config_path,
            runtime_settings,
            workspaces,
            engines,
            profiles,
            |_| {},
            false,
        );
        pump_gtk_for(std::time::Duration::from_millis(60));
        let ctrl = handle.controller().unwrap();
        ctrl.set_visible_page("tools");
        ctrl.add_custom_engine();
        ctrl.set_id_text("unsaved-probe");
        ctrl.set_command_text("/bin/sh");
        ctrl.set_args_text(&shell_words::join([mock_script.to_str().unwrap(), "ok"]));
        ctrl.set_env_add_text(&format!("PROBE_LOG={}", probe_log.display()));
        pump_gtk_for(std::time::Duration::from_millis(60));
        assert!(
            !probe_log.exists(),
            "passive settings actions must never run probe"
        );

        // Explicit Test Connection on unsaved draft succeeds.
        ctrl.test_selected_connection();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            matches!(
                ctrl.conn_probe_state_for_selected(),
                ConnectionProbeState::Succeeded(_)
            )
        });
        match ctrl.conn_probe_state_for_selected() {
            ConnectionProbeState::Succeeded(s) => {
                assert_eq!(s.server_label, "Mock Agent 2.0");
                assert!(
                    s.capability_keys
                        .contains(&Key::SettingsConnectionCapResume)
                );
                assert!(s.capability_keys.contains(&Key::SettingsConnectionCapMcp));
            }
            other => panic!("expected Succeeded, got {other:?}"),
        }
        assert!(ctrl.conn_result_visible() && ctrl.conn_result_is_ok());

        // Editing args invalidates result back to Idle.
        ctrl.set_args_text(&shell_words::join([mock_script.to_str().unwrap(), "auth"]));
        assert_eq!(
            ctrl.conn_probe_state_for_selected(),
            ConnectionProbeState::Idle
        );
        assert!(!ctrl.conn_result_visible());

        // auth_required localizes and redacts draft env secret.
        let secret = "SECRET-TOKEN-999999";
        ctrl.set_env_add_text(&format!(
            "PROBE_LOG={}\nTEST_SECRET_KEY={secret}",
            probe_log.display()
        ));
        ctrl.test_selected_connection();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            matches!(
                ctrl.conn_probe_state_for_selected(),
                ConnectionProbeState::Failed(_, _)
            )
        });
        match ctrl.conn_probe_state_for_selected() {
            ConnectionProbeState::Failed(key, detail) => {
                assert_eq!(key, Key::ChatErrAuthRequired);
                assert!(
                    !detail.contains(secret),
                    "secret leaked in detail: {detail}"
                );
            }
            other => panic!("expected Failed(auth_required), got {other:?}"),
        }

        // Invalid draft fails inline with zero extra script invocation.
        let calls_before = std::fs::read_to_string(&probe_log)
            .unwrap_or_default()
            .lines()
            .count();
        ctrl.set_command_text("");
        ctrl.test_selected_connection();
        match ctrl.conn_probe_state_for_selected() {
            ConnectionProbeState::Failed(key, _) => {
                assert_eq!(key, Key::SettingsEngineCommandError);
            }
            other => panic!("expected inline invalid draft error, got {other:?}"),
        }
        let calls_after = std::fs::read_to_string(&probe_log)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(calls_after, calls_before);

        // Cancel interrupts slow probe cleanly.
        ctrl.set_command_text("/bin/sh");
        ctrl.set_args_text(&shell_words::join([mock_script.to_str().unwrap(), "slow"]));
        ctrl.test_selected_connection();
        assert_eq!(
            ctrl.conn_probe_state_for_selected(),
            ConnectionProbeState::Probing
        );
        assert!(ctrl.conn_cancel_visible());
        ctrl.cancel_selected_connection_test();
        assert!(matches!(
            ctrl.conn_probe_state_for_selected(),
            ConnectionProbeState::Failed(Key::SettingsConnectionCancelled, _)
        ));
        assert!(!ctrl.conn_cancel_visible());
        assert_eq!(text(Key::SettingsConnectionCancelled), "已取消连接测试");

        handle.window().unwrap().close();
        pump_gtk_for(std::time::Duration::from_millis(30));
    });
}

#[test]
fn anl_lnx_12_stats_kpi_and_usage_dual_donuts() {
    use anulus_core::{
        EventKind, Role,
        guardrails::BriefVersion,
        ledger::{Timestamp, Usage},
        stats::{FamilyStats, Metrics, ModelStats, Run, TokenTotals},
    };
    use i18n::{Key, Locale, LocaleGuard, text};
    use stats::{BreakdownTab, StatsSection, StatsTestHandle};

    fn metrics_with(runs: usize, input: u128, output: u128, cost: f64) -> Metrics {
        let mut m = Metrics {
            total_runs: runs,
            tokens: TokenTotals {
                input,
                output,
                ..TokenTotals::default()
            },
            ..Metrics::default()
        };
        if cost > 0.0 {
            m.cost.actual_usd = cost;
            m.cost.actual_samples = runs;
        }
        m
    }

    let ts = Timestamp::parse_from_rfc3339("2026-12-20T10:00:00Z").unwrap();
    let bv: BriefVersion = "v1".parse().unwrap();
    let mk_run =
        |id: &str, event: EventKind, role: Role, profile: Option<&str>, cost: Option<f64>| Run {
            ts,
            event_id: id.into(),
            host: "h1".into(),
            workspace: "daily".into(),
            task_id: id.into(),
            job_id: Some(format!("j-{id}")),
            brief_version: Some(bv),
            latest_event: event,
            role,
            engine: Some("e1".into()),
            model: Some("m1".into()),
            model_family: Some("f1".into()),
            profile: profile.map(str::to_owned),
            reason_code: None,
            duration_sec: Some(10),
            usage: Some(Usage {
                input_tokens: Some(1000),
                output_tokens: Some(500),
                cost_usd: cost,
                ..Usage::default()
            }),
            summary: None,
        };

    let runs = vec![
        mk_run(
            "l3-ok",
            EventKind::Delivered,
            Role::L3,
            Some("code"),
            Some(0.1),
        ),
        mk_run(
            "l3-fail",
            EventKind::Failed,
            Role::L3,
            Some("code"),
            Some(0.1),
        ),
        mk_run(
            "verify-ok",
            EventKind::VerifyPassed,
            Role::Verify,
            Some("verify_cross"),
            Some(0.1),
        ),
        mk_run(
            "manual",
            EventKind::InteractiveTurn,
            Role::L2Interactive,
            None,
            Some(0.1),
        ),
    ];
    let fallback = Metrics {
        total_runs: 99,
        deliveries: 50,
        failures: 10,
        ..Metrics::default()
    };
    let exec = stats_analytics::l3_execution_summary(&runs, &fallback);
    assert_eq!(exec.total_count, 2);
    assert_eq!(exec.delivered_count, 1);
    assert_eq!(exec.failed_count, 1);
    let fb_exec = stats_analytics::l3_execution_summary(&[], &fallback);
    assert_eq!(fb_exec.total_count, 99);
    assert!(stats_analytics::has_unrouted_interactive_runs(&runs));

    // Top 5 + Other share conservation for both Token & Run donuts.
    let token_items: Vec<(String, String, u128)> = (1..=7)
        .map(|i| (format!("g{i}"), format!("G{i}"), (i as u128) * 100))
        .collect();
    let t_slices = stats_analytics::breakdown_donut_slices(&token_items, 5, "Other");
    assert_eq!(t_slices.len(), 6);
    assert_eq!(t_slices[0].id, "g7");
    assert!(t_slices[5].is_other);
    let t_sum: f64 = t_slices.iter().map(|s| s.share).sum();
    assert!((t_sum - 1.0).abs() < 1e-9);

    let run_items: Vec<(String, String, usize, u128)> = (1..=7)
        .map(|i| (format!("g{i}"), format!("G{i}"), i, (i as u128) * 100))
        .collect();
    let r_slices = stats_analytics::breakdown_run_donut_slices(&run_items, 5, "Other");
    assert_eq!(r_slices.len(), 6);
    assert_eq!(r_slices[0].id, "g7");
    assert!(r_slices[5].is_other);
    let r_sum: f64 = r_slices.iter().map(|s| s.share).sum();
    assert!((r_sum - 1.0).abs() < 1e-9);

    // Sorting families (including nested sub-models), models, and groups descending by tokens.
    let fam_a = FamilyStats {
        name: "alpha".into(),
        metrics: metrics_with(1, 100, 0, 0.1),
        models: vec![
            ModelStats {
                name: Some("small".into()),
                metrics: metrics_with(1, 20, 0, 0.01),
                is_trial: false,
            },
            ModelStats {
                name: Some("big".into()),
                metrics: metrics_with(1, 80, 0, 0.09),
                is_trial: false,
            },
        ],
    };
    let fam_b = FamilyStats {
        name: "beta".into(),
        metrics: metrics_with(1, 500, 0, 0.5),
        models: Vec::new(),
    };
    let sorted_fams = stats_analytics::sorted_breakdown_families(&[fam_a, fam_b]);
    assert_eq!(sorted_fams[0].name, "beta");
    assert_eq!(sorted_fams[1].models[0].name.as_deref(), Some("big"));

    // GTK integration check: Overview KPI, Usage dual donuts with matching tones,
    // no ProgressBar in Usage breakdown table, Interactive label for unrouted profile.
    run_on_test_gtk(|| {
        install_test_css_once();
        let _zh = LocaleGuard::enter(Locale::ZhHans);
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join("root/runs")).unwrap();
        let events = [
            serde_json::json!({
                "ts": "2026-12-20T10:00:00Z", "event_id": "e1", "host": "h1",
                "task_id": "T1", "job_id": "j1", "event": "delivered", "role": "L3",
                "engine": "eng-a", "model": "m1", "model_family": "f1", "profile": "code",
                "duration_sec": 10,
                "usage": {"input_tokens": 2000, "cache_read_tokens": 2000, "output_tokens": 500, "cost_usd": 0.35}
            }),
            serde_json::json!({
                "ts": "2026-12-20T10:05:00Z", "event_id": "e2", "host": "h1",
                "task_id": "T2", "job_id": "j2", "event": "failed", "role": "L3",
                "engine": "eng-a", "model": "m1", "model_family": "f1", "profile": "code",
                "duration_sec": 5,
                "usage": {"input_tokens": 500, "output_tokens": 100, "cost_usd": 0.05}
            }),
            serde_json::json!({
                "ts": "2026-12-20T10:10:00Z", "event_id": "e3", "host": "h1",
                "task_id": "T1", "job_id": "j1-v", "parent_job_id": "j1", "event": "verify_passed", "role": "VERIFY",
                "engine": "eng-a", "model": "m2", "model_family": "f2", "profile": "verify_cross",
                "duration_sec": 8,
                "usage": {"input_tokens": 400, "output_tokens": 100, "cost_usd": 0.02}
            }),
            serde_json::json!({
                "ts": "2026-12-20T10:15:00Z", "event_id": "e4", "host": "h1",
                "task_id": "s1", "event": "interactive_turn", "role": "L2_INTERACTIVE",
                "engine": "eng-a", "model": "m1", "model_family": "f1",
                "duration_sec": 6,
                "usage": {"input_tokens": 200, "output_tokens": 50, "cost_usd": 0.01}
            }),
            serde_json::json!({
                "ts": "2026-12-20T10:16:00Z", "event_id": "e5", "host": "h1",
                "task_id": "s2", "event": "interactive_turn", "role": "L2_INTERACTIVE",
                "engine": "eng-a", "model": "m1", "model_family": "f1",
                "duration_sec": 6,
                "usage": {"input_tokens": 200, "output_tokens": 50, "cost_usd": 0.01}
            }),
            serde_json::json!({
                "ts": "2026-12-20T10:17:00Z", "event_id": "e6", "host": "h1",
                "task_id": "s3", "event": "interactive_turn", "role": "L2_INTERACTIVE",
                "engine": "eng-a", "model": "m1", "model_family": "f1",
                "duration_sec": 6,
                "usage": {"input_tokens": 200, "output_tokens": 50, "cost_usd": 0.01}
            }),
        ];
        std::fs::write(
            home.join("root/runs/all.jsonl"),
            events.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();
        let config_path = dir.path().join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "home/root"

[engines.eng-a]
program = "/bin/sh"
protocol = "acp"
"#,
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(std::cell::Cell::new(false));
        let cfg_clone = config_path.clone();
        let home_clone = home.clone();
        worker.call::<worker::Outcome<worker::Choices>>(
            move |state| state.start(cfg_clone, &home_clone),
            {
                let started = started.clone();
                move |res| {
                    res.expect("start host");
                    started.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            started.get()
        });
        let now_secs = Timestamp::parse_from_rfc3339("2026-12-21T00:00:00Z")
            .unwrap()
            .timestamp();
        let handle = StatsTestHandle::open_with_options(
            worker,
            vec!["daily".into()],
            StatsSection::Overview,
            now_secs,
            Some(glib::TimeZone::utc()),
            |_| {},
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_loading() && c.current_report().is_some())
        });
        let ctrl = handle.controller().unwrap();
        let mut labels = Vec::new();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
        let ov_texts: Vec<String> = labels.iter().map(|l| l.text().to_string()).collect();
        assert!(ov_texts.iter().any(|t| t == text(Key::StatsKpiExecutions)));
        assert!(ov_texts.iter().any(|t| t == "交付 1 · 失败 1"));
        assert!(ov_texts.iter().any(|t| t == "通过 1 · 返工 0"));
        assert!(ov_texts.iter().any(|t| t.starts_with("缓存命中 ")));
        assert!(
            ov_texts
                .iter()
                .any(|t| t.starts_with("均 $") && t.ends_with("/M"))
        );

        ctrl.select_section(StatsSection::Usage);
        ctrl.set_breakdown_tab(BreakdownTab::Profile);
        pump_gtk_for(std::time::Duration::from_millis(25));
        assert_eq!(ctrl.donut_count(), 2);
        let tones = ctrl.donut_tones_list();
        assert_eq!(tones.len(), 2);
        // Token donut includes all positive-token groups: [code (Accent), interactive (Success), verify_cross (Amber)].
        // Run donut filters `total_runs > 0` (InteractiveTurn is excluded from `metrics.total_runs` by core):
        // [code (Accent), verify_cross (Amber)] — same group keeps the exact same tone!
        assert_eq!(
            tones[0],
            vec![
                stats_charts::ChartTone::Accent,
                stats_charts::ChartTone::Success,
                stats_charts::ChartTone::Amber,
            ]
        );
        assert_eq!(
            tones[1],
            vec![
                stats_charts::ChartTone::Accent,
                stats_charts::ChartTone::Amber,
            ]
        );

        labels.clear();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
        let u_texts: Vec<String> = labels.iter().map(|l| l.text().to_string()).collect();
        assert!(
            u_texts
                .iter()
                .any(|t| t == text(Key::StatsTokenShareColumn))
        );
        assert!(u_texts.iter().any(|t| t == text(Key::StatsRunShareTitle)));
        assert!(
            u_texts
                .iter()
                .any(|t| t == text(Key::StatsInteractiveLabel))
        );
        // Ensure zero gtk4::ProgressBar widgets remain in the Usage breakdown page.
        fn count_progress_bars(w: &gtk4::Widget) -> usize {
            let mut n = usize::from(w.is::<gtk4::ProgressBar>());
            let mut child = w.first_child();
            while let Some(c) = child {
                n += count_progress_bars(&c);
                child = c.next_sibling();
            }
            n
        }
        assert_eq!(count_progress_bars(ctrl.page_widget().upcast_ref()), 0);
        // Verify row order: `code` (5.1K) precedes `手动交互` (750).
        let pos_code = u_texts.iter().rposition(|t| t == "code").unwrap();
        let pos_inter = u_texts
            .iter()
            .rposition(|t| t == text(Key::StatsInteractiveLabel))
            .unwrap();
        assert!(pos_code < pos_inter, "expected code before interactive row");
        handle.window().unwrap().close();
        pump_gtk_for(std::time::Duration::from_millis(25));
    });
}

#[test]
fn anl_lnx_12_in_place_config_hot_reload() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let root_dir = temp.path().join("root");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(root_dir.join("runs")).unwrap();
    let config_path = temp.path().join("config.toml");
    let initial = r#"
[level1]
id = "daily"
path = "root"

[engines.alpha]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "alpha" }]
"#;
    std::fs::write(&config_path, initial).unwrap();
    let mut backend = worker::Backend::empty();
    let initial_choices = backend.start(config_path.clone(), &home).unwrap();
    assert_eq!(initial_choices.engines, vec!["alpha"]);
    let host_before = backend.host_arc().unwrap();

    // Valid reload updates engines & profiles in place without replacing AnulusHost.
    let updated = r#"
[level1]
id = "daily"
path = "root"

[engines.alpha]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[engines.beta]
program = "/bin/sh"
protocol = "codex"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "beta" }]
"#;
    std::fs::write(&config_path, updated).unwrap();
    let next_choices = backend.reload_config().unwrap();
    assert_eq!(next_choices.engines, vec!["alpha", "beta"]);
    assert!(std::sync::Arc::ptr_eq(
        &host_before,
        &backend.host_arc().unwrap()
    ));
    assert!(host_before.configured_engines().contains_key("beta"));

    // Invalid TOML syntax fails cleanly and preserves previous live config.
    std::fs::write(&config_path, "[level1\ninvalid").unwrap();
    assert!(backend.reload_config().is_err());
    assert!(host_before.configured_engines().contains_key("beta"));
}

fn sample_user_input_field(
    id: &str,
    kind: anulus_core::agent::UserInputFieldKind,
    required: bool,
) -> anulus_core::agent::UserInputField {
    anulus_core::agent::UserInputField {
        id: id.into(),
        header: None,
        label: format!("Field {id}"),
        description: None,
        kind,
        required,
        allow_other: false,
        is_secret: false,
        options: Vec::new(),
        default_values: Vec::new(),
        default_bool: None,
        min_items: None,
        max_items: None,
    }
}

#[test]
fn anl_lnx_13_user_input_validator_covers_all_six_kinds_and_redaction() {
    use anulus_core::agent::{UserInputFieldKind, UserInputId, UserInputOption, UserInputRequest};
    use chat::user_input::{
        MAX_TEXT_BYTES, UserInputFieldDraft, UserInputFormDraft, redacted_summary,
        sanitized_request, validate_form,
    };

    // 1. SingleSelect with duplicate labels distinguishes options by index, plus allow_other blank guard.
    let mut dup_single = sample_user_input_field("dup", UserInputFieldKind::SingleSelect, true);
    dup_single.allow_other = true;
    dup_single.options = vec![
        UserInputOption {
            value: "opt_a".into(),
            label: "Same Label".into(),
            description: Some("first".into()),
        },
        UserInputOption {
            value: "opt_b".into(),
            label: "Same Label".into(),
            description: Some("second".into()),
        },
    ];
    let mut multi = sample_user_input_field("multi", UserInputFieldKind::MultiSelect, true);
    multi.min_items = Some(1);
    multi.max_items = Some(2);
    multi.options = vec![
        UserInputOption {
            value: "x".into(),
            label: "X".into(),
            description: None,
        },
        UserInputOption {
            value: "y".into(),
            label: "Y".into(),
            description: None,
        },
        UserInputOption {
            value: "z".into(),
            label: "Z".into(),
            description: None,
        },
    ];
    let flag = sample_user_input_field("flag", UserInputFieldKind::Boolean, true);
    let mut secret = sample_user_input_field("secret", UserInputFieldKind::Text, true);
    secret.is_secret = true;
    secret.default_values = vec!["leaked-default".into()];
    secret.default_bool = Some(true);
    let int_field = sample_user_input_field("count", UserInputFieldKind::Integer, true);
    let num_field = sample_user_input_field("ratio", UserInputFieldKind::Number, true);
    let opt_text = sample_user_input_field("note", UserInputFieldKind::Text, false);

    let raw_req = UserInputRequest {
        id: UserInputId(42),
        turn: anulus_core::agent::TurnId(1),
        item: None,
        title: Some("Check".into()),
        fields: vec![
            dup_single, multi, flag, secret, int_field, num_field, opt_text,
        ],
    };
    let req = sanitized_request(&raw_req);
    assert!(req.fields[3].default_values.is_empty());
    assert!(req.fields[3].default_bool.is_none());

    // Initial draft has zero secret default and unselected boolean.
    let mut draft = UserInputFormDraft::from_request(&raw_req);
    assert_eq!(draft.fields["secret"].text_value, "");
    assert_eq!(draft.fields["flag"].bool_value, None);
    let debug_str = format!("{draft:?}");
    assert!(!debug_str.contains("leaked-default"));

    // Blank required fields & blank "Other" rejected.
    draft.fields.get_mut("dup").unwrap().using_other = true;
    draft.fields.get_mut("dup").unwrap().other_text = "   ".into();
    let err = validate_form(&req, &draft).unwrap_err();
    for key in ["dup", "multi", "flag", "secret", "count", "ratio"] {
        assert!(
            err.field_errors.contains_key(key),
            "missing error for {key}"
        );
    }
    assert!(!err.field_errors.contains_key("note"));

    // MultiSelect > max_items, invalid integer, NaN/inf number, and >4096-byte text rejected.
    *draft.fields.get_mut("dup").unwrap() = UserInputFieldDraft {
        selected_single_index: Some(1),
        ..Default::default()
    };
    draft
        .fields
        .get_mut("multi")
        .unwrap()
        .selected_multi_indices = [0, 1, 2].into();
    draft.fields.get_mut("flag").unwrap().bool_value = Some(false);
    draft.fields.get_mut("secret").unwrap().text_value = "s".repeat(MAX_TEXT_BYTES + 1);
    draft.fields.get_mut("count").unwrap().text_value = "3.14".into();
    draft.fields.get_mut("ratio").unwrap().text_value = "NaN".into();
    let err = validate_form(&req, &draft).unwrap_err();
    for key in ["multi", "secret", "count", "ratio"] {
        assert!(
            err.field_errors.contains_key(key),
            "expected error for {key}"
        );
    }
    assert!(!err.field_errors.contains_key("dup"));
    assert!(!err.field_errors.contains_key("flag"));

    draft.fields.get_mut("ratio").unwrap().text_value = "inf".into();
    assert!(
        validate_form(&req, &draft)
            .unwrap_err()
            .field_errors
            .contains_key("ratio")
    );

    // Valid answers succeed, distinguish duplicate label by index, keep false boolean, and mask secret.
    draft
        .fields
        .get_mut("multi")
        .unwrap()
        .selected_multi_indices = [0, 2].into();
    draft.fields.get_mut("secret").unwrap().text_value = "top-secret-pw".into();
    draft.fields.get_mut("count").unwrap().text_value = "-12".into();
    draft.fields.get_mut("ratio").unwrap().text_value = "1.5e-2".into();
    let answers = validate_form(&req, &draft).unwrap();
    let by_id: std::collections::BTreeMap<_, _> =
        answers.iter().map(|a| (a.field_id.as_str(), a)).collect();
    assert_eq!(by_id["dup"].values, vec!["opt_b"]);
    assert_eq!(by_id["multi"].values, vec!["x", "z"]);
    assert_eq!(by_id["flag"].bool_value, Some(false));
    assert_eq!(by_id["secret"].values, vec!["top-secret-pw"]);
    assert_eq!(by_id["count"].values, vec!["-12"]);
    assert_eq!(by_id["ratio"].values, vec!["1.5e-2"]);
    let summary = redacted_summary(&req, &answers);
    assert!(!summary.contains("top-secret-pw"));
    assert!(summary.contains(i18n::text(i18n::Key::ChatUserInputSecretMasked)));
    assert!(summary.contains("Same Label"));
    assert!(summary.contains("-12"));
    assert!(summary.contains("1.5e-2"));
}

#[test]
fn anl_lnx_13_xvfb_state_machine_auto_approve_dual_pending_recovery_and_sidebar() {
    use anulus_core::{
        AccessMode, HostSessionEvent, ProtocolKind, ProtocolSessionOverview, Role, SessionOverview,
        agent::{
            AgentEvent, ApprovalDisposition, ApprovalId, ApprovalOption, ApprovalOptionKind,
            ApprovalRequest, ExitOutcome, PermissionMode, SessionControls, SessionState, TurnId,
            UserInputDisposition, UserInputFieldKind, UserInputId, UserInputOption,
            UserInputRequest,
        },
    };

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let worker = worker::Worker::new();
        let view = chat::ChatSessionView::new(
            &worker,
            "sess-uinput".into(),
            ws.clone(),
            ws.clone(),
            chat::ChatSessionCallbacks::noop(),
        );

        let make_overview = |state: SessionState, pending_approvals: Vec<u64>| SessionOverview {
            session_id: "sess-uinput".into(),
            label: None,
            title: None,
            brief_version: None,
            role: Role::L2Interactive,
            workspace: "studio".into(),
            cwd: ws.clone(),
            engine: "acp-mock".into(),
            model: Some("m1".into()),
            requested_model: None,
            job_id: None,
            task_id: None,
            governance_workspace: None,
            parent_session_id: None,
            parent_job_id: None,
            handoff_origin: None,
            batch_id: None,
            waiting_reply: false,
            protocol: ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state,
                pending_approvals,
                pending_inbox_count: 0,
                queued_user_turns: Vec::new(),
                permission_mode: PermissionMode::AutoApprove,
                access_mode: AccessMode::Write,
                permission_locked: false,
                can_switch_permission_live: true,
                controls: SessionControls::default(),
                active_turn: Some(1),
                capabilities: None,
                engine_session_id: None,
                exit: None,
            },
        };

        // Sidebar returns amber Input Needed state when AwaitingApproval has no pending approvals.
        let (sb_key, sb_class) =
            sidebar::session_state(&make_overview(SessionState::AwaitingApproval, Vec::new()));
        assert_eq!(sb_key, i18n::Key::ChatUserInputAwaitingLabel);
        assert_eq!(sb_class, "attention");
        let (ap_key, ap_class) =
            sidebar::session_state(&make_overview(SessionState::AwaitingApproval, vec![7]));
        assert_eq!(ap_key, i18n::Key::ApprovalLabel);
        assert_eq!(ap_class, "attention");

        // AutoApprove immunity: user input still renders and enters AwaitingApproval.
        view.sync_overview(&make_overview(SessionState::Ready, Vec::new()));
        assert_eq!(view.test_permission_mode(), PermissionMode::AutoApprove);
        view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnStarted {
            turn: TurnId(1),
        }));

        let mut choice = sample_user_input_field("color", UserInputFieldKind::SingleSelect, true);
        choice.allow_other = true;
        choice.options = vec![UserInputOption {
            value: "green".into(),
            label: "Green".into(),
            description: Some("Fresh".into()),
        }];
        let mut multi = sample_user_input_field("tags", UserInputFieldKind::MultiSelect, true);
        multi.min_items = Some(1);
        multi.max_items = Some(2);
        multi.options = vec![
            UserInputOption {
                value: "fast".into(),
                label: "Fast".into(),
                description: None,
            },
            UserInputOption {
                value: "clean".into(),
                label: "Clean".into(),
                description: None,
            },
        ];
        let flag = sample_user_input_field("flag", UserInputFieldKind::Boolean, true);
        let mut pw = sample_user_input_field("pw", UserInputFieldKind::Text, true);
        pw.is_secret = true;
        pw.default_values = vec!["must-not-prefill".into()];
        let req = UserInputRequest {
            id: UserInputId(11),
            turn: TurnId(1),
            item: None,
            title: Some("Preferences".into()),
            fields: vec![choice, multi, flag, pw],
        };
        view.apply_event(HostSessionEvent::Agent(AgentEvent::UserInputRequested(
            req.clone(),
        )));
        // Idempotent cold-mount replay does not duplicate or wipe the card.
        view.apply_pending_user_inputs(vec![req.clone()]);
        assert_eq!(view.test_pending_user_input_count(), 1);
        assert_eq!(view.test_session_state(), SessionState::AwaitingApproval);

        let card = view
            .turn_card(TurnId(1))
            .unwrap()
            .user_input_card(UserInputId(11))
            .unwrap();
        assert_eq!(card.field_entry_is_secret("pw"), Some(true));
        assert_eq!(card.field_entry_text("pw").as_deref(), Some(""));

        // Invalid submit keeps card pending with inline error and preserves draft for retry.
        assert!(card.click_other_option("color"));
        assert!(card.set_other_entry_text("color", "   "));
        card.submit_button().emit_clicked();
        assert!(!card.field_error_text("color").is_empty());
        assert!(!card.field_error_text("tags").is_empty());
        assert!(!card.field_error_text("flag").is_empty());
        assert!(!card.field_error_text("pw").is_empty());
        assert!(!card.is_submitting());

        assert!(card.set_other_entry_text("color", "amber"));
        assert!(card.click_multi_option("tags", 0));
        assert!(card.click_bool("flag", true));
        assert!(card.click_single_option("color", 0));
        let secret = "super-secret-value-13";
        assert!(card.set_field_entry_text("pw", secret));
        view.test_submit_user_input_error(UserInputId(11), "temporary error");
        assert_eq!(card.form_error_text(), "temporary error");
        assert_eq!(card.field_entry_text("pw").as_deref(), Some(secret));

        // Dual pending guard: approval + user input both pending.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalRequested(
            ApprovalRequest {
                id: ApprovalId(50),
                turn: TurnId(1),
                item: None,
                title: Some("Run tool".into()),
                options: vec![ApprovalOption {
                    kind: ApprovalOptionKind::RejectOnce,
                    label: "Deny".into(),
                }],
            },
        )));
        assert_eq!(view.test_session_state(), SessionState::AwaitingApproval);
        view.apply_event(HostSessionEvent::Agent(AgentEvent::ApprovalResolved {
            id: ApprovalId(50),
            disposition: ApprovalDisposition::Denied,
        }));
        // User input is still pending -> MUST remain AwaitingApproval.
        assert_eq!(view.test_session_state(), SessionState::AwaitingApproval);

        // Resolving user input wipes PasswordEntry + draft and transcript has zero secret plaintext.
        view.apply_event(HostSessionEvent::Agent(AgentEvent::UserInputResolved {
            id: UserInputId(11),
            disposition: UserInputDisposition::Submitted,
        }));
        assert_eq!(view.test_pending_user_input_count(), 0);
        assert_eq!(view.test_session_state(), SessionState::Running);
        assert!(card.is_resolved());
        assert_eq!(
            card.resolved_status_text(),
            i18n::text(i18n::Key::ChatUserInputSubmittedLabel)
        );
        assert!(card.draft_is_empty());
        assert_eq!(card.field_entry_text("pw").as_deref(), Some(""));
        assert!(!view.transcript_json_snapshot().contains(secret));

        // Exit cancels any still-pending user input and wipes its password entry.
        let mut pw2 = sample_user_input_field("pw2", UserInputFieldKind::Text, true);
        pw2.is_secret = true;
        view.apply_event(HostSessionEvent::Agent(AgentEvent::UserInputRequested(
            UserInputRequest {
                id: UserInputId(12),
                turn: TurnId(1),
                item: None,
                title: Some("Second".into()),
                fields: vec![pw2],
            },
        )));
        let card2 = view
            .turn_card(TurnId(1))
            .unwrap()
            .user_input_card(UserInputId(12))
            .unwrap();
        assert!(card2.set_field_entry_text("pw2", "wipe-on-exit"));
        view.apply_event(HostSessionEvent::Agent(AgentEvent::Exited(ExitOutcome {
            code: Some(0),
            signal: None,
            requested: true,
            group_reaped: true,
        })));
        assert!(card2.is_resolved());
        assert_eq!(card2.disposition(), Some(UserInputDisposition::Cancelled));
        assert_eq!(card2.field_entry_text("pw2").as_deref(), Some(""));
        assert_eq!(view.test_pending_user_input_count(), 0);
    });
}

#[test]
fn anl_lnx_13_e2e_dual_protocol_user_input_pure_sh() {
    use anulus_core::{
        HostSessionEvent, ProtocolPermissionMode, Role,
        agent::{AgentEvent, SessionState, TurnId, TurnStatus, UserInputDisposition},
        orchestrator::SessionRequest,
    };

    const ACP_SH: &str = r#"#!/bin/sh
prompt_id=""
while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
        *'"method":"initialize"'*)
            id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}\n' "$id"
            ;;
        *'"method":"session/new"'*)
            id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"acp-u1"}}\n' "$id"
            ;;
        *'"method":"session/prompt"'*)
            prompt_id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
            printf '{"jsonrpc":"2.0","id":901,"method":"elicitation/create","params":{"sessionId":"acp-u1","mode":"form","message":"Preferences","requestedSchema":{"type":"object","required":["q1","q2"],"properties":{"q1":{"type":"string","title":"Choose color","enum":["green","blue"],"enumNames":["Green","Blue"]},"q2":{"type":"string","title":"Passphrase","format":"password","default":"hidden-default"}}}}}\n'
            ;;
        *'"id":901'*)
            if [ -n "${MOCK_LOG:-}" ]; then
                printf '%s\n' "$line" >> "$MOCK_LOG"
            fi
            case "$line" in
                *'"action":"accept"'*)
                    q1=$(printf '%s\n' "$line" | sed -n 's/.*"q1":"\([^"]*\)".*/\1/p')
                    q2=$(printf '%s\n' "$line" | sed -n 's/.*"q2":"\([^"]*\)".*/\1/p')
                    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp-u1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ECHO %s %s"}}}}\n' "$q1" "$q2"
                    ;;
                *)
                    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp-u1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"DECLINED"}}}}\n'
                    ;;
            esac
            printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$prompt_id"
            ;;
    esac
done
"#;

    const CODEX_SH: &str = r#"#!/bin/sh
turn_id=0
while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
        *'"method":"initialize"'*)
            id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
            printf '{"id":%s,"result":{"userAgent":"codex-sh"}}\n' "$id"
            ;;
        *'"method":"thread/start"'*)
            id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
            printf '{"id":%s,"result":{"thread":{"id":"codex-u1"}}}\n' "$id"
            ;;
        *'"method":"turn/start"'*)
            id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
            turn_id=$((turn_id + 1))
            printf '{"id":%s,"result":{"turn":{"id":"t%s"}}}\n' "$id" "$turn_id"
            printf '{"method":"turn/started","params":{"threadId":"codex-u1","turn":{"id":"t%s"}}}\n' "$turn_id"
            printf '{"id":902,"method":"item/tool/requestUserInput","params":{"threadId":"codex-u1","turnId":"t%s","itemId":"ask1","questions":[{"id":"q1","header":"Color","question":"Choose color","options":[{"label":"Green","description":"A color"}],"isOther":true,"isSecret":false},{"id":"q2","header":"Passphrase","question":"Enter passphrase","options":null,"isOther":false,"isSecret":true}]}}\n' "$turn_id"
            ;;
        *'"id":902'*)
            if [ -n "${MOCK_LOG:-}" ]; then
                printf '%s\n' "$line" >> "$MOCK_LOG"
            fi
            case "$line" in
                *'"answers":{}'*)
                    printf '{"method":"item/agentMessage/delta","params":{"threadId":"codex-u1","turnId":"t%s","itemId":"msg1","delta":"DECLINED"}}\n' "$turn_id"
                    ;;
                *)
                    q1=$(printf '%s\n' "$line" | sed -n 's/.*"q1":{"answers":\["\([^"]*\)"\]}.*/\1/p')
                    q2=$(printf '%s\n' "$line" | sed -n 's/.*"q2":{"answers":\["\([^"]*\)"\]}.*/\1/p')
                    printf '{"method":"item/agentMessage/delta","params":{"threadId":"codex-u1","turnId":"t%s","itemId":"msg1","delta":"ECHO %s %s"}}\n' "$turn_id" "$q1" "$q2"
                    ;;
            esac
            printf '{"method":"turn/completed","params":{"threadId":"codex-u1","turn":{"id":"t%s","status":"completed"}}}\n' "$turn_id"
            ;;
    esac
done
"#;

    run_on_test_gtk(|| {
        install_test_css_once();
        for (engine_name, protocol, script_body, expected_choice) in [
            ("acp-sh", "acp", ACP_SH, "blue"),
            ("codex-sh", "codex", CODEX_SH, "Green"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().join("home");
            let root_dir = temp.path().join("root");
            let runs = root_dir.join("runs");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(&runs).unwrap();
            let mock_script = temp.path().join(format!("{engine_name}.sh"));
            let mock_log = temp.path().join(format!("{engine_name}.log"));
            std::fs::write(&mock_script, script_body).unwrap();
            let config_path = temp.path().join("config.toml");
            let config = format!(
                r#"
[level1]
id = "daily"
path = "{}"

[engines.{engine_name}]
program = "/bin/sh"
protocol = "{protocol}"
protocol_args = ["{}"]

[engines.{engine_name}.protocol_env]
MOCK_LOG = "{}"

[profiles]
general = [{{ engine = "{engine_name}" }}]
"#,
                root_dir.display(),
                mock_script.display(),
                mock_log.display(),
            );
            std::fs::write(&config_path, config).unwrap();
            let cfg = anulus_core::Config::load(&config_path, &home).unwrap();
            let options = anulus_core::orchestrator::HostOptions::new(
                "test-host",
                temp.path().join("anulus-cli"),
                temp.path().join("skills"),
            );
            let host = std::sync::Arc::new(anulus_core::AnulusHost::new(cfg, options).unwrap());
            let worker = worker::Worker::new();
            let seed_host = host.clone();
            let seed_cfg = config_path.clone();
            worker.post(move |state| {
                state.host = Some(seed_host);
                state.config_path = seed_cfg;
            });

            let mut req = SessionRequest::new(Role::L1, "daily", "general");
            req.permission_mode = Some(ProtocolPermissionMode::AutoApprove);
            let session_id = host.open_session(req).unwrap();
            let (_, rx) = host.subscribe_session_events(&session_id).unwrap();

            let view = chat::ChatSessionView::new(
                &worker,
                session_id.clone(),
                root_dir.clone(),
                home.clone(),
                chat::ChatSessionCallbacks::noop(),
            );
            // Wait for Ready, then submit turn 1 (submit flow).
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                while let Ok(ev) = rx.try_recv() {
                    view.apply_event(ev);
                }
                pump_gtk_for(std::time::Duration::from_millis(20));
                if view.test_session_state() == SessionState::Ready {
                    break;
                }
            }
            assert_eq!(
                view.test_session_state(),
                SessionState::Ready,
                "{engine_name}"
            );
            host.submit_turn(&session_id, "ask".into()).unwrap();

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut req_id = None;
            while std::time::Instant::now() < deadline {
                while let Ok(ev) = rx.try_recv() {
                    if let HostSessionEvent::Agent(AgentEvent::UserInputRequested(r)) = &ev {
                        req_id = Some(r.id);
                    }
                    view.apply_event(ev);
                }
                pump_gtk_for(std::time::Duration::from_millis(20));
                if req_id.is_some() && view.test_pending_user_input_count() == 1 {
                    break;
                }
            }
            let req_id = req_id.expect("user input requested");
            assert_eq!(view.test_session_state(), SessionState::AwaitingApproval);

            let card = view
                .turn_card(TurnId(1))
                .unwrap()
                .user_input_card(req_id)
                .unwrap();
            assert_eq!(card.field_entry_is_secret("q2"), Some(true));
            assert_eq!(card.field_entry_text("q2").as_deref(), Some(""));
            let choice_index = if engine_name == "acp-sh" { 1 } else { 0 };
            assert!(card.click_single_option("q1", choice_index));
            let secret = format!("sh-secret-{engine_name}-99");
            assert!(card.set_field_entry_text("q2", &secret));
            card.submit_button().emit_clicked();

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut streamed = String::new();
            let mut resolved = false;
            let mut finished = false;
            while std::time::Instant::now() < deadline {
                while let Ok(ev) = rx.try_recv() {
                    match &ev {
                        HostSessionEvent::Agent(AgentEvent::TextDelta { text, .. }) => {
                            streamed.push_str(text);
                        }
                        HostSessionEvent::Agent(AgentEvent::UserInputResolved {
                            disposition,
                            ..
                        }) => {
                            assert_eq!(*disposition, UserInputDisposition::Submitted);
                            resolved = true;
                        }
                        HostSessionEvent::Agent(AgentEvent::TurnFinished { status, .. }) => {
                            assert_eq!(*status, TurnStatus::Completed);
                            finished = true;
                        }
                        _ => {}
                    }
                    view.apply_event(ev);
                }
                pump_gtk_for(std::time::Duration::from_millis(20));
                if resolved && finished {
                    break;
                }
            }
            assert!(
                resolved && finished,
                "{engine_name}: resolved={resolved} finished={finished}"
            );
            assert!(
                streamed.contains(expected_choice),
                "{engine_name}: {streamed}"
            );
            assert!(streamed.contains("[redacted]"), "{engine_name}: {streamed}");
            assert!(
                !streamed.contains(&secret),
                "{engine_name}: leaked secret in {streamed}"
            );
            assert!(card.is_resolved());
            assert!(
                card.resolved_summary_text()
                    .contains(i18n::text(i18n::Key::ChatUserInputSecretMasked))
            );
            assert!(!card.resolved_summary_text().contains(&secret));
            assert!(!view.transcript_json_snapshot().contains(&secret));
            let log_text = std::fs::read_to_string(&mock_log).unwrap();
            assert!(
                log_text.contains(expected_choice),
                "{engine_name}: {log_text}"
            );
            assert!(log_text.contains(&secret), "{engine_name}: {log_text}");

            // Turn 2: skip flow returns Decline and finishes turn cleanly.
            host.submit_turn(&session_id, "ask again".into()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut req_id_2 = None;
            while std::time::Instant::now() < deadline {
                while let Ok(ev) = rx.try_recv() {
                    if let HostSessionEvent::Agent(AgentEvent::UserInputRequested(r)) = &ev {
                        req_id_2 = Some(r.id);
                    }
                    view.apply_event(ev);
                }
                pump_gtk_for(std::time::Duration::from_millis(20));
                if req_id_2.is_some() && view.test_pending_user_input_count() == 1 {
                    break;
                }
            }
            let req_id_2 = req_id_2.expect("second user input requested");
            let card2 = view
                .turn_card(TurnId(2))
                .unwrap()
                .user_input_card(req_id_2)
                .unwrap();
            card2.skip_button().emit_clicked();

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut declined = false;
            let mut finished2 = false;
            let mut streamed2 = String::new();
            while std::time::Instant::now() < deadline {
                while let Ok(ev) = rx.try_recv() {
                    match &ev {
                        HostSessionEvent::Agent(AgentEvent::TextDelta { text, .. }) => {
                            streamed2.push_str(text);
                        }
                        HostSessionEvent::Agent(AgentEvent::UserInputResolved {
                            disposition,
                            ..
                        }) => {
                            assert_eq!(*disposition, UserInputDisposition::Declined);
                            declined = true;
                        }
                        HostSessionEvent::Agent(AgentEvent::TurnFinished { status, .. }) => {
                            assert_eq!(*status, TurnStatus::Completed);
                            finished2 = true;
                        }
                        _ => {}
                    }
                    view.apply_event(ev);
                }
                pump_gtk_for(std::time::Duration::from_millis(20));
                if declined && finished2 {
                    break;
                }
            }
            assert!(
                declined && finished2,
                "{engine_name}: declined={declined} finished2={finished2}"
            );
            assert!(streamed2.contains("DECLINED"), "{engine_name}: {streamed2}");
            assert_eq!(card2.disposition(), Some(UserInputDisposition::Declined));

            view.teardown();
            let _ = host.kill_session(&session_id);
        }
    });
}

#[test]
fn anl_lnx_14_runs_pagination_load_more_scroll_reset_and_expand_preserves_limit() {
    use anulus_core::ledger::Timestamp;
    use gtk4::prelude::*;
    use stats::{RUNS_PAGE_SIZE, StatsSection, StatsTestHandle};
    use stats_analytics::StatsRunStatusFilter;
    use std::fs;

    run_on_test_gtk(|| {
        install_test_css_once();
        let saved_locale = i18n::current_locale();
        i18n::set_locale(i18n::Locale::ZhHans);

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        fs::create_dir_all(home.join("root/runs")).unwrap();

        let total_runs = 1_000usize;
        let mut lines = String::with_capacity(total_runs * 220);
        for i in 0..total_runs {
            let day = 1 + (i / 100);
            let hour = (i / 4) % 24;
            let min = i % 60;
            let event = if i % 5 == 0 {
                "verify_rework"
            } else {
                "delivered"
            };
            let secret_note = if i == 0 {
                " summary with sk-supersecret1234567890"
            } else {
                ""
            };
            let rec = serde_json::json!({
                "ts": format!("2026-12-{day:02}T{hour:02}:{min:02}:00Z"),
                "event_id": format!("ev-page-{i:04}"),
                "host": if i % 2 == 0 { "ws-a" } else { "ws-b" },
                "task_id": if i == 42 { "NEEDLE-TASK".to_owned() } else { format!("TASK-{i:04}") },
                "job_id": format!("job-page-{i:04}"),
                "brief_version": "v1",
                "event": event,
                "role": "L3",
                "engine": "eng-a",
                "model": "model-a",
                "model_family": "alpha",
                "profile": "code",
                "duration_sec": 12,
                "usage": {"input_tokens": 100, "output_tokens": 50},
                "summary": format!("row {i}{secret_note}")
            });
            lines.push_str(&rec.to_string());
            lines.push('\n');
        }
        fs::write(home.join("root/runs/all.jsonl"), lines).unwrap();

        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "home/root"

[engines.eng-a]
program = "/bin/sh"
protocol = "acp"

[profiles]
general = [{ engine = "eng-a" }]
"#,
        )
        .unwrap();

        let worker = worker::Worker::new();
        let started = Rc::new(std::cell::Cell::new(false));
        let cfg_clone = config_path.clone();
        let home_clone = home.clone();
        worker.call::<worker::Outcome<worker::Choices>>(
            move |state| state.start(cfg_clone, &home_clone),
            {
                let started = started.clone();
                move |res| {
                    res.expect("start host");
                    started.set(true);
                }
            },
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(16));
            started.get()
        });

        let now_secs = Timestamp::parse_from_rfc3339("2026-12-21T00:00:00Z")
            .unwrap()
            .timestamp();
        let handle = StatsTestHandle::open_with_options(
            worker,
            vec!["daily".into()],
            StatsSection::Runs,
            now_secs,
            Some(glib::TimeZone::utc()),
            |_| {},
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            handle
                .controller()
                .is_some_and(|c| !c.is_loading() && c.current_report().is_some())
        });
        let ctrl = handle.controller().unwrap();
        let win = handle.window().unwrap();
        win.set_default_size(960, 640);
        win.present();
        pump_gtk_for(std::time::Duration::from_millis(60));

        assert_eq!(RUNS_PAGE_SIZE, 80);
        assert_eq!(ctrl.filtered_runs_count(), 1_000);
        assert_eq!(ctrl.rendered_runs_count(), 80);
        assert!(
            ctrl.runs_count_badge_text().contains("1,000"),
            "badge should show full count, got {}",
            ctrl.runs_count_badge_text()
        );
        let load_more_btn = ctrl
            .runs_load_more_button()
            .expect("expected load-more button");
        assert!(
            load_more_btn.label().unwrap_or_default().contains("920"),
            "expected remaining 920, got {:?}",
            load_more_btn.label()
        );
        let inner_before = ctrl.runs_inner_box().expect("expected runs inner box");

        // Click load-more: appends page 2 in place without rebuilding the inner box.
        load_more_btn.emit_clicked();
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert_eq!(ctrl.rendered_runs_count(), 160);
        assert_eq!(
            ctrl.runs_inner_box().as_ref(),
            Some(&inner_before),
            "load-more must append incrementally without rebuilding table"
        );
        assert!(
            ctrl.runs_load_more_button()
                .and_then(|b| b.label())
                .unwrap_or_default()
                .contains("840")
        );

        // Scroll near bottom: triggers automatic incremental append.
        let adj = ctrl.runs_scroller().vadjustment();
        let max_scroll = (adj.upper() - adj.page_size()).max(adj.lower());
        assert!(max_scroll > 0.0, "expected scrollable runs viewport");
        adj.set_value(max_scroll);
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert_eq!(ctrl.rendered_runs_count(), 240);
        assert_eq!(
            ctrl.runs_inner_box().as_ref(),
            Some(&inner_before),
            "scroll autoload must append incrementally"
        );

        // Expanding a row preserves the loaded row count and redacts secrets.
        ctrl.toggle_run_expanded("ev-page-0000");
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert_eq!(ctrl.rendered_runs_count(), 240);
        let mut labels = Vec::new();
        collect_labels_in_widget(ctrl.page_widget().upcast_ref(), &mut labels);
        let combined = labels
            .iter()
            .map(|l| l.text().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !combined.contains("sk-supersecret1234567890"),
            "expanded summary must redact credentials"
        );

        // Changing status filter resets visible limit back to RUNS_PAGE_SIZE.
        ctrl.set_runs_status_filter(StatsRunStatusFilter::Rework);
        pump_gtk_for(std::time::Duration::from_millis(30));
        assert_eq!(ctrl.filtered_runs_count(), 200);
        assert_eq!(ctrl.rendered_runs_count(), 80);

        // Search narrowing below one page hides the load-more button.
        ctrl.set_runs_status_filter(StatsRunStatusFilter::All);
        ctrl.set_runs_search_text("NEEDLE-TASK");
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            ctrl.filtered_runs_count() == 1
        });
        assert_eq!(ctrl.filtered_runs_count(), 1);
        assert_eq!(ctrl.rendered_runs_count(), 1);
        assert!(ctrl.runs_load_more_button().is_none());

        // Clearing search restores full count and initial page; loading more then switching
        // sections resets back to RUNS_PAGE_SIZE.
        ctrl.set_runs_search_text("");
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            ctrl.filtered_runs_count() == 1_000
        });
        assert_eq!(ctrl.rendered_runs_count(), 80);
        ctrl.runs_load_more_button().unwrap().emit_clicked();
        pump_gtk_for(std::time::Duration::from_millis(20));
        assert_eq!(ctrl.rendered_runs_count(), 160);
        ctrl.select_section(StatsSection::Overview);
        pump_gtk_for(std::time::Duration::from_millis(20));
        ctrl.select_section(StatsSection::Runs);
        pump_gtk_for(std::time::Duration::from_millis(20));
        assert_eq!(ctrl.rendered_runs_count(), 80);

        // Verify English load-more text.
        i18n::set_locale(i18n::Locale::En);
        ctrl.set_runs_status_filter(StatsRunStatusFilter::Rework);
        pump_gtk_for(std::time::Duration::from_millis(20));
        let en_label = ctrl
            .runs_load_more_button()
            .and_then(|b| b.label())
            .unwrap_or_default();
        assert_eq!(en_label, "Load More (120 remaining)");

        win.close();
        pump_gtk_for(std::time::Duration::from_millis(20));
        i18n::set_locale(saved_locale);
    });
}

#[test]
fn anl_lnx_14_window_shortcut_mapping_pure() {
    use gtk4::gdk;
    use window::{WindowShortcut, window_shortcut};

    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let ctrl_alt = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
    let ctrl_shift = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK;
    let ctrl_super = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SUPER_MASK;

    assert_eq!(
        window_shortcut(gdk::Key::comma, ctrl),
        Some(WindowShortcut::OpenSettings)
    );
    assert_eq!(
        window_shortcut(gdk::Key::s, ctrl),
        Some(WindowShortcut::SaveFile)
    );
    assert_eq!(
        window_shortcut(gdk::Key::S, ctrl),
        Some(WindowShortcut::SaveFile)
    );
    assert_eq!(
        window_shortcut(gdk::Key::r, ctrl),
        Some(WindowShortcut::ReloadConfig)
    );
    assert_eq!(
        window_shortcut(gdk::Key::s, ctrl_alt),
        Some(WindowShortcut::ToggleLeftSidebar)
    );
    assert_eq!(
        window_shortcut(gdk::Key::S, ctrl_alt),
        Some(WindowShortcut::ToggleLeftSidebar)
    );
    assert_eq!(
        window_shortcut(gdk::Key::i, ctrl_alt),
        Some(WindowShortcut::ToggleRightSidebar)
    );
    assert_eq!(
        window_shortcut(gdk::Key::I, ctrl_alt),
        Some(WindowShortcut::ToggleRightSidebar)
    );

    // Non-matching modifiers and existing shortcuts must stay unshadowed.
    assert_eq!(
        window_shortcut(gdk::Key::comma, gdk::ModifierType::empty()),
        None
    );
    assert_eq!(window_shortcut(gdk::Key::s, ctrl_shift), None);
    assert_eq!(window_shortcut(gdk::Key::s, ctrl_super), None);
    assert_eq!(window_shortcut(gdk::Key::i, ctrl), None);
    assert_eq!(window_shortcut(gdk::Key::comma, ctrl_alt), None);
    assert_eq!(window_shortcut(gdk::Key::q, ctrl), None);
    assert_eq!(window_shortcut(gdk::Key::_1, ctrl_alt), None);
    assert_eq!(
        stats::shortcut_section(gdk::Key::_1, ctrl_alt),
        Some(stats::StatsSection::Overview)
    );
}

#[test]
fn anl_lnx_14_xvfb_window_shortcuts_and_dialog_guard() {
    use gtk4::gdk;
    use libadwaita::prelude::*;
    use std::fs;

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let ws_dir = root.join("workspace");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();
        let note_path = ws_dir.join("note.txt");
        fs::write(&note_path, "initial").unwrap();
        let config_path = root.join("config.toml");
        fs::write(
            &config_path,
            format!(
                r#"
[level1]
id = "daily"
path = "{}"

[engines.eng-a]
program = "/bin/sh"
protocol = "acp"

[profiles]
general = [{{ engine = "eng-a" }}]
"#,
                ws_dir.display()
            ),
        )
        .unwrap();

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestShortcuts14")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path,
                home,
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });

        let ctrl = gdk::ModifierType::CONTROL_MASK;
        let ctrl_alt = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;

        // Toggle left & right sidebars via Ctrl+Alt+S / Ctrl+Alt+I.
        let left_initial = window.test_left_sidebar_visible();
        assert_eq!(
            window.test_dispatch_shortcut(gdk::Key::s, ctrl_alt),
            glib::Propagation::Stop
        );
        assert_eq!(window.test_left_sidebar_visible(), !left_initial);
        assert_eq!(
            window.test_dispatch_shortcut(gdk::Key::s, ctrl_alt),
            glib::Propagation::Stop
        );
        assert_eq!(window.test_left_sidebar_visible(), left_initial);

        let right_initial = window.test_right_sidebar_visible();
        assert_eq!(
            window.test_dispatch_shortcut(gdk::Key::i, ctrl_alt),
            glib::Propagation::Stop
        );
        assert_eq!(window.test_right_sidebar_visible(), !right_initial);
        assert_eq!(
            window.test_dispatch_shortcut(gdk::Key::i, ctrl_alt),
            glib::Propagation::Stop
        );
        assert_eq!(window.test_right_sidebar_visible(), right_initial);

        // Ctrl+S is a safe no-op when clean/no file loaded.
        assert_eq!(
            window.test_dispatch_shortcut(gdk::Key::s, ctrl),
            glib::Propagation::Stop
        );
        pump_gtk_for(std::time::Duration::from_millis(30));

        // Open file, edit buffer, press Ctrl+S -> saved to disk.
        let editor = window.test_editor();
        editor.open(location::Location {
            path: note_path.clone(),
            line: None,
            col: None,
        });
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            editor.test_document_path().as_deref() == Some(note_path.as_path())
        });
        editor.test_set_buffer_text("updated-via-shortcut");
        assert!(editor.test_is_dirty());
        assert_eq!(
            window.test_dispatch_shortcut(gdk::Key::s, ctrl),
            glib::Propagation::Stop
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            !editor.test_is_dirty()
        });
        assert_eq!(
            fs::read_to_string(&note_path).unwrap(),
            "updated-via-shortcut"
        );

        // Modal dialog blocks shortcuts from leaking through.
        let alert_dlg = libadwaita::AlertDialog::new(Some("Hold"), Some("Modal active"));
        alert_dlg.add_response("close", "Close");
        alert_dlg.present(Some(&window.widget));
        pump_gtk_for(std::time::Duration::from_millis(40));
        assert!(window.widget.visible_dialog().is_some());
        assert_eq!(
            window.test_dispatch_shortcut(gdk::Key::s, ctrl_alt),
            glib::Propagation::Proceed
        );
        assert_eq!(window.test_left_sidebar_visible(), left_initial);
        assert_eq!(
            window.test_dispatch_shortcut(gdk::Key::comma, ctrl),
            glib::Propagation::Proceed
        );
        assert!(!window.test_settings_window_visible());
        alert_dlg.force_close();
        pump_gtk_for(std::time::Duration::from_millis(40));

        // Ctrl+, opens settings once modal dialog is closed.
        assert_eq!(
            window.test_dispatch_shortcut(gdk::Key::comma, ctrl),
            glib::Propagation::Stop
        );
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(25));
            window.test_settings_window_visible()
        });

        window.close_settings_window();
        window.widget.destroy();
        pump_gtk_for(std::time::Duration::from_millis(20));
    });
}

#[test]
fn anl_lnx_14_xvfb_exclusive_readonly_selection() {
    use gtk4::prelude::*;

    run_on_test_gtk(|| {
        let win1 = gtk4::Window::builder()
            .default_width(360)
            .default_height(200)
            .build();
        let bx1 = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let label_a = gtk4::Label::new(Some("Alpha selectable paragraph"));
        let label_b = gtk4::Label::new(Some("Beta selectable paragraph"));
        selection::enable_exclusive_selection(&label_a);
        selection::enable_exclusive_selection(&label_b);
        bx1.append(&label_a);
        bx1.append(&label_b);
        win1.set_child(Some(&bx1));
        win1.present();

        let win2 = gtk4::Window::builder()
            .default_width(360)
            .default_height(200)
            .build();
        let label_c = gtk4::Label::new(Some("Gamma in second window"));
        selection::enable_exclusive_selection(&label_c);
        win2.set_child(Some(&label_c));
        win2.present();
        pump_gtk_for(std::time::Duration::from_millis(40));

        let win1_root = label_a.root().expect("win1 root");
        let win2_root = label_c.root().expect("win2 root");
        let win1_obj: glib::Object = win1_root.clone().upcast();
        let win2_obj: glib::Object = win2_root.clone().upcast();
        assert_ne!(win1_obj, win2_obj);

        let has_selection = |label: &gtk4::Label| {
            label
                .selection_bounds()
                .is_some_and(|(start, end)| start != end)
        };

        // 1. Same-window mutual exclusion within win1.
        label_a.select_region(0, 5);
        pump_gtk_for(std::time::Duration::from_millis(15));
        assert_eq!(label_a.selection_bounds(), Some((0, 5)));
        assert_eq!(
            selection::active_label_for_root(&win1_root),
            Some(label_a.clone())
        );

        label_b.select_region(0, 5);
        pump_gtk_for(std::time::Duration::from_millis(15));
        assert!(
            !has_selection(&label_a),
            "label A selection should be cleared when label B is selected in the same window"
        );
        assert_eq!(label_b.selection_bounds(), Some((0, 5)));
        assert_eq!(
            selection::active_label_for_root(&win1_root),
            Some(label_b.clone())
        );

        // 2. Cross-window per-Root isolation:
        // On X11/Xvfb, GTK4's display-wide PRIMARY clipboard clears visual highlights
        // across windows on its own; verify our coordinator never clears or overwrites win1.
        label_c.select_region(0, 5);
        pump_gtk_for(std::time::Duration::from_millis(15));
        assert_eq!(
            selection::active_label_for_root(&win1_root),
            Some(label_b.clone())
        );
        assert_eq!(
            selection::active_label_for_root(&win2_root),
            Some(label_c.clone())
        );
        assert_eq!(
            selection::register_active_for_root(&win1_obj, &label_a),
            Some(label_b.clone()),
            "same-root switch must return previous active label"
        );
        assert_eq!(
            selection::register_active_for_root(&win2_obj, &label_c),
            None,
            "cross-root registration must not clear another root's label"
        );
        assert_eq!(
            selection::active_label_for_root(&win1_root),
            Some(label_a.clone())
        );

        // 3. Destroying win2 and triggering another selection prunes stale weak references.
        let count_before_destroy = selection::tracked_root_count();
        assert!(count_before_destroy >= 2);
        drop(label_c);
        drop(win2_obj);
        drop(win2_root);
        win2.destroy();
        drop(win2);
        pump_gtk_for(std::time::Duration::from_millis(20));

        label_b.select_region(0, 5);
        pump_gtk_for(std::time::Duration::from_millis(15));
        assert_eq!(
            selection::active_label_for_root(&win1_root),
            Some(label_b.clone())
        );
        assert!(
            selection::tracked_root_count() < count_before_destroy,
            "stale weak ref for destroyed window should be pruned"
        );

        win1.destroy();
        pump_gtk_for(std::time::Duration::from_millis(15));
    });
}

#[test]
fn anl_lnx_14_xvfb_long_user_input_card_scroll_and_short_card_sticky() {
    use anulus_core::{
        HostSessionEvent,
        agent::{
            AgentEvent, ItemId, TurnId, UserInputDisposition, UserInputFieldKind, UserInputId,
            UserInputRequest,
        },
    };
    use gtk4::prelude::*;

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let long_fields = || -> Vec<anulus_core::agent::UserInputField> {
            (0..8)
                .map(|idx| {
                    let mut f =
                        sample_user_input_field(&format!("q{idx}"), UserInputFieldKind::Text, true);
                    f.label = format!("Question {idx}: detailed configuration value");
                    f.description = Some(
                        "Provide detailed instructions so this prompt card exceeds viewport height."
                            .into(),
                    );
                    f
                })
                .collect()
        };

        let anchored_top_metrics =
            |view: &Rc<chat::ChatSessionView>, card: &gtk4::Widget| -> Option<(f64, f64, f64)> {
                let bounds = card.compute_bounds(view.test_feed())?;
                let card_y = f64::from(bounds.y());
                let card_h = f64::from(bounds.height());
                let adj = view.test_scroll().vadjustment();
                let max_scroll = (adj.upper() - adj.page_size()).max(adj.lower());
                (card.is_mapped()
                    && card_h > adj.page_size()
                    && adj.value() <= card_y + 2.0
                    && adj.value() + 20.0 < max_scroll)
                    .then_some((card_y, card_h, max_scroll))
            };

        let wait_anchored_top = |view: &Rc<chat::ChatSessionView>, card: &gtk4::Widget| {
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(16));
                anchored_top_metrics(view, card).is_some()
            });
        };

        let assert_anchored_head = |view: &Rc<chat::ChatSessionView>,
                                    card: &gtk4::Widget,
                                    label: &str| {
            let bounds = card
                .compute_bounds(view.test_feed())
                .unwrap_or_else(|| panic!("{label}: card must have bounds"));
            let card_y = f64::from(bounds.y());
            let card_h = f64::from(bounds.height());
            let adj = view.test_scroll().vadjustment();
            let max_scroll = (adj.upper() - adj.page_size()).max(adj.lower());
            assert!(card.is_mapped(), "{label}: card must be mapped");
            assert!(
                card_h > adj.page_size(),
                "{label}: expected tall card ({card_h}) to exceed viewport ({})",
                adj.page_size()
            );
            assert!(
                adj.value() <= card_y + 2.0,
                "{label}: card top ({card_y}) must stay visible in viewport (scroll val={})",
                adj.value()
            );
            assert!(
                adj.value() + 20.0 < max_scroll,
                "{label}: tall card must not scroll all the way to bottom (val={} max={max_scroll})",
                adj.value()
            );
        };

        let build_cold_view = |session_id: &str,
                               req_id: UserInputId,
                               item_base: u64,
                               below_text: bool|
         -> (Rc<chat::ChatSessionView>, gtk4::Window) {
            let worker = worker::Worker::new();
            let view = chat::ChatSessionView::new(
                &worker,
                session_id.into(),
                ws.clone(),
                ws.clone(),
                chat::ChatSessionCallbacks::noop(),
            );
            let win = gtk4::Window::builder()
                .default_width(480)
                .default_height(260)
                .child(&view.widget)
                .build();
            assert!(
                !win.is_mapped(),
                "{session_id}: cold mount must start unmapped"
            );
            view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnStarted {
                turn: TurnId(1),
            }));
            for i in 0..8 {
                view.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
                    turn: TurnId(1),
                    item: ItemId(item_base + i),
                    text: format!("Cold history line {i} filling the viewport.\n\n"),
                }));
            }
            view.apply_event(HostSessionEvent::Agent(AgentEvent::UserInputRequested(
                UserInputRequest {
                    id: req_id,
                    turn: TurnId(1),
                    item: None,
                    title: Some("Tall Multi-Question Form".into()),
                    fields: long_fields(),
                },
            )));
            if below_text {
                let mut text = String::new();
                for i in 0..12 {
                    text.push_str(&format!(
                            "Follow-up paragraph {i} below the prompt card with enough content to keep the viewport scrollable.\n\n"
                        ));
                }
                view.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
                    turn: TurnId(1),
                    item: ItemId(item_base + 100),
                    text,
                }));
            }
            (view, win)
        };

        // Part 1: Short UserInputCard stays sticky at bottom.
        {
            let worker = worker::Worker::new();
            let view = chat::ChatSessionView::new(
                &worker,
                "sess-short-uinput".into(),
                ws.clone(),
                ws.clone(),
                chat::ChatSessionCallbacks::noop(),
            );
            let win = gtk4::Window::builder()
                .default_width(480)
                .default_height(520)
                .child(&view.widget)
                .build();
            win.present();
            view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnStarted {
                turn: TurnId(1),
            }));
            for i in 0..8 {
                view.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
                    turn: TurnId(1),
                    item: ItemId(i + 1),
                    text: format!("Prior paragraph {i} with enough content to scroll.\n\n"),
                }));
            }
            let short_req_id = UserInputId(10);
            view.apply_event(HostSessionEvent::Agent(AgentEvent::UserInputRequested(
                UserInputRequest {
                    id: short_req_id,
                    turn: TurnId(1),
                    item: None,
                    title: Some("Short Question".into()),
                    fields: vec![sample_user_input_field(
                        "confirm",
                        UserInputFieldKind::Text,
                        true,
                    )],
                },
            )));
            let short_card = view
                .turn_card(TurnId(1))
                .unwrap()
                .user_input_widget(short_req_id)
                .unwrap();
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(16));
                let adj = view.test_scroll().vadjustment();
                let max_scroll = (adj.upper() - adj.page_size()).max(adj.lower());
                view.turn_card(TurnId(1))
                    .and_then(|turn| turn.surface())
                    .is_some()
                    && view.test_feed().is_mapped()
                    && short_card.is_mapped()
                    && short_card
                        .compute_bounds(view.test_feed())
                        .is_some_and(|bounds| bounds.height() > 0.0)
                    && adj.page_size() > 0.0
                    && adj.upper() > adj.page_size()
                    && max_scroll - adj.value() <= 32.0
            });
            let adj = view.test_scroll().vadjustment();
            let max_scroll = (adj.upper() - adj.page_size()).max(adj.lower());
            let card_h = f64::from(
                short_card
                    .compute_bounds(view.test_feed())
                    .unwrap()
                    .height(),
            );
            assert!(
                card_h < adj.page_size(),
                "short card ({card_h}) must fit inside viewport ({})",
                adj.page_size()
            );
            assert!(
                max_scroll - adj.value() <= 32.0,
                "short card should remain sticky at bottom: val={} max={max_scroll}",
                adj.value()
            );
            view.teardown();
            win.destroy();
            pump_gtk_for(std::time::Duration::from_millis(20));
        }

        // Part 2: Tall UserInputCard anchors near the card head so title/first field stay visible.
        {
            let worker = worker::Worker::new();
            let view = chat::ChatSessionView::new(
                &worker,
                "sess-tall-uinput".into(),
                ws.clone(),
                ws.clone(),
                chat::ChatSessionCallbacks::noop(),
            );
            let win = gtk4::Window::builder()
                .default_width(480)
                .default_height(260)
                .child(&view.widget)
                .build();
            win.present();
            view.apply_event(HostSessionEvent::Agent(AgentEvent::TurnStarted {
                turn: TurnId(1),
            }));
            for i in 0..8 {
                view.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
                    turn: TurnId(1),
                    item: ItemId(100 + i),
                    text: format!("History line {i} filling the viewport before prompt.\n\n"),
                }));
            }
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(16));
                let adj = view.test_scroll().vadjustment();
                view.test_feed().is_mapped()
                    && adj.page_size() > 0.0
                    && adj.upper() > adj.page_size()
            });

            let req_id = UserInputId(11);
            view.apply_event(HostSessionEvent::Agent(AgentEvent::UserInputRequested(
                UserInputRequest {
                    id: req_id,
                    turn: TurnId(1),
                    item: None,
                    title: Some("Tall Multi-Question Form".into()),
                    fields: long_fields(),
                },
            )));
            let card_widget = view
                .turn_card(TurnId(1))
                .unwrap()
                .user_input_widget(req_id)
                .unwrap();
            wait_anchored_top(&view, &card_widget);
            pump_gtk_for(std::time::Duration::from_millis(80));
            assert_anchored_head(&view, &card_widget, "part 2 tall card");
            view.teardown();
            win.destroy();
            pump_gtk_for(std::time::Duration::from_millis(20));
        }

        // Part 3a: Cold-mounted unmapped long card anchors to card head, then manual scroll releases it.
        {
            let req_id = UserInputId(21);
            let (view, win) = build_cold_view("sess-cold-manual", req_id, 300, false);
            win.present();
            view.composer().input_view.grab_focus();
            let card_widget = view
                .turn_card(TurnId(1))
                .unwrap()
                .user_input_widget(req_id)
                .unwrap();
            wait_anchored_top(&view, &card_widget);
            pump_gtk_for(std::time::Duration::from_millis(400));
            assert_anchored_head(&view, &card_widget, "part 3a cold mounted card");

            let adj = view.test_scroll().vadjustment();
            let max_scroll = (adj.upper() - adj.page_size()).max(adj.lower());
            let card_y = f64::from(card_widget.compute_bounds(view.test_feed()).unwrap().y());
            let manual_target = (card_y + 10.0).min(max_scroll);
            assert!(
                manual_target > card_y + 4.0,
                "test needs room below anchored card top (card_y={card_y} max={max_scroll})"
            );
            adj.set_value(manual_target);
            pump_gtk_for(std::time::Duration::from_millis(40));
            assert!(
                !view.test_has_pending_user_input_anchor(),
                "manual downward scroll must clear the pending user-input anchor"
            );
            assert!(
                adj.value() > card_y + 4.0,
                "manual downward scroll must clear user-input anchor: val={} card_y={card_y}",
                adj.value()
            );
            view.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
                turn: TurnId(1),
                item: ItemId(390),
                text: "Extra paragraph after manual scroll must not re-anchor the card head.\n\n"
                    .into(),
            }));
            pump_gtk_for(std::time::Duration::from_millis(80));
            let max_scroll_after = (adj.upper() - adj.page_size()).max(adj.lower());
            assert!(
                (adj.value() - manual_target).abs() <= 2.0,
                "manual scroll released anchor but later layout moved the viewport: val={} manual={manual_target}",
                adj.value()
            );
            assert!(
                adj.value() + 20.0 < max_scroll_after,
                "manual scroll released anchor but later layout jumped to bottom: val={} max={max_scroll_after}",
                adj.value()
            );
            view.teardown();
            win.destroy();
            pump_gtk_for(std::time::Duration::from_millis(20));
        }

        // Part 3a-subpixel: Subpixel manual scroll-up in an anchored long card also releases sticky-bottom.
        {
            let req_id = UserInputId(23);
            let (view, win) = build_cold_view("sess-cold-subpixel", req_id, 700, false);
            win.present();
            view.composer().input_view.grab_focus();
            let card_widget = view
                .turn_card(TurnId(1))
                .unwrap()
                .user_input_widget(req_id)
                .unwrap();
            wait_anchored_top(&view, &card_widget);
            pump_gtk_for(std::time::Duration::from_millis(400));
            assert_anchored_head(&view, &card_widget, "part 3a-subpixel cold mounted card");

            let adj = view.test_scroll().vadjustment();
            let before = adj.value();
            let subpixel_target = (before - 0.8).max(adj.lower());
            assert!(
                subpixel_target < before,
                "test needs room above anchored position (val={before} lower={})",
                adj.lower()
            );
            adj.set_value(subpixel_target);
            pump_gtk_for(std::time::Duration::from_millis(40));
            assert!(
                !view.test_has_pending_user_input_anchor(),
                "subpixel upward scroll must clear the pending user-input anchor"
            );
            view.apply_event(HostSessionEvent::Agent(AgentEvent::TextDelta {
                turn: TurnId(1),
                item: ItemId(820),
                text: "Extra paragraph after subpixel scroll must not jump to bottom.\n\n".into(),
            }));
            pump_gtk_for(std::time::Duration::from_millis(80));
            let max_scroll_after = (adj.upper() - adj.page_size()).max(adj.lower());
            assert!(
                (adj.value() - subpixel_target).abs() <= 2.0,
                "subpixel scroll released anchor but later layout moved the viewport: val={} target={subpixel_target}",
                adj.value()
            );
            assert!(
                adj.value() + 20.0 < max_scroll_after,
                "subpixel scroll released anchor but later layout jumped to bottom: val={} max={max_scroll_after}",
                adj.value()
            );
            view.teardown();
            win.destroy();
            pump_gtk_for(std::time::Duration::from_millis(20));
        }

        // Part 3b: Cold-mounted unmapped long card releases anchor on UserInputResolved and settles at bottom.
        {
            let req_id = UserInputId(22);
            let (view, win) = build_cold_view("sess-cold-resolved", req_id, 500, true);
            win.present();
            view.composer().input_view.grab_focus();
            let card_widget = view
                .turn_card(TurnId(1))
                .unwrap()
                .user_input_widget(req_id)
                .unwrap();
            wait_anchored_top(&view, &card_widget);
            pump_gtk_for(std::time::Duration::from_millis(400));
            assert_anchored_head(&view, &card_widget, "part 3b cold mounted card");

            view.apply_event(HostSessionEvent::Agent(AgentEvent::UserInputResolved {
                id: req_id,
                disposition: UserInputDisposition::Submitted,
            }));
            assert!(
                !view.test_has_pending_user_input_anchor(),
                "UserInputResolved must clear the pending user-input anchor"
            );
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(16));
                let adj = view.test_scroll().vadjustment();
                let max_scroll = (adj.upper() - adj.page_size()).max(adj.lower());
                view.test_pending_user_input_count() == 0
                    && adj.page_size() > 0.0
                    && max_scroll - adj.value() <= 32.0
            });
            pump_gtk_for(std::time::Duration::from_millis(80));
            assert!(
                !view.test_has_pending_user_input_anchor(),
                "resolved long card must not restore its pending user-input anchor after layout settles"
            );
            let adj = view.test_scroll().vadjustment();
            assert!(
                adj.page_size() > 0.0,
                "resolved session view must keep a measured viewport"
            );
            let max_scroll_after = (adj.upper() - adj.page_size()).max(adj.lower());
            assert!(
                max_scroll_after - adj.value() <= 32.0,
                "resolved long card must settle back at bottom: val={} max={max_scroll_after}",
                adj.value()
            );
            view.teardown();
            win.destroy();
            pump_gtk_for(std::time::Duration::from_millis(20));
        }
    });
}

#[test]
fn anl_lnx_14_alert_detail_label_narrow_width_zero_warnings() {
    use gtk4::{pango, prelude::*};

    run_on_test_gtk(|| {
        install_test_css_once();
        let long_path = format!("/var/data/{}", "a".repeat(120));
        let label = window::build_alert_detail_label(&long_path);
        assert!(label.is_selectable());
        assert!(label.wraps());
        assert_eq!(label.wrap_mode(), pango::WrapMode::WordChar);
        assert_eq!(label.width_chars(), 1);
        assert_eq!(label.max_width_chars(), 40);
        let (min_width, _, _, _) = label.measure(gtk4::Orientation::Horizontal, -1);
        assert!(
            min_width <= 260,
            "expected narrow AlertDialog detail label min_width <= 260, got {min_width}"
        );

        use i18n::{Key, Locale, LocaleGuard, text};
        use libadwaita::prelude::{AdwDialogExt, AlertDialogExt};

        let win = gtk4::Window::builder()
            .default_width(324)
            .default_height(240)
            .build();
        win.present();
        pump_gtk_for(std::time::Duration::from_millis(30));
        for locale in [Locale::En, Locale::ZhHans] {
            let _locale = LocaleGuard::enter(locale);
            for key in [
                Key::FileError,
                Key::ChatTranscriptSaveError,
                Key::ChatErrResumeUnavailable,
                Key::DiagnosticsMessage,
                Key::GenericError,
            ] {
                let dialog = window::alert(&win, key, Some(&long_path));
                pump_gtk_for(std::time::Duration::from_millis(60));
                let expected_heading = if key == Key::DiagnosticsMessage {
                    text(Key::DiagnosticsTitle)
                } else {
                    text(Key::GenericError)
                };
                assert_eq!(
                    dialog.heading().as_deref(),
                    Some(expected_heading),
                    "{locale:?} {key:?} heading"
                );
                let expected_body = (key != Key::GenericError).then(|| text(key));
                assert_eq!(
                    dialog.body().as_str(),
                    expected_body.unwrap_or(""),
                    "{locale:?} {key:?} body"
                );
                let mut expanders = Vec::new();
                collect_expanders_in_widget(dialog.upcast_ref(), &mut expanders);
                assert_eq!(expanders.len(), 1, "{locale:?} {key:?} detail expander");
                expanders[0].set_expanded(true);
                pump_gtk_for(std::time::Duration::from_millis(20));
                let mut labels = Vec::new();
                collect_labels_in_widget(dialog.upcast_ref(), &mut labels);
                assert!(!labels.is_empty(), "{locale:?} {key:?} labels");
                let label_texts: Vec<String> = labels
                    .iter()
                    .map(|label| label.text().to_string())
                    .collect();
                let heading_hits = label_texts
                    .iter()
                    .filter(|label| label.as_str() == expected_heading)
                    .count();
                assert!(
                    heading_hits >= 1,
                    "{locale:?} {key:?} must render heading {expected_heading:?}: {label_texts:?}"
                );
                let body_labels: Vec<&gtk4::Label> = labels
                    .iter()
                    .filter(|label| label.has_css_class("body"))
                    .collect();
                assert!(
                    !body_labels.is_empty(),
                    "{locale:?} {key:?} must expose a body label"
                );
                if let Some(body) = expected_body {
                    assert!(
                        body_labels.iter().any(|label| label.text() == body),
                        "{locale:?} {key:?} must render body {body:?}: {label_texts:?}"
                    );
                } else {
                    assert!(
                        body_labels.iter().all(|label| label.text().is_empty()),
                        "{locale:?} {key:?} must not duplicate generic error body: {label_texts:?}"
                    );
                }
                for label in labels {
                    let width = label.measure(gtk4::Orientation::Horizontal, -1).0;
                    assert!(
                        width <= 260,
                        "{locale:?} {key:?} label {:?} horizontal min width {width} exceeds 260px",
                        label.text()
                    );
                }
                dialog.force_close();
                pump_gtk_for(std::time::Duration::from_millis(30));
            }
        }
        win.destroy();
        pump_gtk_for(std::time::Duration::from_millis(20));
    });
}

#[test]
fn anl_lnx_15_active_child_sessions_filter_and_summary_truncation() {
    use anulus_core::{
        AccessMode, HostOverview, ProtocolKind, ProtocolSessionOverview, Role, SessionExit,
        SessionOverview,
        agent::{PermissionMode, SessionControls, SessionState},
    };
    use i18n::{Locale, LocaleGuard};

    let make_protocol = |state: SessionState, exit: Option<SessionExit>| ProtocolSessionOverview {
        protocol: ProtocolKind::Acp,
        state,
        pending_approvals: Vec::new(),
        pending_inbox_count: 0,
        queued_user_turns: Vec::new(),
        permission_mode: PermissionMode::Interactive,
        access_mode: AccessMode::Write,
        permission_locked: false,
        can_switch_permission_live: true,
        controls: SessionControls::default(),
        active_turn: None,
        capabilities: None,
        engine_session_id: None,
        exit,
    };
    let make_session = |session_id: &str,
                        role: Role,
                        parent: Option<&str>,
                        label: Option<&str>,
                        task_id: Option<&str>,
                        engine: &str,
                        protocol: ProtocolSessionOverview| SessionOverview {
        session_id: session_id.into(),
        label: label.map(str::to_owned),
        title: None,
        brief_version: task_id.map(|_| "1".into()),
        role,
        workspace: "studio".into(),
        cwd: std::path::PathBuf::from("/tmp/ws"),
        engine: engine.into(),
        model: None,
        requested_model: None,
        job_id: None,
        task_id: task_id.map(str::to_owned),
        governance_workspace: None,
        parent_session_id: parent.map(str::to_owned),
        parent_job_id: None,
        handoff_origin: None,
        batch_id: None,
        waiting_reply: false,
        protocol,
    };

    let mut sessions = vec![
        make_session(
            "sess-l2",
            Role::L2Interactive,
            None,
            None,
            None,
            "primary",
            make_protocol(SessionState::Ready, None),
        ),
        make_session(
            "sess-l3",
            Role::L3,
            Some("sess-l2"),
            None,
            Some("ANL-CORE-13"),
            "agy",
            make_protocol(SessionState::Running, None),
        ),
        make_session(
            "sess-handoff",
            Role::L2Handoff,
            Some("sess-l2"),
            Some("Handoff A"),
            None,
            "primary",
            make_protocol(SessionState::Running, None),
        ),
        make_session(
            "sess-verify",
            Role::Verify,
            Some("sess-l2"),
            None,
            Some("DOC-01"),
            "omp",
            make_protocol(
                SessionState::Running,
                Some(SessionExit {
                    exit_code: Some(0),
                    signal: None,
                }),
            ),
        ),
        make_session(
            "sess-exited-state",
            Role::L3,
            Some("sess-l2"),
            None,
            Some("OLD-01"),
            "omp",
            make_protocol(SessionState::Exited, None),
        ),
        make_session(
            "sess-other-parent",
            Role::L3,
            Some("sess-other"),
            None,
            Some("OTHER-01"),
            "omp",
            make_protocol(SessionState::Running, None),
        ),
    ];
    for (index, name) in ["A", "B", "C", "D"].into_iter().enumerate() {
        sessions.push(make_session(
            &format!("sess-big-{index}"),
            Role::L3,
            Some("sess-big"),
            Some(name),
            None,
            "omp",
            make_protocol(SessionState::Running, None),
        ));
    }
    let overview = HostOverview {
        workspaces: Vec::new(),
        tasks: Vec::new(),
        sessions,
        pending_dispatches: Vec::new(),
        batches: Vec::new(),
        locks: Vec::new(),
        undelivered_receipts: Vec::new(),
        diagnostics: std::collections::BTreeMap::new(),
    };

    let active = sidebar::active_child_sessions(&overview, "sess-l2");
    let ids: Vec<&str> = active
        .iter()
        .map(|session| session.session_id.as_str())
        .collect();
    assert_eq!(ids, ["sess-l3", "sess-handoff"]);
    assert!(sidebar::active_child_sessions(&overview, "sess-missing").is_empty());

    {
        let _locale = LocaleGuard::enter(Locale::ZhHans);
        assert_eq!(sidebar::format_active_children_summary(&[]), "");
        assert_eq!(
            sidebar::format_active_children_summary(&active),
            "活跃子会话：2（ANL-CORE-13 · agy (v1)、Handoff A）"
        );
        let big = sidebar::active_child_sessions(&overview, "sess-big");
        assert_eq!(big.len(), 4);
        assert_eq!(
            sidebar::format_active_children_summary(&big),
            "活跃子会话：4（A、B、C、+1）"
        );
    }
    {
        let _locale = LocaleGuard::enter(Locale::En);
        assert_eq!(
            sidebar::format_active_children_summary(&active),
            "Active child sessions: 2 (ANL-CORE-13 · agy (v1), Handoff A)"
        );
        let big = sidebar::active_child_sessions(&overview, "sess-big");
        assert_eq!(
            sidebar::format_active_children_summary(&big),
            "Active child sessions: 4 (A, B, C, +1)"
        );
    }
}

#[test]
fn anl_lnx_15_xvfb_sidebar_child_sessions_badge_attention_and_exit() {
    use anulus_core::{
        AccessMode, HostOverview, ProtocolKind, ProtocolSessionOverview, Role, SessionExit,
        SessionOverview, WorkspaceOverview,
        agent::{PermissionMode, SessionControls, SessionState},
    };

    run_on_test_gtk(|| {
        install_test_css_once();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        let l2_dir = root.join("l2");
        let l3_dir = root.join("l3");
        for folder in [&home, &l2_dir, &l3_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let config_path = root.join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[level1]
id = "daily"
path = "l2"

[[level2]]
id = "studio"
path = "l2"

[[level3]]
id = "studio/repo"
path = "l3"
level2 = "studio"

[engines.primary]
program = "/bin/sh"
protocol = "acp"
protocol_args = ["-c", "true"]

[profiles]
general = [{ engine = "primary" }]
"#,
        )
        .unwrap();
        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestChildSessionsBadge")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = window::Window::new(
            &app,
            Options {
                config: config_path,
                home,
                color: libadwaita::ColorScheme::Default,
            },
        );
        window.present();
        wait_until(|| {
            pump_gtk_for(std::time::Duration::from_millis(20));
            window.test_overview().is_some()
        });

        let make_protocol =
            |state: SessionState, exit: Option<SessionExit>| ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state,
                pending_approvals: Vec::new(),
                pending_inbox_count: 0,
                queued_user_turns: Vec::new(),
                permission_mode: PermissionMode::Interactive,
                access_mode: AccessMode::Write,
                permission_locked: false,
                can_switch_permission_live: true,
                controls: SessionControls::default(),
                active_turn: None,
                capabilities: None,
                engine_session_id: None,
                exit,
            };
        let make_session =
            |session_id: &str,
             role: Role,
             workspace: &str,
             parent: Option<&str>,
             label: Option<&str>,
             title: Option<&str>,
             task_id: Option<&str>,
             engine: &str,
             protocol: ProtocolSessionOverview| SessionOverview {
                session_id: session_id.into(),
                label: label.map(str::to_owned),
                title: title.map(str::to_owned),
                brief_version: task_id.map(|_| "1".into()),
                role,
                workspace: workspace.into(),
                cwd: root.to_path_buf(),
                engine: engine.into(),
                model: None,
                requested_model: None,
                job_id: None,
                task_id: task_id.map(str::to_owned),
                governance_workspace: None,
                parent_session_id: parent.map(str::to_owned),
                parent_job_id: None,
                handoff_origin: None,
                batch_id: None,
                waiting_reply: false,
                protocol,
            };
        let base_overview = HostOverview {
            workspaces: vec![
                WorkspaceOverview {
                    id: "studio".into(),
                    path: l2_dir.clone(),
                    role: Role::L2Interactive,
                    parent: None,
                },
                WorkspaceOverview {
                    id: "studio/repo".into(),
                    path: l3_dir.clone(),
                    role: Role::L3,
                    parent: Some("studio".into()),
                },
            ],
            tasks: Vec::new(),
            sessions: vec![
                make_session(
                    "sess-l2",
                    Role::L2Interactive,
                    "studio",
                    None,
                    None,
                    Some("架构评审"),
                    None,
                    "primary",
                    make_protocol(SessionState::Ready, None),
                ),
                make_session(
                    "sess-nochild",
                    Role::L2Interactive,
                    "studio",
                    None,
                    None,
                    Some("无子会话"),
                    None,
                    "primary",
                    make_protocol(SessionState::Ready, None),
                ),
                make_session(
                    "sess-l3",
                    Role::L3,
                    "studio/repo",
                    Some("sess-l2"),
                    None,
                    None,
                    Some("ANL-CORE-13"),
                    "agy",
                    make_protocol(SessionState::Running, None),
                ),
                make_session(
                    "sess-handoff",
                    Role::L2Handoff,
                    "studio/repo",
                    Some("sess-l2"),
                    Some("Handoff A"),
                    None,
                    None,
                    "primary",
                    make_protocol(SessionState::Running, None),
                ),
                make_session(
                    "sess-verify",
                    Role::Verify,
                    "studio/repo",
                    Some("sess-l2"),
                    None,
                    None,
                    Some("DOC-01"),
                    "omp",
                    make_protocol(
                        SessionState::Running,
                        Some(SessionExit {
                            exit_code: Some(0),
                            signal: None,
                        }),
                    ),
                ),
            ],
            pending_dispatches: Vec::new(),
            batches: Vec::new(),
            locks: Vec::new(),
            undelivered_receipts: Vec::new(),
            diagnostics: std::collections::BTreeMap::new(),
        };

        let row_for = |tree: &gtk4::Widget, name: &str| -> gtk4::Widget {
            for row in find_widgets_with_class(tree, "session-row") {
                let mut labels = Vec::new();
                collect_labels_in_widget(&row, &mut labels);
                if labels
                    .iter()
                    .any(|label| label.has_css_class("session-name") && label.text() == name)
                {
                    return row;
                }
            }
            panic!("missing session row for {name}");
        };
        let badge_count = |row: &gtk4::Widget| -> String {
            let mut labels = Vec::new();
            collect_labels_in_widget(row, &mut labels);
            labels
                .into_iter()
                .find(|label| label.has_css_class("child-sessions-count"))
                .expect("child-sessions-count label")
                .text()
                .to_string()
        };

        // 1. Idle L2 parent counts only active children (2), excluding exited VERIFY.
        window.test_render_overview(base_overview.clone());
        pump_gtk_for(std::time::Duration::from_millis(40));
        let tree = window.tree.upcast_ref::<gtk4::Widget>();
        assert_eq!(
            find_widgets_with_class(tree, "child-sessions-badge").len(),
            1,
            "only the parent row may render a child-sessions badge"
        );
        let parent_row = row_for(tree, "架构评审");
        let badge = find_widget_with_class(&parent_row, "child-sessions-badge").unwrap();
        assert_eq!(badge_count(&badge), "2");
        let dot = find_widget_with_class(&badge, "child-sessions-dot").unwrap();
        assert!(!dot.has_css_class("attention"));
        let badge_tip = badge.tooltip_text().expect("badge tooltip").to_string();
        assert!(
            badge_tip.contains(text(Key::SidebarActiveChildrenLabel)),
            "badge tooltip missing label: {badge_tip}"
        );
        assert!(badge_tip.contains("ANL-CORE-13 · agy (v1)"), "{badge_tip}");
        assert!(badge_tip.contains("Handoff A"), "{badge_tip}");
        let row_tip = parent_row.tooltip_text().expect("row tooltip").to_string();
        assert!(row_tip.contains("架构评审"), "{row_tip}");
        assert!(
            row_tip.contains(text(Key::SidebarActiveChildrenLabel)),
            "row tooltip missing active children summary: {row_tip}"
        );
        assert!(row_tip.contains("ANL-CORE-13 · agy (v1)"), "{row_tip}");
        assert!(row_tip.contains("Handoff A"), "{row_tip}");

        // 4. Row without children renders no badge.
        let plain_row = row_for(tree, "无子会话");
        assert!(find_widget_with_class(&plain_row, "child-sessions-badge").is_none());

        // 2. An active child awaiting reply marks the dot as attention.
        let mut attention = base_overview.clone();
        attention
            .sessions
            .iter_mut()
            .find(|session| session.session_id == "sess-l3")
            .unwrap()
            .waiting_reply = true;
        window.test_render_overview(attention);
        pump_gtk_for(std::time::Duration::from_millis(40));
        let tree = window.tree.upcast_ref::<gtk4::Widget>();
        let parent_row = row_for(tree, "架构评审");
        let badge = find_widget_with_class(&parent_row, "child-sessions-badge").unwrap();
        assert_eq!(badge_count(&badge), "2");
        let dot = find_widget_with_class(&badge, "child-sessions-dot").unwrap();
        assert!(dot.has_css_class("attention"));

        // 3. Once every child exits, the badge disappears.
        let mut all_exited = base_overview.clone();
        for session in &mut all_exited.sessions {
            if session.session_id == "sess-l3" {
                session.protocol.exit = Some(SessionExit {
                    exit_code: Some(0),
                    signal: None,
                });
            }
            if session.session_id == "sess-handoff" {
                session.protocol.state = SessionState::Exited;
            }
        }
        window.test_render_overview(all_exited);
        pump_gtk_for(std::time::Duration::from_millis(40));
        let tree = window.tree.upcast_ref::<gtk4::Widget>();
        assert!(find_widgets_with_class(tree, "child-sessions-badge").is_empty());
        let parent_row = row_for(tree, "架构评审");
        assert!(
            !parent_row
                .tooltip_text()
                .unwrap()
                .contains(text(Key::SidebarActiveChildrenLabel))
        );
    });
}

#[test]
fn anl_init_01b_first_launch_setup_and_broken_config_recovery() {
    use i18n::{Key, Locale, LocaleGuard, text};
    use settings::model::SettingsTab;

    fn collect_entries(root: &gtk4::Widget, out: &mut Vec<gtk4::Entry>) {
        if let Ok(entry) = root.clone().downcast::<gtk4::Entry>() {
            out.push(entry);
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            collect_entries(&widget, out);
            child = widget.next_sibling();
        }
    }

    fn assert_narrow_labels(root: &gtk4::Widget, context: &str) {
        let mut labels = Vec::new();
        collect_labels_in_widget(root, &mut labels);
        assert!(!labels.is_empty(), "{context}: expected labels");
        for label in labels {
            let (min_width, _, _, _) = label.measure(gtk4::Orientation::Horizontal, -1);
            assert!(
                min_width <= 260,
                "{context}: label {:?} min_width {min_width} > 260",
                label.text()
            );
        }
    }

    fn find_button_by_label(root: &gtk4::Widget, expected: &str) -> Option<gtk4::Button> {
        let mut buttons = Vec::new();
        collect_buttons_in_widget(root, &mut buttons);
        buttons
            .into_iter()
            .find(|btn| btn.label().as_deref() == Some(expected))
    }

    fn find_label_with_class(root: &gtk4::Widget, class: &str) -> Option<gtk4::Label> {
        let mut labels = Vec::new();
        collect_labels_in_widget(root, &mut labels);
        labels.into_iter().find(|lbl| lbl.has_css_class(class))
    }

    run_on_test_gtk(|| {
        install_test_css_once();

        // 1. Bilingual narrow-width checks on setup & config-error pages with a long config path.
        let long_dir = tempfile::tempdir().unwrap();
        let long_home = long_dir.path().join("home");
        let long_cfg = long_home
            .join(".config")
            .join("a".repeat(80))
            .join("anulus")
            .join("config.toml");
        for locale in [Locale::En, Locale::ZhHans] {
            let _locale = LocaleGuard::enter(locale);
            let probe_stage = stage::SessionStage::new();
            let controls =
                probe_stage.show_first_launch_setup(&long_cfg, &long_home, |_, _| {}, |_| {});
            assert_eq!(controls.folder_path(), stage::DEFAULT_SETUP_WORKSPACE);
            assert_eq!(
                probe_stage.empty_status_page().title().as_str(),
                text(Key::SetupWelcomeTitle)
            );
            assert_narrow_labels(
                probe_stage.empty_status_page().upcast_ref(),
                &format!("setup {locale:?}"),
            );
            controls.show_error(
                text(Key::SetupErrorGeneric),
                Some(&long_cfg.to_string_lossy()),
            );
            assert_narrow_labels(
                probe_stage.empty_status_page().upcast_ref(),
                &format!("setup-error-visible {locale:?}"),
            );

            probe_stage.show_config_error(
                &long_cfg,
                &long_home,
                text(Key::ConfigMissing),
                "broken = [",
                || {},
            );
            assert_eq!(
                probe_stage.empty_status_page().title().as_str(),
                text(Key::ConfigErrorTitle)
            );
            assert_narrow_labels(
                probe_stage.empty_status_page().upcast_ref(),
                &format!("config-error {locale:?}"),
            );
        }

        let app = libadwaita::Application::builder()
            .application_id("io.github.groundgrounder.Anulus.TestInit01B")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();

        let _locale = LocaleGuard::enter(Locale::ZhHans);

        // 2 & 3. Missing config.toml -> setup page -> invalid regular file fails inline -> valid dir creates config + opens Settings(Tools).
        {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            std::fs::create_dir_all(&home).unwrap();
            let config_path = home.join(".config").join("anulus").join("config.toml");
            let regular_file = dir.path().join("not-a-dir.txt");
            std::fs::write(&regular_file, b"hello").unwrap();
            let valid_ws = home.join("my-workspace");

            let window = window::Window::new(
                &app,
                Options {
                    config: config_path.clone(),
                    home: home.clone(),
                    color: libadwaita::ColorScheme::Default,
                },
            );
            window.present();

            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                window.test_stage().empty_status_page().title().as_str()
                    == text(Key::SetupWelcomeTitle)
            });

            let status = window.test_stage().empty_status_page();
            let mut entries = Vec::new();
            collect_entries(status.upcast_ref(), &mut entries);
            assert_eq!(entries.len(), 1, "expected single folder entry");
            let entry = &entries[0];
            assert_eq!(entry.text().as_str(), stage::DEFAULT_SETUP_WORKSPACE);
            let start_btn = find_button_by_label(status.upcast_ref(), text(Key::SetupStartBtn))
                .expect("start button missing");
            let err_label = find_label_with_class(status.upcast_ref(), "setup-error-label")
                .expect("inline error label missing");
            assert!(!err_label.is_visible());

            // Submit blank path -> inline error without creating config.toml.
            entry.set_text("   ");
            start_btn.emit_clicked();
            pump_gtk_for(std::time::Duration::from_millis(20));
            assert!(err_label.is_visible());
            assert!(start_btn.is_sensitive());
            assert!(!config_path.exists());

            // Submit path pointing to an existing regular file -> inline error, button restored, no config.toml.
            entry.set_text(&regular_file.to_string_lossy());
            start_btn.emit_clicked();
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                err_label.is_visible() && start_btn.is_sensitive()
            });
            assert!(!config_path.exists());
            assert_eq!(
                window.test_stage().empty_status_page().title().as_str(),
                text(Key::SetupWelcomeTitle)
            );

            // Submit valid workspace directory -> atomic config creation, ready state, Settings opened on Tools tab.
            entry.set_text(&valid_ws.to_string_lossy());
            start_btn.emit_clicked();
            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                window.test_overview().is_some() && window.test_settings_controller().is_some()
            });

            let written = std::fs::read_to_string(&config_path).expect("config.toml created");
            assert!(written.contains("home_mode = \"native\""), "{written}");
            assert!(written.contains("[level1]"), "{written}");
            assert!(valid_ws.is_dir(), "workspace directory must be created");
            assert!(
                window.test_stage().empty_status_page().child().is_none(),
                "setup controls must be cleared in ready state"
            );
            let mut tree_labels = Vec::new();
            collect_labels_in_widget(window.tree.upcast_ref(), &mut tree_labels);
            assert!(
                tree_labels.iter().any(|lbl| lbl.text().as_str() == "root"),
                "sidebar should contain root workspace"
            );
            let settings_ctrl = window
                .test_settings_controller()
                .expect("settings controller should be open");
            assert_eq!(settings_ctrl.active_tab(), SettingsTab::Tools);

            window.test_shutdown(&app);
            pump_gtk_for(std::time::Duration::from_millis(20));
        }

        // 4. External broken config written while setup page is open -> Start refuses overwrite and switches to reloadable error page.
        {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            std::fs::create_dir_all(&home).unwrap();
            let config_path = home.join(".config").join("anulus").join("config.toml");
            let ws_dir = home.join("ws");

            let window = window::Window::new(
                &app,
                Options {
                    config: config_path.clone(),
                    home: home.clone(),
                    color: libadwaita::ColorScheme::Default,
                },
            );
            window.present();

            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                window.test_stage().empty_status_page().title().as_str()
                    == text(Key::SetupWelcomeTitle)
            });

            let broken_bytes = b"not valid toml = [[\n".to_vec();
            std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
            std::fs::write(&config_path, &broken_bytes).unwrap();

            let status = window.test_stage().empty_status_page();
            let mut entries = Vec::new();
            collect_entries(status.upcast_ref(), &mut entries);
            entries[0].set_text(&ws_dir.to_string_lossy());
            let start_btn = find_button_by_label(status.upcast_ref(), text(Key::SetupStartBtn))
                .expect("start button missing");
            start_btn.emit_clicked();

            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                window.test_stage().empty_status_page().title().as_str()
                    == text(Key::ConfigErrorTitle)
            });

            assert_eq!(
                std::fs::read(&config_path).unwrap(),
                broken_bytes,
                "existing broken config.toml must not be overwritten"
            );
            assert_eq!(
                window
                    .test_stage()
                    .empty_status_page()
                    .description()
                    .as_deref(),
                Some(text(Key::SetupErrorAlreadyExists))
            );
            assert!(
                find_button_by_label(
                    window.test_stage().empty_status_page().upcast_ref(),
                    text(Key::ReloadBtn),
                )
                .is_some(),
                "error page must offer Reload button"
            );

            window.test_shutdown(&app);
            pump_gtk_for(std::time::Duration::from_millis(20));
        }

        // 5. Existing broken config.toml starts directly in error state -> fixing externally + clicking Reload enters ready state.
        {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            let ws_dir = home.join("recovered-ws");
            std::fs::create_dir_all(&ws_dir).unwrap();
            let config_path = home.join(".config").join("anulus").join("config.toml");
            std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
            std::fs::write(&config_path, "broken = [[\n").unwrap();

            let window = window::Window::new(
                &app,
                Options {
                    config: config_path.clone(),
                    home: home.clone(),
                    color: libadwaita::ColorScheme::Default,
                },
            );
            window.present();

            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                window.test_stage().empty_status_page().title().as_str()
                    == text(Key::ConfigErrorTitle)
            });

            assert_eq!(
                window
                    .test_stage()
                    .empty_status_page()
                    .description()
                    .as_deref(),
                Some(text(Key::ConfigMissing))
            );

            // Fix config externally, then click Reload.
            let fixed = format!(
                "home_mode = \"native\"\n\n[level1]\nid = \"root\"\npath = \"{}\"\n",
                ws_dir.display()
            );
            std::fs::write(&config_path, fixed).unwrap();

            let reload_btn = find_button_by_label(
                window.test_stage().empty_status_page().upcast_ref(),
                text(Key::ReloadBtn),
            )
            .expect("reload button missing");
            reload_btn.emit_clicked();

            wait_until(|| {
                pump_gtk_for(std::time::Duration::from_millis(20));
                window.test_overview().is_some()
            });

            assert!(window.test_stage().empty_status_page().child().is_none());
            let mut tree_labels = Vec::new();
            collect_labels_in_widget(window.tree.upcast_ref(), &mut tree_labels);
            assert!(
                tree_labels.iter().any(|lbl| lbl.text().as_str() == "root"),
                "reloaded window should render root workspace in sidebar"
            );

            window.test_shutdown(&app);
            pump_gtk_for(std::time::Duration::from_millis(20));
        }
    });
}
