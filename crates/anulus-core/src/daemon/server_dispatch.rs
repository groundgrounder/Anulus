//! RPC request dispatch for the shared host daemon.

use super::{
    protocol::{RpcRequest, RpcResponse},
    server::SharedDaemon,
    wire_types::WireError,
};
use crate::{Config, StatsFilter, orchestrator::HostError};
use std::time::Duration;

pub(super) fn dispatch_request(shared: &SharedDaemon, request: RpcRequest) -> RpcResponse {
    let host = &shared.host;
    let map_err = |error: HostError| RpcResponse::Error {
        error: WireError::from(&error),
    };
    let result = match request {
        RpcRequest::Hello => host
            .local_hello(shared.tls_enabled())
            .map(|value| RpcResponse::Hello { value }),
        RpcRequest::Status => {
            return RpcResponse::Status {
                value: shared.status(),
            };
        }
        RpcRequest::ListSessionDir {
            session_id,
            rel_path,
            max_entries,
        } => host
            .list_session_dir(&session_id, &rel_path, max_entries)
            .map(|value| RpcResponse::RemoteDir { value }),
        RpcRequest::ReadSessionFile {
            session_id,
            rel_path,
            max_bytes,
        } => host
            .read_session_file(&session_id, &rel_path, max_bytes)
            .map(|value| RpcResponse::RemoteFile { value }),
        RpcRequest::PeerCheckCommits {
            repo_id,
            base_commit,
            recent_commits,
        } => host
            .peer_check_commits(&repo_id, &base_commit, &recent_commits)
            .map(|value| RpcResponse::PeerGitCheck { value }),
        RpcRequest::PeerUploadGitBundle {
            job_id,
            repo_id,
            chunk_index,
            total_chunks,
            data_base64,
            total_sha256,
        } => host
            .peer_upload_git_bundle(
                &job_id,
                &repo_id,
                chunk_index,
                total_chunks,
                &data_base64,
                &total_sha256,
            )
            .map(|value| RpcResponse::Bool { value }),
        RpcRequest::PeerStartRemoteJob { spec } => host
            .peer_start_remote_job(spec)
            .map(|value| RpcResponse::RemoteJobStarted { value }),
        RpcRequest::PeerPollRemoteJob { job_id, after_seq } => host
            .peer_poll_remote_job(&job_id, after_seq)
            .map(|value| RpcResponse::RemoteJobPoll { value }),
        RpcRequest::PeerRemoteJobApproval {
            job_id,
            approval_id,
            decision,
        } => host
            .peer_remote_job_approval(&job_id, approval_id, decision)
            .map(|()| RpcResponse::Unit),
        RpcRequest::PeerRemoteJobUserInput {
            job_id,
            id,
            response,
        } => host
            .peer_remote_job_user_input(&job_id, id, response)
            .map(|()| RpcResponse::Unit),
        RpcRequest::PeerRemoteJobReply {
            job_id,
            action,
            message,
            whitelist_additions,
        } => host
            .peer_remote_job_reply(&job_id, &action, &message, &whitelist_additions)
            .map(|value| RpcResponse::Json { value }),
        RpcRequest::PeerCancelRemoteJob { job_id, abort } => host
            .peer_cancel_remote_job(&job_id, abort)
            .map(|()| RpcResponse::Unit),
        RpcRequest::PeerDownloadResultBundle {
            job_id,
            chunk_index,
        } => host
            .peer_download_result_bundle(&job_id, chunk_index)
            .map(|value| RpcResponse::RemoteBundleChunk { value }),
        RpcRequest::PeerAckRemoteJob { job_id } => {
            let response = host
                .peer_ack_remote_job(&job_id)
                .map(|()| RpcResponse::Unit);
            shared.cv.notify_all();
            response
        }
        RpcRequest::Unsubscribe { sub_id } => {
            if let Some(sub) = shared.inner.lock().unwrap().subscriptions.remove(&sub_id) {
                sub.close();
            }
            return RpcResponse::Unit;
        }
        RpcRequest::Shutdown => {
            let mut inner = shared.inner.lock().unwrap();
            inner.accepting = false;
            inner.stop_requested = true;
            shared.cv.notify_all();
            return RpcResponse::Unit;
        }
        RpcRequest::ShutdownIfIdle {
            releasing_client_id,
        } => {
            let mut inner = shared.inner.lock().unwrap();
            if let Some(client_id) = releasing_client_id.as_deref() {
                inner.release_client(client_id);
            }
            let idle = shared.is_idle(&inner);
            if idle {
                inner.accepting = false;
                inner.stop_requested = true;
            }
            shared.cv.notify_all();
            return RpcResponse::Bool { value: idle };
        }
        RpcRequest::BusAddress => {
            return RpcResponse::String {
                value: host.bus_address(),
            };
        }
        RpcRequest::OverviewStatus => host
            .overview_status()
            .map(|value| RpcResponse::Overview { value }),
        RpcRequest::OverviewIfChanged { since_revision } => host
            .overview_if_changed(since_revision)
            .map(|value| RpcResponse::OverviewUpdate { value }),
        RpcRequest::LocalOverview { since_revision } => host
            .local_overview_if_changed(since_revision)
            .map(|value| RpcResponse::OverviewUpdate { value }),
        RpcRequest::FederationOverview => host
            .federation_overview()
            .map(|value| RpcResponse::FederationOverview { value }),
        RpcRequest::OpenPeerSession { peer_id, request } => host
            .open_session_on_peer(&peer_id, request.into())
            .map(|value| RpcResponse::String { value }),
        RpcRequest::InteractiveActivity => {
            let (sessions, pending) = host.interactive_activity();
            return RpcResponse::InteractiveActivity { sessions, pending };
        }
        RpcRequest::HasActiveSessions => {
            return RpcResponse::Bool {
                value: host.has_active_sessions(),
            };
        }
        RpcRequest::HasRunningWork => {
            return RpcResponse::Bool {
                value: host.has_running_work(),
            };
        }
        RpcRequest::OpenSession { request } => host
            .open_session(request.into())
            .map(|value| RpcResponse::String { value }),
        RpcRequest::ResumeSession {
            request,
            external_id,
        } => host
            .resume_session(request.into(), external_id)
            .map(|value| RpcResponse::String { value }),
        RpcRequest::ResumeHistorySession {
            history_session_id,
            request,
        } => host
            .resume_history_session(&history_session_id, request.into())
            .map(|value| RpcResponse::String { value }),
        RpcRequest::ListSessionHistory { workspace } => host
            .list_session_history(workspace.as_deref())
            .map(|value| RpcResponse::HistoryList { value }),
        RpcRequest::SaveSessionTranscript { session_id, json } => host
            .save_session_transcript(&session_id, &json)
            .map(|()| RpcResponse::Unit),
        RpcRequest::SaveSessionTranscriptBounded { session_id, json } => host
            .save_session_transcript_bounded(&session_id, &json)
            .map(|value| RpcResponse::Bool { value }),
        RpcRequest::LoadSessionTranscript { session_id } => host
            .load_session_transcript(&session_id)
            .map(|value| RpcResponse::OptString { value }),
        RpcRequest::UpdateSessionTitle { session_id, title } => host
            .update_session_title(&session_id, &title)
            .map(|value| RpcResponse::HistoryEntry { value }),
        RpcRequest::SubmitTurn { session_id, text } => host
            .submit_turn(&session_id, text)
            .map(|()| RpcResponse::Unit),
        RpcRequest::SetInheritedProxyEnv { env } => host
            .set_inherited_proxy_env(env)
            .map(|()| RpcResponse::Unit),
        RpcRequest::CancelQueuedTurn {
            session_id,
            queued_id,
        } => host
            .cancel_queued_turn(&session_id, queued_id)
            .map(|value| RpcResponse::OptString { value }),
        RpcRequest::SetSessionModel {
            session_id,
            model_id,
        } => host
            .set_session_model(&session_id, model_id)
            .map(|()| RpcResponse::Unit),
        RpcRequest::SetSessionThoughtLevel {
            session_id,
            level_id,
        } => host
            .set_session_thought_level(&session_id, level_id)
            .map(|()| RpcResponse::Unit),
        RpcRequest::SetSessionPermissionMode { session_id, mode } => host
            .set_session_permission_mode(&session_id, mode)
            .map(|()| RpcResponse::Unit),
        RpcRequest::SessionControls { session_id } => {
            return RpcResponse::Controls {
                value: host.session_controls(&session_id),
            };
        }
        RpcRequest::SessionReplayedEntries { session_id } => {
            return RpcResponse::ReplayedEntries {
                value: host.session_replayed_entries(&session_id),
            };
        }
        RpcRequest::CancelTurn { session_id } => {
            host.cancel_turn(&session_id).map(|()| RpcResponse::Unit)
        }
        RpcRequest::DecideApproval {
            session_id,
            approval_id,
            decision,
        } => host
            .decide_approval(&session_id, approval_id, decision)
            .map(|()| RpcResponse::Unit),
        RpcRequest::RespondUserInput {
            session_id,
            id,
            response,
        } => host
            .respond_user_input(&session_id, id, response)
            .map(|()| RpcResponse::Unit),
        RpcRequest::PendingUserInputs { session_id } => host
            .pending_user_inputs(&session_id)
            .map(|value| RpcResponse::UserInputs { value }),
        RpcRequest::DismissExitedSession { session_id } => {
            let response = host
                .dismiss_exited_session(&session_id)
                .map(|()| RpcResponse::Unit);
            shared.cv.notify_all();
            response
        }
        RpcRequest::DismissUndeliveredReceipt { receipt_id } => host
            .dismiss_undelivered_receipt(&receipt_id)
            .map(|()| RpcResponse::Unit),
        RpcRequest::ConfirmDispatch { job_id, allow } => host
            .confirm_dispatch(&job_id, allow)
            .map(|value| RpcResponse::Json { value }),
        RpcRequest::SessionProtocol { session_id } => {
            return RpcResponse::SessionProtocol {
                value: host.session_protocol(&session_id),
            };
        }
        RpcRequest::SessionObservability { session_id } => {
            return RpcResponse::Observability {
                value: host.session_observability(&session_id),
            };
        }
        RpcRequest::KillSession { session_id } => {
            let response = host.kill_session(&session_id).map(|()| RpcResponse::Unit);
            shared.cv.notify_all();
            response
        }
        RpcRequest::ConfiguredProfiles => {
            return RpcResponse::Profiles {
                value: host.configured_profiles(),
            };
        }
        RpcRequest::ConfiguredProfileDescriptions => {
            return RpcResponse::ProfileDescriptions {
                value: host.configured_profile_descriptions(),
            };
        }
        RpcRequest::ConfiguredEngines => {
            return RpcResponse::Engines {
                value: host.configured_engines(),
            };
        }
        RpcRequest::CachedEngineCatalog => {
            return RpcResponse::EngineCatalog {
                value: host.cached_engine_catalog(),
            };
        }
        RpcRequest::BeginEngineCatalogProbe { engine_id } => {
            return RpcResponse::U64 {
                value: host.begin_engine_catalog_probe(&engine_id),
            };
        }
        RpcRequest::ProbeEngineCatalog { engine_id } => host
            .probe_engine_catalog(&engine_id)
            .map(|value| RpcResponse::EngineCatalogEntry { value }),
        RpcRequest::ProbeEngineCatalogWithEpoch {
            engine_id,
            probe_epoch,
        } => host
            .probe_engine_catalog_with_epoch(&engine_id, probe_epoch)
            .map(|value| RpcResponse::EngineCatalogEntry { value }),
        RpcRequest::ProbeEngineCatalogWithTimeout {
            engine_id,
            timeout_ms,
        } => host
            .probe_engine_catalog_with_timeout(&engine_id, Duration::from_millis(timeout_ms))
            .map(|value| RpcResponse::EngineCatalogEntry { value }),
        RpcRequest::ProbeEngineCatalogWithEpochAndTimeout {
            engine_id,
            probe_epoch,
            timeout_ms,
        } => host
            .probe_engine_catalog_with_epoch_and_timeout(
                &engine_id,
                probe_epoch,
                Duration::from_millis(timeout_ms),
            )
            .map(|value| RpcResponse::EngineCatalogEntry { value }),
        RpcRequest::InvalidateEngineCatalogProbes => {
            host.invalidate_engine_catalog_probes();
            return RpcResponse::Unit;
        }
        RpcRequest::ActiveEngineCatalogProbeEpoch { engine_id } => {
            return RpcResponse::OptU64 {
                value: host.active_engine_catalog_probe_epoch(&engine_id),
            };
        }
        RpcRequest::ProbeSnapshot => {
            return RpcResponse::ProbeSnapshot {
                value: host.probe_snapshot(),
            };
        }
        RpcRequest::UpdateEngines { engines, path } => host
            .update_engines(engines, path.as_deref())
            .map(|()| RpcResponse::Unit),
        RpcRequest::RuntimeSettings => {
            return RpcResponse::RuntimeSettings {
                value: host.runtime_settings(),
            };
        }
        RpcRequest::UpdateRuntimeSettings { settings, path } => host
            .update_runtime_settings(settings, path.as_deref())
            .map(|()| RpcResponse::Unit),
        RpcRequest::UpdateSettingsAndEngines {
            settings,
            engines,
            path,
        } => host
            .update_settings_and_engines(settings, engines, path.as_deref())
            .map(|()| RpcResponse::Unit),
        RpcRequest::ConfiguredWorkspaces => {
            return RpcResponse::Workspaces {
                value: host.configured_workspaces(),
            };
        }
        RpcRequest::UpdateAllSettings {
            settings,
            workspaces,
            engines,
            path,
        } => host
            .update_all_settings(settings, workspaces, engines, &path)
            .map(|()| RpcResponse::Unit),
        RpcRequest::UpdateFullSettings {
            settings,
            workspaces,
            engines,
            profiles,
            path,
        } => host
            .update_full_settings(settings, workspaces, engines, profiles, &path)
            .map(|()| RpcResponse::Unit),
        RpcRequest::UpdateFullSettingsWithDescriptions {
            settings,
            workspaces,
            engines,
            profiles,
            profile_descriptions,
            path,
        } => host
            .update_full_settings_with_descriptions(
                settings,
                workspaces,
                engines,
                profiles,
                profile_descriptions,
                &path,
            )
            .map(|()| RpcResponse::Unit),
        RpcRequest::ApplyConfig {
            toml_source,
            base_dir,
            home_dir,
        } => Config::parse(&toml_source, &base_dir, &home_dir)
            .map_err(HostError::operation)
            .and_then(|loaded| host.apply_config(loaded))
            .map(|()| RpcResponse::Unit),
        RpcRequest::ReloadConfig { path } => host.reload_config(&path).map(|()| RpcResponse::Unit),
        RpcRequest::RecordHumanEvent {
            workspace,
            task_id,
            event,
            report_path,
            artifact_version,
            summary,
        } => host
            .record_human_event(
                &workspace,
                &task_id,
                event,
                report_path.as_deref(),
                artifact_version.as_deref(),
                &summary,
            )
            .map(|value| RpcResponse::Json { value }),
        RpcRequest::StatsReport {
            workspace,
            host: host_filter,
            start,
            end,
            engines,
        } => host
            .stats_report(&StatsFilter {
                workspace: workspace.as_deref(),
                host: host_filter.as_deref(),
                start,
                end,
                engines: engines.as_ref(),
            })
            .map(|value| RpcResponse::StatsReport {
                value: value.into(),
            }),
        RpcRequest::Lease { .. } | RpcRequest::SubscribeSessionEvents { .. } => {
            return RpcResponse::Error {
                error: WireError::Invalid {
                    message: "streaming request requires dedicated connection".into(),
                },
            };
        }
    };
    result.unwrap_or_else(map_err)
}
