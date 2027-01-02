//! Foreground `L1 -> L2_INTERACTIVE` session launch (`anulus_open_session`).

use super::*;
use crate::daemon::{DaemonClient, DaemonTransport};

#[derive(Clone, Debug)]
pub(super) struct PendingOpenSession {
    pub id: String,
    pub caller_session: String,
    pub opened_by: SessionOrigin,
    pub target_host_id: String,
    pub remote_transport: Option<DaemonTransport>,
    pub home_dir: PathBuf,
    pub target_workspace: String,
    pub initial_prompt: String,
    pub title: String,
    pub profile: String,
    pub auto_submit: bool,
    pub permission_mode: Option<ProtocolPermissionMode>,
}

fn derive_title(explicit: Option<String>, prompt: &str) -> Result<String> {
    if let Some(raw) = explicit {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(HostError::invalid("title must not be blank"));
        }
        return Ok(trimmed.chars().take(120).collect());
    }
    let derived = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Session");
    Ok(derived.chars().take(80).collect())
}

fn notify_session_opened(
    state: &mut State,
    caller_session: &str,
    host_id: &str,
    workspace: &str,
    session_id: &str,
) {
    if state.caller_closed(caller_session) {
        return;
    }
    let envelope = format!(
        "[ANULUS SESSION OPENED] host={host_id} workspace={workspace} session_id={session_id}"
    );
    if let Some(protocol) = state.protocols.get(caller_session)
        && let Ok(wakes) = protocol.enqueue_receipts(envelope, Vec::new())
    {
        state.defer_wakes(wakes);
    }
}

fn prepare_open_session(
    state: &State,
    identity: &Identity,
    request: protocol::OpenSession,
) -> Result<PendingOpenSession> {
    if !state.registry.contains(&identity.session_id) {
        return Err(denied("the calling session has ended"));
    }
    let target_workspace = request.target_workspace.trim().to_owned();
    if target_workspace.is_empty() {
        return Err(HostError::invalid("target_workspace must not be blank"));
    }
    if request.initial_prompt.trim().is_empty() {
        return Err(HostError::invalid("initial_prompt must not be blank"));
    }
    let title = derive_title(request.title, &request.initial_prompt)?;
    let profile = match request.profile {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(HostError::invalid("profile must not be blank"));
            }
            trimmed.to_owned()
        }
        None => "general".to_owned(),
    };
    let local_host_id = state
        .config
        .effective_host_id(&state.options.host)
        .to_owned();
    let opened_by = SessionOrigin {
        host_id: local_host_id.clone(),
        session_id: identity.session_id.clone(),
    };
    let requested_host = request
        .target_host
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let permission_mode = state.inherited_permission_mode(&identity.session_id);
    let (target_host_id, remote_transport) = match requested_host {
        None => {
            validate_local_level2(state, &target_workspace, &profile)?;
            (local_host_id, None)
        }
        Some(host) if host == local_host_id => {
            validate_local_level2(state, &target_workspace, &profile)?;
            (local_host_id, None)
        }
        Some(peer_id) => {
            let transport =
                DaemonTransport::from_peer(peer_id, &state.config, state.data_dir.as_deref())?;
            (peer_id.to_owned(), Some(transport))
        }
    };
    Ok(PendingOpenSession {
        id: new_id("job")?,
        caller_session: identity.session_id.clone(),
        opened_by,
        target_host_id,
        remote_transport,
        home_dir: state.config.home_dir().to_path_buf(),
        target_workspace,
        initial_prompt: request.initial_prompt,
        title,
        profile,
        auto_submit: request.auto_submit,
        permission_mode,
    })
}

fn validate_local_level2(state: &State, workspace_id: &str, profile: &str) -> Result<()> {
    if !state
        .config
        .level2
        .iter()
        .any(|workspace| workspace.id == workspace_id)
    {
        return Err(HostError::invalid(
            "target_workspace must be a configured level2 workspace",
        ));
    }
    select_l3_candidate(&state.config, profile, None, None).map_err(HostError::operation)?;
    Ok(())
}

fn execute_local_open(state: &mut State, pending: &PendingOpenSession) -> Result<Value> {
    let target_ws = state
        .config
        .level2
        .iter()
        .find(|workspace| workspace.id == pending.target_workspace)
        .cloned()
        .ok_or_else(|| {
            HostError::invalid("target_workspace must be a configured level2 workspace")
        })?;
    let stack = select_l3_candidate(&state.config, &pending.profile, None, None)
        .map_err(HostError::operation)?;
    let session_id = new_id("sess")?;
    let chain = vec![target_ws.id.clone()];
    let label = normalize_label(Some(pending.title.clone()));
    state.spawn(SessionLaunch {
        id: &session_id,
        role: Role::L2Interactive,
        workspace: &target_ws.id,
        cwd: &target_ws.path,
        stack: &stack,
        proxy_override: &ProxyOverride::FollowRules,
        chain: &chain,
        job: None,
        label: label.as_deref(),
        external_id: None,
        permission_mode: pending.permission_mode,
        reuse_history: false,
    })?;
    state.record_session_opening_meta(
        &session_id,
        SessionOpeningMeta {
            opened_by: Some(pending.opened_by.clone()),
            initial_draft: Some(pending.initial_prompt.clone()),
        },
    );
    state.activate_protocol(&session_id);
    if pending.auto_submit
        && let Err(submit_error) =
            state.submit_user_turn(&session_id, pending.initial_prompt.clone())
    {
        notify_session_opened(
            state,
            &pending.caller_session,
            &pending.target_host_id,
            &target_ws.id,
            &session_id,
        );
        return Ok(json!({
            "ok": false,
            "error_code": "ERR_RUNTIME",
            "message": format!(
                "opened session {session_id}, but initial prompt submission failed: {submit_error}"
            ),
            "host_id": pending.target_host_id,
            "workspace": target_ws.id,
            "session_id": session_id,
            "title": pending.title,
            "opened_by": pending.opened_by,
            "initial_draft": pending.initial_prompt,
            "auto_submitted": false,
        }));
    }
    notify_session_opened(
        state,
        &pending.caller_session,
        &pending.target_host_id,
        &target_ws.id,
        &session_id,
    );
    let mut response = json!({
        "ok": true,
        "host_id": pending.target_host_id,
        "workspace": target_ws.id,
        "session_id": session_id,
        "title": pending.title,
        "opened_by": pending.opened_by,
        "auto_submitted": pending.auto_submit,
    });
    if !pending.auto_submit {
        response["initial_draft"] = json!(pending.initial_prompt);
    }
    Ok(response)
}

fn execute_remote_open(
    state: &StateLock,
    pending: &PendingOpenSession,
    federation: Option<&Arc<peer_federation::PeerFederation>>,
) -> Result<Value> {
    let transport = pending
        .remote_transport
        .clone()
        .expect("remote transport must be present");
    let client = DaemonClient::attach_transport(transport, pending.home_dir.clone(), false)?;
    let outcome = (|| -> Result<(Value, String, String)> {
        let hello = client.hello()?;
        let workspaces = client.try_configured_workspaces()?;
        if !workspaces
            .level2
            .iter()
            .any(|entry| entry.id == pending.target_workspace)
        {
            return Err(HostError::invalid(
                "target_workspace must be a configured level2 workspace on target_host",
            ));
        }
        let mut req = SessionRequest::new(
            Role::L2Interactive,
            pending.target_workspace.clone(),
            pending.profile.clone(),
        );
        req.label = Some(pending.title.clone());
        req.permission_mode = pending.permission_mode;
        let raw_session_id = client.open_session_with_opening(
            req,
            Some(pending.opened_by.clone()),
            Some(pending.initial_prompt.clone()),
        )?;
        let session_id = format_peer_session_id(&pending.target_host_id, &raw_session_id);
        if pending.auto_submit
            && let Err(submit_error) =
                client.submit_turn(&raw_session_id, pending.initial_prompt.clone())
        {
            if let Some(federation) = federation {
                federation.refresh_peer_with_client(&pending.target_host_id, &client);
            }
            let payload = json!({
                "ok": false,
                "error_code": "ERR_RUNTIME",
                "message": format!(
                    "opened remote session {session_id}, but initial prompt submission failed: {submit_error}"
                ),
                "host_id": hello.host_id,
                "workspace": pending.target_workspace,
                "session_id": session_id,
                "raw_session_id": raw_session_id,
                "title": pending.title,
                "opened_by": pending.opened_by,
                "initial_draft": pending.initial_prompt,
                "auto_submitted": false,
            });
            return Ok((payload, hello.host_id, session_id));
        }
        if let Some(federation) = federation {
            federation.refresh_peer_with_client(&pending.target_host_id, &client);
        }
        let mut payload = json!({
            "ok": true,
            "host_id": hello.host_id,
            "workspace": pending.target_workspace,
            "session_id": session_id,
            "raw_session_id": raw_session_id,
            "title": pending.title,
            "opened_by": pending.opened_by,
            "auto_submitted": pending.auto_submit,
        });
        if !pending.auto_submit {
            payload["initial_draft"] = json!(pending.initial_prompt);
        }
        Ok((payload, hello.host_id, session_id))
    })();
    client.detach();
    let (payload, host_id, session_id) = outcome?;
    {
        let mut guard = state.lock().unwrap();
        notify_session_opened(
            &mut guard,
            &pending.caller_session,
            &host_id,
            &pending.target_workspace,
            &session_id,
        );
    }
    Ok(payload)
}

pub(super) fn open_session(
    state: &StateLock,
    identity: &Identity,
    request: protocol::OpenSession,
) -> Result<Value> {
    let (pending, federation) = {
        let mut guard = state.lock().unwrap();
        let pending = prepare_open_session(&guard, identity, request)?;
        if guard.config.confirm_before_dispatch {
            let response = json!({
                "ok": true,
                "job_id": pending.id,
                "status": "awaiting_approval",
                "host_id": pending.target_host_id,
                "workspace": pending.target_workspace,
                "title": pending.title,
                "opened_by": pending.opened_by,
                "auto_submitted": pending.auto_submit,
            });
            guard
                .pending_open_sessions
                .insert(pending.id.clone(), pending);
            return Ok(response);
        }
        if pending.remote_transport.is_none() {
            return execute_local_open(&mut guard, &pending);
        }
        (pending, guard.peer_federation.clone())
    };
    execute_remote_open(state, &pending, federation.as_ref())
}

pub(super) fn confirm_open_session(state: &StateLock, job_id: &str, allow: bool) -> Result<Value> {
    let (pending, federation) = {
        let mut guard = state.lock().unwrap();
        let pending = guard
            .pending_open_sessions
            .remove(job_id)
            .ok_or_else(|| HostError::invalid("job is not awaiting dispatch approval"))?;
        if !allow {
            return Ok(json!({
                "ok": true,
                "job_id": job_id,
                "status": "rejected",
            }));
        }
        if pending.remote_transport.is_none() {
            return execute_local_open(&mut guard, &pending);
        }
        (pending, guard.peer_federation.clone())
    };
    execute_remote_open(state, &pending, federation.as_ref())
}
