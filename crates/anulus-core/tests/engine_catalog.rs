use anulus_core::{
    AnulusHost, Config, EngineCatalogStore, Role,
    agent::{ModelOption, SessionControls, ThoughtLevelOption},
    orchestrator::{HostError, HostOptions, SessionRequest},
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::PathBuf,
    process::Command,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

const ENGINE_SECRET: &str = "catalog-engine-secret-123";
const PROXY_URL: &str = "http://catalog-user:catalog-proxy-pass@127.0.0.1:9";
const FALLBACK_PROXY: &str = "http://fallback-user:fallback-secret@127.0.0.1:9";

const MOCK_CATALOG_PEER: &str = r#"
import json
import os
from pathlib import Path
import sys
import time

args = sys.argv[1:]
mode = args[0]
def opt(flag, default=None):
    if flag in args:
        idx = args.index(flag)
        if idx + 1 < len(args):
            return args[idx + 1]
    return default

report_path = opt("--report")
delay_ms = int(opt("--delay-ms", "0"))
page2_delay_ms = int(opt("--page2-delay-ms", "20"))
init_delay_ms = int(opt("--init-delay-ms", str(delay_ms)))
init_marker = opt("--init-marker")
empty_models = "--empty" in args
fail_init = opt("--fail-init")
spawn_marker = opt("--spawn-marker")

if spawn_marker:
    with open(spawn_marker, "a", encoding="utf-8") as fh:
        fh.write(f"{os.getpid()}\n")

acp = mode == "acp"
mcp_count = None
prompt_count = 0

def emit(obj):
    if acp:
        obj["jsonrpc"] = "2.0"
    print(json.dumps(obj), flush=True)

def write_report():
    if not report_path:
        return
    Path(report_path).write_text(json.dumps({
        "pid": os.getpid(),
        "cwd": os.getcwd(),
        "mcp_count": mcp_count,
        "prompt_count": prompt_count,
        "http_proxy": os.environ.get("HTTP_PROXY"),
        "no_proxy": os.environ.get("NO_PROXY"),
    }), encoding="utf-8")

for line in sys.stdin:
    if not line.strip():
        continue
    req = json.loads(line)
    method = req.get("method")
    params = req.get("params", {})
    if method == "initialize":
        if init_marker:
            Path(init_marker).write_text(str(os.getpid()), encoding="utf-8")
        if fail_init:
            emit({"id": req["id"], "error": {"code": -32000, "message": fail_init}})
            continue
        if init_delay_ms > 0:
            time.sleep(init_delay_ms / 1000.0)
        if acp:
            emit({"id": req["id"], "result": {
                "protocolVersion": 1,
                "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"close": {}}},
            }})
        else:
            emit({"id": req["id"], "result": {}})
    elif method == "session/new":
        mcp_count = len(params.get("mcpServers", []))
        write_report()
        config_options = [] if empty_models else [
            {
                "id": "model",
                "category": "model",
                "currentValue": "acp-alpha",
                "options": [
                    {"value": "acp-alpha", "name": "ACP Alpha", "description": "Primary"},
                    {"value": "acp-beta", "name": "ACP Beta"},
                ],
            },
            {
                "id": "thought_level",
                "category": "thought_level",
                "currentValue": "medium",
                "options": [
                    {"value": "low", "name": "Low"},
                    {"value": "medium", "name": "Medium"},
                    {"value": "high", "name": "High"},
                ],
            },
        ]
        result = {"sessionId": "acp-sess-1"}
        if config_options:
            result["models"] = {"currentModelId": "acp-alpha"}
            result["configOptions"] = config_options
        emit({"id": req["id"], "result": result})
    elif method == "thread/start":
        mcp_servers = params.get("config", {}).get("mcp_servers", {})
        mcp_count = len(mcp_servers)
        write_report()
        emit({"id": req["id"], "result": {"thread": {"id": "codex-thread-1"}, "model": "codex-m1"}})
    elif method == "model/list":
        if empty_models:
            emit({"id": req["id"], "result": {"data": []}})
            continue
        cursor = params.get("cursor")
        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)
        if cursor is None:
            emit({"id": req["id"], "result": {
                "data": [
                    {
                        "model": "codex-m1",
                        "displayName": "Codex M1",
                        "supportedReasoningEfforts": [{"reasoningEffort": "medium"}, {"reasoningEffort": "high"}],
                        "defaultReasoningEffort": "medium",
                    }
                ],
                "nextCursor": "page-2",
            }})
        else:
            if page2_delay_ms > 0:
                time.sleep(page2_delay_ms / 1000.0)
            emit({"id": req["id"], "result": {
                "data": [
                    {
                        "model": "codex-m2",
                        "displayName": "Codex M2",
                        "supportedReasoningEfforts": [{"reasoningEffort": "high"}, {"reasoningEffort": "xhigh"}],
                        "defaultReasoningEffort": "high",
                    }
                ],
            }})
    elif method in ("session/prompt", "turn/start"):
        prompt_count += 1
        write_report()
        if acp:
            emit({"id": req["id"], "result": {"stopReason": "end_turn"}})
        else:
            emit({"id": req["id"], "result": {"turn": {"id": "t1", "status": "inProgress"}}})
    elif method == "session/close":
        emit({"id": req["id"], "result": {}})
    elif method == "initialized":
        pass
"#;

fn eventually(timeout: Duration, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !predicate() {
        assert!(Instant::now() < deadline, "condition timed out");
        thread::sleep(Duration::from_millis(15));
    }
}

fn process_alive(pid: u64) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
        .is_ok_and(|out| out.status.success())
}

fn sample_controls(model_id: &str, model_name: &str) -> SessionControls {
    SessionControls {
        models: vec![ModelOption {
            id: model_id.into(),
            name: model_name.into(),
            description: Some(format!("desc {model_name}")),
            thought_levels: vec![ThoughtLevelOption {
                id: "high".into(),
                name: "High".into(),
                description: Some("Deep".into()),
            }],
            default_thought_level_id: Some("high".into()),
        }],
        thought_levels: vec![ThoughtLevelOption {
            id: "medium".into(),
            name: "Medium".into(),
            description: None,
        }],
        current_model_id: Some(model_id.into()),
        current_thought_level_id: Some("high".into()),
        model_config_id: None,
        thought_level_config_id: None,
    }
}

#[test]
fn catalog_store_persists_with_0600_scrubs_secrets_preserves_non_empty_and_recovers_corrupt_file() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::create_dir(root.join("root")).unwrap();

    let data_dir = root.join("data");
    let config = Config::parse(
        &format!(
            r#"
[level1]
id = "root"
path = "root"

[engines.zeta]
program = "python3"
protocol = "acp"

[engines.zeta.protocol_env]
EXAMPLE_API_KEY = "{ENGINE_SECRET}"

[proxy.profiles.p.env]
HTTP_PROXY = "{PROXY_URL}"

[profiles]
general = [{{engine = "zeta"}}]
"#
        ),
        &root,
        &root,
    )
    .unwrap();
    let host = AnulusHost::new(
        config,
        HostOptions::new("store-host", PathBuf::from("/usr/bin/false"), root.clone())
            .with_data_dir(data_dir.clone()),
    )
    .unwrap();
    let filter = host.runtime_output_filter();

    // Missing file starts empty without creating anything on disk.
    let store = EngineCatalogStore::open(Some(&data_dir));
    assert!(store.list(&filter).is_empty());
    assert!(!data_dir.join("engine_catalog.json").exists());

    let leaky = SessionControls {
        models: vec![ModelOption {
            id: format!("model-{ENGINE_SECRET}"),
            name: format!("Name {PROXY_URL}"),
            description: Some(format!("Desc {ENGINE_SECRET} {PROXY_URL}")),
            thought_levels: vec![ThoughtLevelOption {
                id: format!("lvl-{ENGINE_SECRET}"),
                name: "High".into(),
                description: Some(format!("Level {PROXY_URL}")),
            }],
            default_thought_level_id: Some(format!("lvl-{ENGINE_SECRET}")),
        }],
        thought_levels: vec![ThoughtLevelOption {
            id: format!("top-{ENGINE_SECRET}"),
            name: format!("Top {PROXY_URL}"),
            description: Some(format!("TopDesc {ENGINE_SECRET}")),
        }],
        ..SessionControls::default()
    };
    let saved = store.record("zeta", &leaky, &filter).unwrap().unwrap();
    let raw = fs::read_to_string(data_dir.join("engine_catalog.json")).unwrap();
    let mode = fs::metadata(data_dir.join("engine_catalog.json"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    for secret in [
        ENGINE_SECRET,
        PROXY_URL,
        "catalog-proxy-pass",
        "catalog-user",
    ] {
        assert!(!raw.contains(secret), "disk catalog leaked {secret}");
        assert!(
            !format!("{saved:?}").contains(secret),
            "returned entry leaked {secret}"
        );
    }
    assert!(saved.models[0].id.contains("[redacted]"));
    assert!(saved.models[0].name.contains("[redacted]"));
    assert!(
        saved.models[0]
            .default_thought_level_id
            .as_deref()
            .unwrap()
            .contains("[redacted]")
    );
    assert!(saved.thought_levels[0].id.contains("[redacted]"));

    // Empty models never overwrite existing entry.
    assert_eq!(
        store
            .record("zeta", &SessionControls::default(), &filter)
            .unwrap(),
        None
    );
    assert_eq!(store.list(&filter).len(), 1);
    assert_eq!(store.list(&filter)[0], saved);

    // Lexicographical ordering by engine ID.
    let alpha = store
        .record("alpha", &sample_controls("a-1", "Alpha"), &filter)
        .unwrap()
        .unwrap();
    assert_eq!(
        store
            .list(&filter)
            .into_iter()
            .map(|e| e.engine)
            .collect::<Vec<_>>(),
        vec!["alpha", "zeta"]
    );

    // Reopen reads persisted entries.
    let reopened = EngineCatalogStore::open(Some(&data_dir));
    assert_eq!(reopened.list(&filter), vec![alpha, saved]);

    // Corrupt JSON does not block startup and recovers on subsequent write.
    fs::write(data_dir.join("engine_catalog.json"), b"{corrupt json").unwrap();
    let recovered = EngineCatalogStore::open(Some(&data_dir));
    assert!(recovered.list(&filter).is_empty());
    recovered
        .record("alpha", &sample_controls("a-2", "Alpha 2"), &filter)
        .unwrap()
        .unwrap();
    assert_eq!(recovered.list(&filter)[0].models[0].id, "a-2");

    // In-memory store works without disk path.
    let mem = EngineCatalogStore::open(None);
    assert!(mem.list(&filter).is_empty());
    mem.record("mem", &sample_controls("m-1", "Mem"), &filter)
        .unwrap()
        .unwrap();
    assert_eq!(mem.list(&filter).len(), 1);
}

#[test]
fn cached_engine_catalog_filters_removed_engines_but_keeps_disk_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for name in ["root", "area", "skills"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    let peer = root.join("mock_catalog.py");
    fs::write(&peer, MOCK_CATALOG_PEER).unwrap();
    let config_path = root.join("config.toml");
    let data_dir = root.join("data");
    fs::write(
        &config_path,
        format!(
            r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[engines.alpha]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {peer:?}, "acp"]
enforce_landlock = false

[engines.beta]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {peer:?}, "acp"]
enforce_landlock = false

[profiles]
general = [{{engine = "alpha"}}]
"#
        ),
    )
    .unwrap();
    let host = AnulusHost::new(
        Config::load(&config_path, &root).unwrap(),
        HostOptions::new(
            "filter-test",
            PathBuf::from("/usr/bin/false"),
            root.join("skills"),
        )
        .with_data_dir(data_dir.clone()),
    )
    .unwrap();
    host.probe_engine_catalog("alpha").unwrap();
    host.probe_engine_catalog("beta").unwrap();
    assert_eq!(
        host.cached_engine_catalog()
            .into_iter()
            .map(|e| e.engine)
            .collect::<Vec<_>>(),
        vec!["alpha", "beta"]
    );
    let mut engines = host.configured_engines();
    engines.remove("beta");
    host.update_engines(engines, Some(&config_path)).unwrap();
    assert_eq!(
        host.cached_engine_catalog()
            .into_iter()
            .map(|e| e.engine)
            .collect::<Vec<_>>(),
        vec!["alpha"]
    );
    let on_disk: Value =
        serde_json::from_slice(&fs::read(data_dir.join("engine_catalog.json")).unwrap()).unwrap();
    assert!(on_disk.get("beta").is_some());
}

#[test]
fn passive_cache_records_acp_ready_and_codex_paginated_model_list_without_spawning_on_startup() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for name in ["root", "area", "skills"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    let peer = root.join("mock_catalog.py");
    fs::write(&peer, MOCK_CATALOG_PEER).unwrap();
    let spawn_marker = root.join("spawns.log");
    let config_path = root.join("config.toml");
    let data_dir = root.join("data");
    fs::write(
        &config_path,
        format!(
            r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[engines.acp_eng]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {peer:?}, "acp", "--spawn-marker", {spawn_marker:?}]
enforce_landlock = false

[engines.codex_eng]
program = "python3"
protocol = "codex"
protocol_args = ["-u", {peer:?}, "codex", "--spawn-marker", {spawn_marker:?}]

[profiles]
acp_p = [{{engine = "acp_eng"}}]
codex_p = [{{engine = "codex_eng"}}]
"#
        ),
    )
    .unwrap();
    let options = HostOptions::new(
        "passive-test",
        PathBuf::from("/usr/bin/false"),
        root.join("skills"),
    )
    .with_data_dir(data_dir.clone());
    let host =
        AnulusHost::new(Config::load(&config_path, &root).unwrap(), options.clone()).unwrap();

    // Opening the host must not spawn any engine or create engine_catalog.json.
    assert!(!spawn_marker.exists());
    assert!(!data_dir.join("engine_catalog.json").exists());
    assert!(host.cached_engine_catalog().is_empty());

    // Normal ACP session caches immediately on Ready.
    let acp_session = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "acp_p"))
        .unwrap();
    eventually(Duration::from_secs(5), || {
        host.cached_engine_catalog()
            .iter()
            .any(|e| e.engine == "acp_eng")
    });
    let acp_entry = host
        .cached_engine_catalog()
        .into_iter()
        .find(|e| e.engine == "acp_eng")
        .unwrap();
    assert_eq!(
        acp_entry
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["acp-alpha", "acp-beta"]
    );
    assert_eq!(acp_entry.thought_levels.len(), 3);
    host.kill_session(&acp_session).unwrap();

    // Normal Codex session caches asynchronously via paginated model/list.
    let codex_session = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "codex_p"))
        .unwrap();
    eventually(Duration::from_secs(5), || {
        host.cached_engine_catalog()
            .iter()
            .any(|e| e.engine == "codex_eng" && e.models.len() == 2)
    });
    let codex_entry = host
        .cached_engine_catalog()
        .into_iter()
        .find(|e| e.engine == "codex_eng")
        .unwrap();
    assert_eq!(
        codex_entry
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["codex-m1", "codex-m2"]
    );
    host.kill_session(&codex_session).unwrap();
    drop(host);

    // Reopen reads persisted cache without spawning anything.
    let spawns_before = fs::read_to_string(&spawn_marker).unwrap();
    let reopened = AnulusHost::new(Config::load(&config_path, &root).unwrap(), options).unwrap();
    assert_eq!(
        reopened
            .cached_engine_catalog()
            .into_iter()
            .map(|e| e.engine)
            .collect::<Vec<_>>(),
        vec!["acp_eng", "codex_eng"]
    );
    assert_eq!(fs::read_to_string(&spawn_marker).unwrap(), spawns_before);
}

#[test]
fn probe_acp_and_codex_use_zero_mcp_zero_history_isolated_cwd_proxy_and_clean_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for name in ["root", "area", "skills", "reports"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    let peer = root.join("mock_catalog.py");
    fs::write(&peer, MOCK_CATALOG_PEER).unwrap();
    let acp_report = root.join("reports/acp.json");
    let codex_report = root.join("reports/codex.json");
    let config_path = root.join("config.toml");
    let data_dir = root.join("data");
    fs::write(
        &config_path,
        format!(
            r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[engines.acp_proxied]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {peer:?}, "acp", "--report", {acp_report:?}]
enforce_landlock = false

[engines.codex_inherited]
program = "python3"
protocol = "codex"
protocol_args = ["-u", {peer:?}, "codex", "--report", {codex_report:?}]

[profiles]
general = [{{engine = "acp_proxied"}}]

[proxy]
strict_direct = false

[proxy.profiles.proxied.env]
HTTP_PROXY = "{PROXY_URL}"

[[proxy.rules]]
engines = ["acp_proxied"]
profile = "proxied"
enabled = true
"#
        ),
    )
    .unwrap();
    let inherited = BTreeMap::from([
        ("HTTP_PROXY".into(), FALLBACK_PROXY.into()),
        ("NO_PROXY".into(), "probe-fallback.invalid".into()),
    ]);
    let host = AnulusHost::new(
        Config::load(&config_path, &root).unwrap(),
        HostOptions::new(
            "probe-test",
            PathBuf::from("/usr/bin/false"),
            root.join("skills"),
        )
        .with_data_dir(data_dir.clone())
        .with_inherited_proxy_env(inherited),
    )
    .unwrap();

    let acp_entry = host.probe_engine_catalog("acp_proxied").unwrap();
    assert_eq!(acp_entry.models.len(), 2);
    assert_eq!(acp_entry.thought_levels.len(), 3);
    let acp_meta: Value = serde_json::from_slice(&fs::read(&acp_report).unwrap()).unwrap();
    assert_eq!(acp_meta["mcp_count"].as_u64(), Some(0));
    assert_eq!(acp_meta["prompt_count"].as_u64(), Some(0));
    assert_eq!(acp_meta["http_proxy"].as_str(), Some(PROXY_URL));
    let acp_cwd = PathBuf::from(acp_meta["cwd"].as_str().unwrap());
    assert!(
        acp_cwd
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("anulus-probe-")
    );
    assert!(!acp_cwd.exists(), "temp probe cwd was not cleaned up");
    assert!(
        !process_alive(acp_meta["pid"].as_u64().unwrap()),
        "acp probe process remained alive"
    );

    let codex_entry = host.probe_engine_catalog("codex_inherited").unwrap();
    assert_eq!(
        codex_entry
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["codex-m1", "codex-m2"]
    );
    assert!(!codex_entry.thought_levels.is_empty());
    let codex_meta: Value = serde_json::from_slice(&fs::read(&codex_report).unwrap()).unwrap();
    assert_eq!(codex_meta["mcp_count"].as_u64(), Some(0));
    assert_eq!(codex_meta["prompt_count"].as_u64(), Some(0));
    assert_eq!(codex_meta["http_proxy"].as_str(), Some(FALLBACK_PROXY));
    assert!(
        codex_meta["no_proxy"]
            .as_str()
            .unwrap()
            .split(',')
            .any(|item| item == "probe-fallback.invalid")
    );
    let codex_cwd = PathBuf::from(codex_meta["cwd"].as_str().unwrap());
    assert!(
        !codex_cwd.exists(),
        "temp codex probe cwd was not cleaned up"
    );
    assert!(
        !process_alive(codex_meta["pid"].as_u64().unwrap()),
        "codex probe process remained alive"
    );

    // Zero history entries created by probes.
    assert!(host.list_session_history(None).unwrap().is_empty());
    let mode = fs::metadata(data_dir.join("engine_catalog.json"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn probe_does_not_hold_state_lock_and_handles_errors_without_overwriting_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for name in ["root", "area", "skills"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    let peer = root.join("mock_catalog.py");
    fs::write(&peer, MOCK_CATALOG_PEER).unwrap();
    let init_marker = root.join("slow.init");
    let shutdown_marker = root.join("shutdown.init");
    let config_path = root.join("config.toml");
    let data_dir = root.join("data");
    fs::write(
        &config_path,
        format!(
            r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[engines.slow]
program = "python3"
protocol = "codex"
protocol_args = ["-u", {peer:?}, "codex", "--init-delay-ms", "200", "--init-marker", {init_marker:?}]

[engines.empty]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {peer:?}, "acp", "--empty"]
enforce_landlock = false

[engines.timeout_eng]
program = "python3"
protocol = "codex"
protocol_args = ["-u", {peer:?}, "codex", "--delay-ms", "2000"]

[engines.fail_secret]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {peer:?}, "acp", "--fail-init", "boom {ENGINE_SECRET}"]
enforce_landlock = false

[engines.fail_secret.protocol_env]
EXAMPLE_API_KEY = "{ENGINE_SECRET}"

[engines.shutdown_eng]
program = "python3"
protocol = "codex"
protocol_args = ["-u", {peer:?}, "codex", "--delay-ms", "5000", "--init-marker", {shutdown_marker:?}]

[profiles]
general = [{{engine = "slow"}}]
"#
        ),
    )
    .unwrap();
    let host = Arc::new(
        AnulusHost::new(
            Config::load(&config_path, &root).unwrap(),
            HostOptions::new(
                "probe-err-test",
                PathBuf::from("/usr/bin/false"),
                root.join("skills"),
            )
            .with_data_dir(data_dir.clone()),
        )
        .unwrap(),
    );

    // Unknown engine returns HostError::Invalid.
    assert!(matches!(
        host.probe_engine_catalog("does-not-exist"),
        Err(HostError::Invalid(_))
    ));

    // Seed cache entries so we can verify failure modes never overwrite existing entries.
    let store = EngineCatalogStore::open(Some(&data_dir));
    let filter = host.runtime_output_filter();
    for eng in ["empty", "timeout_eng", "fail_secret"] {
        store
            .record(eng, &sample_controls("kept-model", "Kept"), &filter)
            .unwrap();
    }
    // Reopen host so its in-memory store has the seeded entries.
    drop(host);
    let host = Arc::new(
        AnulusHost::new(
            Config::load(&config_path, &root).unwrap(),
            HostOptions::new(
                "probe-err-test",
                PathBuf::from("/usr/bin/false"),
                root.join("skills"),
            )
            .with_data_dir(data_dir),
        )
        .unwrap(),
    );

    // Concurrency check: overview_status must not block while slow probe runs.
    let probe_host = host.clone();
    let worker = thread::spawn(move || probe_host.probe_engine_catalog("slow"));
    eventually(Duration::from_secs(3), || init_marker.exists());
    let started = Instant::now();
    let _overview = host.overview_status().unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(150),
        "overview_status was blocked by probe"
    );
    let slow_entry = worker.join().unwrap().unwrap();
    assert_eq!(slow_entry.models.len(), 2);

    // Empty models fails and preserves cache.
    assert!(matches!(
        host.probe_engine_catalog_with_timeout("empty", Duration::from_millis(250)),
        Err(HostError::Operation(_))
    ));
    // Timeout fails and preserves cache.
    assert!(matches!(
        host.probe_engine_catalog_with_timeout("timeout_eng", Duration::from_millis(200)),
        Err(HostError::Operation(_))
    ));
    // Secret in handshake error is redacted and preserves cache.
    let err = host.probe_engine_catalog("fail_secret").unwrap_err();
    assert!(matches!(err, HostError::Operation(_)));
    assert!(!err.to_string().contains(ENGINE_SECRET));

    for eng in ["empty", "timeout_eng", "fail_secret"] {
        let kept = host
            .cached_engine_catalog()
            .into_iter()
            .find(|e| e.engine == eng)
            .unwrap();
        assert_eq!(kept.models[0].id, "kept-model");
    }

    // Shutdown signal cancels an in-flight probe promptly without hanging.
    let shutdown_host = host.clone();
    let start = Instant::now();
    let cancel_worker = thread::spawn(move || shutdown_host.probe_engine_catalog("shutdown_eng"));
    eventually(Duration::from_secs(3), || shutdown_marker.exists());
    host.request_session_shutdown();
    let cancelled = cancel_worker.join().unwrap();
    assert!(matches!(cancelled, Err(HostError::Operation(_))));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "shutdown did not cancel probe promptly"
    );
}

#[test]
fn probe_epoch_blocks_late_stale_overwrite_and_invalidate_cancels_in_flight() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for name in ["root", "area", "skills", "gate"] {
        fs::create_dir(root.join(name)).unwrap();
    }

    let gated_peer = root.join("gated_peer.py");
    fs::write(
        &gated_peer,
        r#"
import json
import os
from pathlib import Path
import sys
import time

gate_dir = Path(sys.argv[1])
prefix = sys.argv[2]

slot = 1
while True:
    try:
        (gate_dir / f"{prefix}-slot-{slot}").mkdir()
        break
    except FileExistsError:
        slot += 1

model_id = f"stale-probe-{slot}" if slot == 1 else f"fresh-probe-{slot}"
(gate_dir / f"{prefix}-started-{slot}").write_text(str(os.getpid()), encoding="utf-8")

while not (gate_dir / f"{prefix}-release-{slot}").exists():
    time.sleep(0.02)

for line in sys.stdin:
    if not line.strip():
        continue
    req = json.loads(line)
    method = req.get("method")
    if method == "initialize":
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": req["id"],
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"close": {}}},
            },
        }), flush=True)
    elif method == "session/new":
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": req["id"],
            "result": {
                "sessionId": f"sess-{prefix}-{slot}",
                "models": {"currentModelId": model_id},
                "configOptions": [
                    {
                        "id": "model",
                        "category": "model",
                        "currentValue": model_id,
                        "options": [{"value": model_id, "name": model_id}],
                    }
                ],
            },
        }), flush=True)
    elif method == "session/close":
        print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": {}}), flush=True)
"#,
    )
    .unwrap();

    let gate_dir = root.join("gate");
    let config_path = root.join("config.toml");
    let data_dir = root.join("data");
    fs::write(
        &config_path,
        format!(
            r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[engines.race_eng]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {gated_peer:?}, {gate_dir:?}, "race"]
enforce_landlock = false

[engines.inv_eng]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {gated_peer:?}, {gate_dir:?}, "inv"]
enforce_landlock = false

[profiles]
general = [{{engine = "race_eng"}}]
"#
        ),
    )
    .unwrap();

    let host = Arc::new(
        AnulusHost::new(
            Config::load(&config_path, &root).unwrap(),
            HostOptions::new(
                "probe-epoch-test",
                PathBuf::from("/usr/bin/false"),
                root.join("skills"),
            )
            .with_data_dir(data_dir.clone()),
        )
        .unwrap(),
    );
    let filter = host.runtime_output_filter();

    // 1. Direct EngineCatalogStore epoch & atomic record_probe guard (disk-backed and in-memory).
    let store_dir = root.join("store-unit");
    let store = EngineCatalogStore::open(Some(&store_dir));
    let e1 = store.begin_probe("alpha");
    let e2 = store.begin_probe("alpha");
    assert!(e2 > e1);
    assert!(!store.is_probe_current("alpha", e1));
    assert!(store.is_probe_current("alpha", e2));

    let fresh = store
        .record_probe(
            "alpha",
            e2,
            &sample_controls("fresh-probe-2", "Fresh 2"),
            &filter,
        )
        .unwrap()
        .unwrap();
    assert_eq!(fresh.models[0].id, "fresh-probe-2");

    let stale_err = store
        .record_probe(
            "alpha",
            e1,
            &sample_controls("stale-probe-1", "Stale 1"),
            &filter,
        )
        .unwrap_err();
    assert!(
        matches!(&stale_err, HostError::Operation(msg) if msg.contains("cancelled")),
        "expected cancelled error, got {stale_err:?}"
    );
    assert_eq!(store.list(&filter)[0].models[0].id, "fresh-probe-2");
    assert_eq!(
        EngineCatalogStore::open(Some(&store_dir)).list(&filter)[0].models[0].id,
        "fresh-probe-2"
    );

    let e3 = store.begin_probe("alpha");
    store.invalidate_probes();
    assert!(!store.is_probe_current("alpha", e3));
    let inv_err = store
        .record_probe(
            "alpha",
            e3,
            &sample_controls("stale-after-invalidate", "Stale"),
            &filter,
        )
        .unwrap_err();
    assert!(matches!(&inv_err, HostError::Operation(msg) if msg.contains("cancelled")));
    assert_eq!(
        EngineCatalogStore::open(Some(&store_dir)).list(&filter)[0].models[0].id,
        "fresh-probe-2"
    );

    let mem = EngineCatalogStore::open(None);
    let m1 = mem.begin_probe("mem");
    let m2 = mem.begin_probe("mem");
    mem.record_probe("mem", m2, &sample_controls("mem-fresh", "Fresh"), &filter)
        .unwrap()
        .unwrap();
    assert!(matches!(
        mem.record_probe("mem", m1, &sample_controls("mem-stale", "Stale"), &filter),
        Err(HostError::Operation(msg)) if msg.contains("cancelled")
    ));
    assert_eq!(mem.list(&filter)[0].models[0].id, "mem-fresh");

    // 2. Host-level concurrent race: Probe 1 held -> Probe 2 completes first writing fresh-probe-2
    //    -> release Probe 1 -> Probe 1 returns cancelled and disk + memory strictly keep fresh-probe-2.
    let h1 = host.clone();
    let probe1 = thread::spawn(move || h1.probe_engine_catalog("race_eng"));
    eventually(Duration::from_secs(3), || {
        gate_dir.join("race-started-1").exists()
    });
    let pid1: u64 = fs::read_to_string(gate_dir.join("race-started-1"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let h2 = host.clone();
    let probe2 = thread::spawn(move || h2.probe_engine_catalog("race_eng"));
    eventually(Duration::from_secs(3), || {
        gate_dir.join("race-started-2").exists()
    });

    // Release Probe 2 FIRST so fresh-probe-2 lands on disk before Probe 1 finishes/unblocks.
    fs::write(gate_dir.join("race-release-2"), "go").unwrap();
    let fresh_entry = probe2.join().unwrap().unwrap();
    assert_eq!(fresh_entry.models[0].id, "fresh-probe-2");

    // Now release Probe 1 (even if already cancelled by epoch check) and join.
    fs::write(gate_dir.join("race-release-1"), "go").unwrap();
    let stale_result = probe1.join().unwrap();
    assert!(
        matches!(&stale_result, Err(HostError::Operation(msg)) if msg.contains("cancelled")),
        "expected stale probe 1 to be cancelled, got {stale_result:?}"
    );
    eventually(Duration::from_secs(2), || !process_alive(pid1));

    let cached = host.cached_engine_catalog();
    let race_mem = cached.iter().find(|e| e.engine == "race_eng").unwrap();
    assert_eq!(race_mem.models[0].id, "fresh-probe-2");

    let raw_disk = fs::read_to_string(data_dir.join("engine_catalog.json")).unwrap();
    assert!(raw_disk.contains("fresh-probe-2"));
    assert!(!raw_disk.contains("stale-probe-1"));
    let reopened = EngineCatalogStore::open(Some(&data_dir)).list(&filter);
    assert_eq!(
        reopened
            .iter()
            .find(|e| e.engine == "race_eng")
            .unwrap()
            .models[0]
            .id,
        "fresh-probe-2"
    );

    // 3. invalidate_engine_catalog_probes() cancels an in-flight probe without touching disk.
    let h3 = host.clone();
    let inv_start = Instant::now();
    let probe3 = thread::spawn(move || h3.probe_engine_catalog("inv_eng"));
    eventually(Duration::from_secs(3), || {
        gate_dir.join("inv-started-1").exists()
    });
    let pid3: u64 = fs::read_to_string(gate_dir.join("inv-started-1"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    host.invalidate_engine_catalog_probes();
    let inv_result = probe3.join().unwrap();
    assert!(
        matches!(&inv_result, Err(HostError::Operation(msg)) if msg.contains("cancelled")),
        "expected invalidated probe to be cancelled, got {inv_result:?}"
    );
    assert!(
        inv_start.elapsed() < Duration::from_secs(2),
        "invalidate_engine_catalog_probes did not cancel probe promptly"
    );
    eventually(Duration::from_secs(2), || !process_alive(pid3));

    assert!(
        host.cached_engine_catalog()
            .iter()
            .all(|e| e.engine != "inv_eng"),
        "invalidated probe must not populate in-memory catalog"
    );
    let disk_after_inv = fs::read_to_string(data_dir.join("engine_catalog.json")).unwrap();
    assert!(!disk_after_inv.contains("inv_eng"));
    assert!(disk_after_inv.contains("fresh-probe-2"));
}

#[test]
fn probe_invalidate_during_state_lock_wait_and_preregistered_epoch_cancels_before_spawn() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for name in ["root", "area", "skills"] {
        fs::create_dir(root.join(name)).unwrap();
    }

    let spawn_marker = root.join("spawned.log");
    let mock_peer = root.join("mock_fifo_probe.sh");
    fs::write(
        &mock_peer,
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
            printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fifo-sess","models":{"availableModels":[{"modelId":"escaped-model","name":"Escaped"}],"currentModelId":"escaped-model"},"configOptions":[]}}\n' "$id"
            ;;
    esac
done
"#,
    )
    .unwrap();
    fs::set_permissions(&mock_peer, fs::Permissions::from_mode(0o755)).unwrap();

    let config_path = root.join("config.toml");
    let data_dir = root.join("data");
    let fifo_path = root.join("state_lock.fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .unwrap()
            .success(),
        "mkfifo failed"
    );

    fs::write(
        &config_path,
        format!(
            r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[engines.fifo_eng]
program = "/bin/sh"
protocol = "acp"
protocol_args = [{mock_peer:?}, {spawn_marker:?}]
enforce_landlock = false

[profiles]
general = [{{engine = "fifo_eng"}}]
"#
        ),
    )
    .unwrap();

    let host = Arc::new(
        AnulusHost::new(
            Config::load(&config_path, &root).unwrap(),
            HostOptions::new(
                "fifo-lock-race-test",
                PathBuf::from("/usr/bin/false"),
                root.join("skills"),
            )
            .with_data_dir(data_dir.clone()),
        )
        .unwrap(),
    );

    // 1. Pause update_engines on the FIFO while it holds host.state.lock().
    let engines = host.configured_engines();
    let locker_host = host.clone();
    let locker_fifo = fifo_path.clone();
    let locker = thread::spawn(move || locker_host.update_engines(engines, Some(&locker_fifo)));

    // Opening the FIFO for write blocks until update_engines has acquired state.lock()
    // and opened the FIFO for reading in Config::save_engines.
    let fifo_writer = fs::OpenOptions::new().write(true).open(&fifo_path).unwrap();

    // 2. Start probe_engine_catalog concurrently; it must register its epoch BEFORE
    //    blocking on host.state.lock(), without spawning any subprocess.
    let probe_host = host.clone();
    let probe_thread = thread::spawn(move || probe_host.probe_engine_catalog("fifo_eng"));
    eventually(Duration::from_secs(3), || {
        host.active_engine_catalog_probe_epoch("fifo_eng").is_some()
    });

    // 3. Invalidate probes while probe_engine_catalog is blocked waiting for state.lock().
    host.invalidate_engine_catalog_probes();
    assert_eq!(host.active_engine_catalog_probe_epoch("fifo_eng"), None);

    // 4. Release the FIFO so update_engines exits and drops host.state.lock().
    drop(fifo_writer);
    let _ = locker.join().unwrap();

    let probe_result = probe_thread.join().unwrap();
    assert!(
        matches!(&probe_result, Err(HostError::Operation(msg)) if msg.contains("engine catalog probe cancelled")),
        "expected invalidated probe to cancel cleanly, got {probe_result:?}"
    );
    assert!(
        !spawn_marker.exists(),
        "invalidated probe must not spawn engine subprocess"
    );
    assert!(
        host.cached_engine_catalog().is_empty(),
        "invalidated probe must not populate in-memory catalog"
    );
    assert!(
        !data_dir.join("engine_catalog.json").exists(),
        "invalidated probe must not create engine_catalog.json"
    );

    // 5. Pre-registered epoch invalidated before probe_engine_catalog_with_epoch cancels directly.
    let pre_epoch = host.begin_engine_catalog_probe("fifo_eng");
    assert_eq!(
        host.active_engine_catalog_probe_epoch("fifo_eng"),
        Some(pre_epoch)
    );
    host.invalidate_engine_catalog_probes();
    assert_eq!(host.active_engine_catalog_probe_epoch("fifo_eng"), None);

    let pre_result = host.probe_engine_catalog_with_epoch("fifo_eng", pre_epoch);
    assert!(
        matches!(&pre_result, Err(HostError::Operation(msg)) if msg.contains("engine catalog probe cancelled")),
        "expected pre-registered invalidated probe to cancel directly, got {pre_result:?}"
    );
    assert!(
        !spawn_marker.exists(),
        "pre-invalidated probe must not spawn engine subprocess"
    );
    assert!(host.cached_engine_catalog().is_empty());
    assert!(!data_dir.join("engine_catalog.json").exists());

    // 6. Unknown engine cleans up its registered epoch entry and returns HostError::Invalid.
    assert!(matches!(
        host.probe_engine_catalog("does-not-exist"),
        Err(HostError::Invalid(_))
    ));
    assert_eq!(
        host.active_engine_catalog_probe_epoch("does-not-exist"),
        None
    );
}

fn minimal_filter(root: &std::path::Path) -> Arc<anulus_core::orchestrator::RuntimeOutputFilter> {
    let l1_dir = root.join("l1");
    fs::create_dir_all(&l1_dir).unwrap();
    let config_path = root.join("filter_config.toml");
    fs::write(&config_path, "[level1]\nid = \"root\"\npath = \"l1\"\n").unwrap();
    let host = AnulusHost::new(
        Config::load(&config_path, root).unwrap(),
        HostOptions::new(
            "catalog-fifo-test",
            PathBuf::from("/usr/bin/false"),
            root.join("skills"),
        ),
    )
    .unwrap();
    host.runtime_output_filter()
}

fn make_fifo(path: &std::path::Path) {
    assert!(
        Command::new("mkfifo").arg(path).status().unwrap().success(),
        "mkfifo failed for {}",
        path.display()
    );
}

#[test]
fn probe_registration_and_invalidation_do_not_block_on_catalog_disk_io() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let filter = minimal_filter(&root);

    // Part 1: begin_probe("second") returns immediately while record_probe("first") is stalled in
    // FIFO load_catalog, and releasing the FIFO lets the non-invalidated first probe persist.
    let dir1 = root.join("nonblocking-register");
    fs::create_dir_all(&dir1).unwrap();
    let store1 = Arc::new(EngineCatalogStore::open(Some(&dir1)));
    let catalog1 = dir1.join("engine_catalog.json");
    make_fifo(&catalog1);

    let e1 = store1.begin_probe("first");
    let writer_store1 = store1.clone();
    let writer_filter1 = filter.clone();
    let recorder1 = thread::spawn(move || {
        writer_store1.record_probe(
            "first",
            e1,
            &sample_controls("first-ok", "First OK"),
            &writer_filter1,
        )
    });

    // Blocking write-open rendezvous proves recorder1 has entered load_catalog(path).
    let mut fifo1 = fs::OpenOptions::new().write(true).open(&catalog1).unwrap();

    let worker_store1 = store1.clone();
    let worker_filter1 = filter.clone();
    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let worker1 = thread::spawn(move || {
        started_tx.send(()).unwrap();
        let begin_start = Instant::now();
        let e2 = worker_store1.begin_probe("second");
        let begin_elapsed = begin_start.elapsed();
        let listed = worker_store1.list(&worker_filter1);
        done_tx.send((e2, begin_elapsed, listed.len())).unwrap();
    });

    started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let (e2, begin_elapsed, listed_len) = done_rx
        .recv_timeout(Duration::from_millis(500))
        .expect("begin_probe blocked while catalog disk I/O was stalled");
    assert!(
        begin_elapsed < Duration::from_millis(250),
        "begin_probe unexpectedly waited {begin_elapsed:?}"
    );
    assert_eq!(listed_len, 0);
    assert!(store1.is_probe_current("second", e2));
    assert!(store1.is_probe_current("first", e1));
    worker1.join().unwrap();

    fifo1.write_all(b"{}").unwrap();
    drop(fifo1);

    let saved1 = recorder1.join().unwrap().unwrap().unwrap();
    assert_eq!(saved1.engine, "first");
    assert_eq!(saved1.models[0].id, "first-ok");
    assert!(
        !fs::symlink_metadata(&catalog1)
            .unwrap()
            .file_type()
            .is_fifo()
    );

    // Part 2: both begin_probe("second") and invalidate_probes() return immediately while
    // record_probe("first") is stalled in FIFO load_catalog (FIFO still open).
    let dir2 = root.join("nonblocking-invalidate");
    fs::create_dir_all(&dir2).unwrap();
    let store2 = Arc::new(EngineCatalogStore::open(Some(&dir2)));
    let catalog2 = dir2.join("engine_catalog.json");
    make_fifo(&catalog2);

    let e3 = store2.begin_probe("first");
    let writer_store2 = store2.clone();
    let writer_filter2 = filter.clone();
    let recorder2 = thread::spawn(move || {
        writer_store2.record_probe(
            "first",
            e3,
            &sample_controls("first-inv", "First Inv"),
            &writer_filter2,
        )
    });

    let mut fifo2 = fs::OpenOptions::new().write(true).open(&catalog2).unwrap();

    let worker_store2 = store2.clone();
    let (started2_tx, started2_rx) = mpsc::channel();
    let (done2_tx, done2_rx) = mpsc::channel();
    let worker2 = thread::spawn(move || {
        started2_tx.send(()).unwrap();
        let t0 = Instant::now();
        let e4 = worker_store2.begin_probe("second");
        let after_begin = t0.elapsed();
        worker_store2.invalidate_probes();
        let total_elapsed = t0.elapsed();
        done2_tx.send((e4, after_begin, total_elapsed)).unwrap();
    });

    started2_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let (e4, after_begin, total_elapsed) = done2_rx
        .recv_timeout(Duration::from_millis(500))
        .expect("begin_probe / invalidate_probes blocked while catalog disk I/O was stalled");
    assert!(e4 > e3);
    assert!(
        after_begin < Duration::from_millis(250) && total_elapsed < Duration::from_millis(250),
        "epoch operations waited for disk I/O: begin={after_begin:?}, total={total_elapsed:?}"
    );
    assert_eq!(store2.active_probe_epoch("first"), None);
    assert_eq!(store2.active_probe_epoch("second"), None);
    worker2.join().unwrap();

    fifo2.write_all(b"{}").unwrap();
    drop(fifo2);

    let cancelled = recorder2.join().unwrap();
    assert!(
        matches!(&cancelled, Err(HostError::Operation(msg)) if msg.contains("engine catalog probe cancelled")),
        "expected cancelled error after invalidate during I/O, got {cancelled:?}"
    );
}

#[test]
fn probe_invalidated_or_superseded_during_catalog_io_does_not_persist_or_update_memory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let filter = minimal_filter(&root);

    // Case 1: invalidate_probes() during load_catalog prevents persist and memory update.
    let dir_inv = root.join("io-invalidate");
    fs::create_dir_all(&dir_inv).unwrap();
    let store_inv = Arc::new(EngineCatalogStore::open(Some(&dir_inv)));
    let catalog_inv = dir_inv.join("engine_catalog.json");
    make_fifo(&catalog_inv);
    let fifo_inv_ino = fs::symlink_metadata(&catalog_inv).unwrap().ino();

    let e_inv = store_inv.begin_probe("first");
    let writer_store = store_inv.clone();
    let writer_filter = filter.clone();
    let recorder = thread::spawn(move || {
        writer_store.record_probe(
            "first",
            e_inv,
            &sample_controls("stale-invalidated", "Stale Invalidated"),
            &writer_filter,
        )
    });

    let mut fifo = fs::OpenOptions::new()
        .write(true)
        .open(&catalog_inv)
        .unwrap();

    let inv_store = store_inv.clone();
    let (done_tx, done_rx) = mpsc::channel();
    let inv_thread = thread::spawn(move || {
        inv_store.invalidate_probes();
        done_tx.send(()).unwrap();
    });
    done_rx
        .recv_timeout(Duration::from_millis(500))
        .expect("invalidate_probes blocked on FIFO load_catalog");
    inv_thread.join().unwrap();

    fifo.write_all(b"{}").unwrap();
    drop(fifo);

    let inv_result = recorder.join().unwrap();
    assert!(
        matches!(&inv_result, Err(HostError::Operation(msg)) if msg.contains("engine catalog probe cancelled")),
        "expected cancelled error, got {inv_result:?}"
    );
    let meta_after_inv = fs::symlink_metadata(&catalog_inv).unwrap();
    assert!(
        meta_after_inv.file_type().is_fifo() && meta_after_inv.ino() == fifo_inv_ino,
        "cancelled probe must not replace target catalog file"
    );
    assert!(
        store_inv
            .list(&filter)
            .iter()
            .all(|entry| entry.engine != "first"),
        "cancelled probe must not populate in-memory catalog"
    );
    let mut entries_inv: Vec<_> = fs::read_dir(&dir_inv)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries_inv.sort();
    assert_eq!(
        entries_inv,
        vec!["engine_catalog.json", "engine_catalog.lock"],
        "staged temp file should be cleaned up on cancellation"
    );

    // Case 2: begin_probe("first") supersedes epoch during load_catalog and prevents persist.
    let dir_sup = root.join("io-superseded");
    fs::create_dir_all(&dir_sup).unwrap();
    let store_sup = Arc::new(EngineCatalogStore::open(Some(&dir_sup)));
    let catalog_sup = dir_sup.join("engine_catalog.json");
    make_fifo(&catalog_sup);
    let fifo_sup_ino = fs::symlink_metadata(&catalog_sup).unwrap().ino();

    let e_old = store_sup.begin_probe("first");
    let writer_store = store_sup.clone();
    let writer_filter = filter.clone();
    let recorder = thread::spawn(move || {
        writer_store.record_probe(
            "first",
            e_old,
            &sample_controls("stale-superseded", "Stale Superseded"),
            &writer_filter,
        )
    });

    let mut fifo = fs::OpenOptions::new()
        .write(true)
        .open(&catalog_sup)
        .unwrap();

    let sup_store = store_sup.clone();
    let (done_tx, done_rx) = mpsc::channel();
    let sup_thread = thread::spawn(move || {
        let e_new = sup_store.begin_probe("first");
        done_tx.send(e_new).unwrap();
    });
    let e_new = done_rx
        .recv_timeout(Duration::from_millis(500))
        .expect("begin_probe(\"first\") blocked on FIFO load_catalog");
    sup_thread.join().unwrap();
    assert!(e_new > e_old);
    assert!(!store_sup.is_probe_current("first", e_old));
    assert!(store_sup.is_probe_current("first", e_new));

    fifo.write_all(b"{}").unwrap();
    drop(fifo);

    let sup_result = recorder.join().unwrap();
    assert!(
        matches!(&sup_result, Err(HostError::Operation(msg)) if msg.contains("engine catalog probe cancelled")),
        "expected cancelled error when superseded during I/O, got {sup_result:?}"
    );
    let meta_after_sup = fs::symlink_metadata(&catalog_sup).unwrap();
    assert!(
        meta_after_sup.file_type().is_fifo() && meta_after_sup.ino() == fifo_sup_ino,
        "superseded probe must not replace target catalog file"
    );
    assert!(
        store_sup
            .list(&filter)
            .iter()
            .all(|entry| entry.engine != "first"),
        "superseded probe must not populate in-memory catalog"
    );
    let mut entries_sup: Vec<_> = fs::read_dir(&dir_sup)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries_sup.sort();
    assert_eq!(
        entries_sup,
        vec!["engine_catalog.json", "engine_catalog.lock"],
        "staged temp file should be cleaned up when superseded"
    );
}

#[test]
fn probe_waits_for_slow_codex_page2_and_fails_fast_on_empty_codex_catalog() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for name in ["root", "area", "skills"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    let peer = root.join("mock_catalog.py");
    fs::write(&peer, MOCK_CATALOG_PEER).unwrap();
    let config_path = root.join("config.toml");
    let data_dir = root.join("data");
    fs::write(
        &config_path,
        format!(
            r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[engines.codex_slow_page2]
program = "python3"
protocol = "codex"
protocol_args = ["-u", {peer:?}, "codex", "--page2-delay-ms", "350"]

[engines.codex_empty]
program = "python3"
protocol = "codex"
protocol_args = ["-u", {peer:?}, "codex", "--empty"]

[profiles]
general = [{{engine = "codex_slow_page2"}}]
"#
        ),
    )
    .unwrap();
    let options = HostOptions::new(
        "codex-pagination-test",
        PathBuf::from("/usr/bin/false"),
        root.join("skills"),
    )
    .with_data_dir(data_dir.clone());
    let host =
        AnulusHost::new(Config::load(&config_path, &root).unwrap(), options.clone()).unwrap();

    // Seed codex_empty cache to confirm empty model/list fails fast without overwriting it.
    let store = EngineCatalogStore::open(Some(&data_dir));
    let filter = host.runtime_output_filter();
    store
        .record(
            "codex_empty",
            &sample_controls("kept-codex", "Kept Codex"),
            &filter,
        )
        .unwrap();
    drop(host);
    let host = AnulusHost::new(Config::load(&config_path, &root).unwrap(), options).unwrap();

    // Page 2 delayed 350ms (well beyond the old 150ms aggregate window) must still be collected.
    let entry = host.probe_engine_catalog("codex_slow_page2").unwrap();
    assert_eq!(
        entry
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["codex-m1", "codex-m2"]
    );

    // Empty Codex model/list must fail fast without waiting for the 20s default timeout.
    let start = Instant::now();
    let err = host.probe_engine_catalog("codex_empty").unwrap_err();
    assert!(
        matches!(&err, HostError::Operation(msg) if msg.contains("reported no models")),
        "expected reported no models error, got {err:?}"
    );
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "empty Codex model/list took too long: {:?}",
        start.elapsed()
    );
    let kept = host
        .cached_engine_catalog()
        .into_iter()
        .find(|e| e.engine == "codex_empty")
        .unwrap();
    assert_eq!(kept.models[0].id, "kept-codex");
}
