use super::*;
use serde::{Deserialize, Serialize};
use std::{
    io::{ErrorKind, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct UndeliveredReceipt {
    pub receipt_id: String,
    pub workspace: String,
    pub caller_session_id: String,
    pub job_id: String,
    pub batch_id: Option<String>,
    pub role: Role,
    pub task_id: String,
    pub brief_version: Option<BriefVersion>,
    pub status: String,
    pub reason_code: ReasonCode,
    pub engine: String,
    pub model: Option<String>,
    pub report_path: Option<PathBuf>,
    pub artifact_version: Option<String>,
    pub execution_cwd: PathBuf,
    pub summary: String,
    pub envelope: String,
    pub created_at: crate::ledger::Timestamp,
}

pub(super) struct ReceiptCaller {
    pub role: Role,
    pub workspace: String,
    pub introduced: bool,
}

pub(super) struct ReceiptStore {
    path: Option<PathBuf>,
    pending: Vec<UndeliveredReceipt>,
    retry_at: Instant,
}

impl ReceiptStore {
    pub(super) fn open(data_dir: Option<&Path>) -> Result<Self> {
        let store = Self {
            path: data_dir.map(|directory| directory.join("undelivered_receipts.json")),
            pending: Vec::new(),
            retry_at: Instant::now(),
        };
        store.read()?;
        Ok(store)
    }

    fn read(&self) -> Result<Vec<UndeliveredReceipt>> {
        let Some(path) = &self.path else {
            return Ok(Vec::new());
        };
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(HostError::operation),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(HostError::operation(error)),
        }
    }

    fn update<T>(
        &self,
        change: impl FnOnce(&mut Vec<UndeliveredReceipt>) -> Result<T>,
    ) -> Result<T> {
        let path = self.path.as_ref().expect("persistent receipt store");
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(path.with_extension("lock"))
            .map_err(HostError::operation)?;
        lock.lock().map_err(HostError::operation)?;
        let mut receipts = self.read()?;
        let result = change(&mut receipts)?;
        let directory = path.parent().expect("receipt storage directory");
        let mut staged =
            tempfile::NamedTempFile::new_in(directory).map_err(HostError::operation)?;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(HostError::operation)?;
        serde_json::to_writer(&mut staged, &receipts).map_err(HostError::operation)?;
        staged.write_all(b"\n").map_err(HostError::operation)?;
        staged.as_file().sync_all().map_err(HostError::operation)?;
        staged
            .persist(path)
            .map_err(|error| HostError::operation(error.error))?;
        Ok(result)
    }

    pub(super) fn add(&mut self, receipts: Vec<UndeliveredReceipt>) -> Result<()> {
        self.pending.extend(receipts);
        self.flush()
    }

    pub(super) fn flush_now(&mut self) -> Result<()> {
        self.flush()
    }

    fn flush(&mut self) -> Result<()> {
        if self.path.is_some() && !self.pending.is_empty() {
            self.retry_at = Instant::now() + Duration::from_secs(1);
            self.update(|receipts| {
                receipts.extend(self.pending.iter().cloned());
                Ok(())
            })?;
            self.pending.clear();
        }
        Ok(())
    }

    pub(super) fn retry(&mut self) -> Result<()> {
        if Instant::now() >= self.retry_at {
            self.flush()?;
        }
        Ok(())
    }

    pub(super) fn list(&self) -> Result<Vec<UndeliveredReceipt>> {
        let mut receipts = self.read()?;
        receipts.extend(self.pending.iter().cloned());
        receipts.sort_unstable_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.receipt_id.cmp(&b.receipt_id))
        });
        Ok(receipts)
    }

    fn dismiss(&mut self, id: &str, workspace: Option<&str>) -> Result<()> {
        let remove = |receipts: &mut Vec<UndeliveredReceipt>| {
            let index = receipts
                .iter()
                .position(|receipt| {
                    receipt.receipt_id == id
                        && workspace.is_none_or(|workspace| workspace == receipt.workspace)
                })
                .ok_or_else(|| {
                    GuardrailError::new(
                        crate::ErrorCode::ErrUnauthorized,
                        "receipt is unavailable in this workspace",
                    )
                })?;
            receipts.remove(index);
            Ok(())
        };
        if self.pending.iter().any(|receipt| receipt.receipt_id == id) {
            return remove(&mut self.pending);
        }
        if self.path.is_some() {
            self.update(remove)
        } else {
            remove(&mut self.pending)
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AckReceipt {
    receipt_id: String,
}

impl AnulusHost {
    pub fn dismiss_undelivered_receipt(&self, receipt_id: &str) -> Result<()> {
        if let Some(remote) = &self.remote {
            return remote.dismiss_undelivered_receipt(receipt_id);
        }
        self.state
            .lock()
            .unwrap()
            .receipts
            .dismiss(receipt_id, None)
    }
}

impl State {
    pub(super) fn ack_receipt(
        &mut self,
        identity: &Identity,
        request: AckReceipt,
    ) -> Result<Value> {
        let workspace = self.governance(identity)?.to_owned();
        self.receipts
            .dismiss(&request.receipt_id, Some(&workspace))?;
        Ok(json!({"ok":true, "receipt_id":request.receipt_id}))
    }

    pub(super) fn make_receipt(
        &self,
        job: &Job,
        result: &JobResult,
        envelope: String,
    ) -> Result<UndeliveredReceipt> {
        let workspace = self
            .receipt_callers
            .get(&job.caller_session)
            .map(|caller| caller.workspace.clone())
            .unwrap_or_else(|| job.workspace.clone());
        let mut receipt = UndeliveredReceipt {
            receipt_id: new_id("receipt")?,
            workspace,
            caller_session_id: job.caller_session.clone(),
            job_id: job.id.clone(),
            batch_id: job.batch.clone(),
            role: job.role,
            task_id: job.task.clone(),
            brief_version: (job.role != Role::L2Handoff).then_some(job.version),
            status: result.wire_status().as_str().unwrap_or("failed").into(),
            reason_code: result.reason,
            engine: job.stack.engine.clone(),
            model: result.observed.model.clone(),
            report_path: result.report.clone(),
            artifact_version: result.artifact.clone(),
            execution_cwd: job.cwd.clone(),
            summary: result.summary.clone(),
            envelope,
            created_at: DateTime::<Utc>::from(SystemTime::now()).fixed_offset(),
        };
        self.output_filter.scrub_receipt(&mut receipt);
        Ok(receipt)
    }

    pub(super) fn opening_context(&self, session_id: &str) -> Result<Option<String>> {
        let Some(caller) = self
            .receipt_callers
            .get(session_id)
            .filter(|caller| !caller.introduced)
        else {
            return Ok(None);
        };
        let reminders = match caller.role {
            Role::L1 => {
                "Use anulus_status to check active jobs and write locks. This role cannot dispatch."
            }
            _ => {
                "Read the role skill before using anulus_dispatch, anulus_reply or anulus_handoff. Check anulus_status for active jobs and locks."
            }
        };
        let mut context = format!(
            "\n\n[Anulus host context]\nRole: {}\nWorkspace: {}\nRole skill: {}\n{reminders}",
            caller.role,
            caller.workspace,
            self.skill_path(caller.role).display(),
        );
        let receipts: Vec<_> = self
            .receipts
            .list()?
            .into_iter()
            .filter(|receipt| receipt.workspace == caller.workspace)
            .take(10)
            .collect();
        if !receipts.is_empty() {
            context.push_str("\nUndelivered receipts in this workspace. Check task and project ownership before processing.");
            if caller.role == Role::L2Interactive {
                context.push_str(" Call anulus_ack_receipt only for a receipt you have verified and handled for this project. Leave other projects' receipts pending.");
            }
            for receipt in receipts {
                let summary: String = receipt.summary.chars().take(160).collect();
                context.push_str(&format!("\n{}", json!({
                    "receipt_id":receipt.receipt_id,"task_id":receipt.task_id,"brief_version":receipt.brief_version,
                    "status":receipt.status,"report_path":receipt.report_path,"summary":summary
                })));
            }
        }
        Ok(Some(self.output_filter.text(context)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_context_starts_with_blank_line_separator() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let global = root.join("global");
        let domain = root.join("domain");
        let skills = root.join("skills");
        for dir in [&global, &domain, &skills] {
            fs::create_dir_all(dir).unwrap();
        }
        let config_src = format!(
            r#"
[level1]
id = "global"
path = {global:?}

[[level2]]
id = "domain"
path = {domain:?}

[engines.example]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
enforce_landlock = false

[profiles]
general = [{{ engine = "example" }}]
"#
        );
        let config = Config::parse(&config_src, &root, &root).unwrap();
        let host = AnulusHost::new(
            config,
            HostOptions::new("host-a", PathBuf::from("/usr/bin/false"), skills),
        )
        .unwrap();
        let mut state = host.state.lock().unwrap();
        state.receipt_callers.insert(
            "sess_test".into(),
            ReceiptCaller {
                role: Role::L2Interactive,
                workspace: "domain".into(),
                introduced: false,
            },
        );
        let context = state.opening_context("sess_test").unwrap().unwrap();
        assert!(
            context.starts_with("\n\n[Anulus host context]"),
            "unexpected opening context prefix: {context:?}"
        );
    }
}
