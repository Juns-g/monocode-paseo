//! The host owns agent execution. Desktop disconnection never cancels it.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use monocode_core::{
    agent::{Decision, Question, QuestionItem, QuestionOption},
    store::{RemoteSession, RemoteUpload},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
};

/// Network runs without Store ownership; an unchanged directory never acquires
/// the bulk-import lock. Contended refreshes yield to explicit UI/send operations.
pub(crate) struct ProjectIndex {
    pub(crate) project: String,
    pub(crate) presentation: HashMap<i64, serde_json::Value>,
    pub(crate) remote_folders:
        HashMap<i64, (String, u64, Option<monocode_core::session_groups::RemoteFolder>)>,
    pub(crate) started_by: HashMap<i64, i64>,
    pub(crate) summaries: Vec<(Session, bool, bool, bool)>,
    pub(crate) retained: HashSet<i64>,
    pub(crate) revision: Option<String>,
    pub(crate) lock_ms: f64,
    pub(crate) structural_revision: Option<String>,
    pub(crate) fetch_epoch: u64,
}
pub(crate) fn refresh_project_index(
    store: &Database,
    client: &monocode_core::remote::Connections,
    project_key: &str,
    revision: Option<&str>,
    conditional: bool,
) -> Result<Option<ProjectIndex>, String> {
    let (project, mutations) = {
        let guard = match store.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
            Err(_) => return Err("Native session store unavailable".into()),
        };
        let project = guard
            .remote_projects()?
            .into_values()
            .find(|p| p.key == project_key)
            .ok_or("Remote project identity is missing")?;
        (project, guard.remote_mutations())
    };
    let machine = client.machine_for_environment(&project.environment_id)?;
    let fetch_epoch = monocode_core::store::Store::next_remote_sync_epoch();
    let mut params = json!({"projectId":project.project_id});
    if conditional {
        params["withRevision"] = json!(true);
        params["revision"] = json!(revision);
    }
    let response = client.request(&machine.id, "sessions.list", params)?;
    if response["unchanged"] == true {
        if !conditional || revision.is_none() || response["revision"].as_str() != revision {
            return Err("Invalid unchanged project revision".into());
        }
        return Ok(None);
    }
    let values = response
        .as_array()
        .or_else(|| response["values"].as_array())
        .ok_or("Invalid remote session list")?;
    let guard = match store.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
        Err(_) => return Err("Native session store unavailable".into()),
    };
    // A rename/archive/pin or newer index sync ran while this list was in flight:
    // the host may have answered from before it. Keep the newer state.
    if guard.remote_mutations() != mutations || guard.remote_sync_epoch(&project.key) >= fetch_epoch
    {
        return Ok(None);
    }
    let started = std::time::Instant::now();
    let registered = guard.sync_remote_summaries(&project, values)?;
    guard.advance_remote_sync_epoch(&project.key, fetch_epoch);
    let started_by = guard.started_links()?;
    let presentation=registered.iter().zip(values).map(|(r,v)|(r.summary.id,serde_json::json!({"bucket":v["paseoBucket"],"enteredAt":v["paseoStatusEnteredAt"],"createdAt":v["createdAt"],"workspaceAnchor":v["paseoWorkspaceAnchor"],"paseoAgentId":v["id"],"paseoCwd":v["cwd"],"paseoArchiveParentAgentId":v.get("paseoArchiveParentAgentId").unwrap_or(&v["paseoParentAgentId"]),"paseoSubagentParentId":v["paseoSubagentParentId"],"paseoSubagentParentServerId":v["paseoSubagentParentServerId"]}))).collect();
    let remote_folders = registered
        .iter()
        .zip(values)
        .filter_map(|(r, v)| {
            let agent_id = v["id"].as_str()?.trim();
            if agent_id.is_empty() {
                return None;
            }
            Some((
                r.summary.id,
                (
                    agent_id.to_owned(),
                    r.summary.updated_at,
                    monocode_core::session_groups::RemoteFolder::from_json(&v["paseoFolder"]),
                ),
            ))
        })
        .collect();
    let summaries = registered
        .into_iter()
        .zip(values)
        .map(|(r, v)| (r.summary, r.running, r.needs_input, v["draft"] == true))
        .collect();
    let retained = guard
        .sessions()?
        .into_iter()
        .filter(|s| s.cwd == project.key)
        .map(|s| s.id)
        .collect();
    let lock_ms = started.elapsed().as_secs_f64() * 1000.;
    Ok(Some(ProjectIndex {
        project: project.key,
        presentation,
        remote_folders,
        started_by,
        summaries,
        retained,
        revision: response["revision"].as_str().map(str::to_owned),
        lock_ms,
        structural_revision: response["structuralRevision"].as_str().map(str::to_owned),
        fetch_epoch,
    }))
}

fn update(status: impl Into<String>, finished: bool) -> Update {
    Update {
        worktree_cwd: None,
        commands: None,
        provider_turn_id: None,
        turn_ready: false,
        follow_up_delivered: vec![],
        follow_up_errors: vec![],
        follow_up_deferred: vec![],
        delivered: None,
        start: 0,
        rows: vec![],
        window: None,
        provider_id: None,
        model: None,
        config_model: None,
        config_settings: None,
        title: None,
        context: None,
        metrics: None,
        usage_limit: None,
        background: None,
        approvals: vec![],
        approvals_resolved: vec![],
        questions: vec![],
        questions_resolved: vec![],
        handoff: None,
        status: status.into(),
        finished,
    }
}
fn command(kind: &str, session_id: Option<&str>) -> Value {
    let mut value = json!({"type":kind,"commandId":monocode_core::mono::new_id()});
    if let Some(id) = session_id {
        value["sessionId"] = json!(id);
    }
    value
}
pub(crate) fn host_model(provider: &str, model: Option<&str>) -> Result<String, String> {
    let model = model
        .filter(|value| !value.trim().is_empty())
        .ok_or("Choose a model on the remote machine before sending")?;
    Ok(if model.starts_with(&format!("{provider}:")) {
        model.into()
    } else {
        format!("{provider}:{model}")
    })
}
fn model_settings(provider: &str, settings: &Settings) -> HashMap<String, String> {
    monocode_core::remote::protocol::wire_model_settings(provider, settings)
}
/// Serializes command preparation with idle setting updates, draft renames,
/// and deletion for this desktop session, while observation itself never holds
/// an operation lock.
fn operation_lock(store: &Database, id: i64) -> Arc<Mutex<()>> {
    monocode_core::store::Store::remote_mutation_lock(store, id)
}
fn configure_command(
    provider: &str,
    settings: &Settings,
    session_id: &str,
) -> Result<Value, String> {
    let mut value = command("configure", Some(session_id));
    value["model"] = json!(host_model(provider, settings.model.as_deref())?);
    value["modelSettings"] = json!(model_settings(provider, settings));
    value["runtimeMode"] = json!(settings.access.id());
    Ok(value)
}
/// Called off-thread after saving an idle remote conversation's settings.
/// Read the latest settings after acquiring the operation lock so an older
/// background callback cannot overwrite a more recent model/access choice.
pub(crate) fn configure_saved(store: Database, id: i64) -> Result<(), String> {
    let lock = operation_lock(&store, id);
    let _guard = lock.lock().map_err(|_| "Remote session is unavailable")?;
    let (mut binding, settings) = {
        let store = locked(&store)?;
        let Some(binding) = store.remote_session(id)? else {
            return Ok(());
        };
        if binding.session_id.is_none() || !binding.outbox.is_empty() {
            return Ok(());
        }
        (binding, store.agent_settings(id)?.unwrap_or_default())
    };
    let client = monocode_core::remote::default_connections()?;
    let machine = binding.machine(&client)?;
    let snapshot =
        client.load_session(&machine.id, binding.session_id.as_deref().unwrap(), None)?;
    if snapshot["status"] == "running" {
        return Ok(());
    }
    let next = configure_command(
        &binding.summary.provider,
        &settings,
        binding.session_id.as_deref().unwrap(),
    )?;
    if next["model"] == snapshot["session"]["model"]
        && next["modelSettings"] == snapshot["session"]["modelSettings"]
        && next["runtimeMode"] == snapshot["session"]["runtimeMode"]
    {
        return Ok(());
    }
    binding.outbox.push(next);
    journal(&store, &binding)?;
    dispatch_outbox(&client, &machine.id, &store, &mut binding).map(|_| ())
}

fn journal(store: &Database, binding: &RemoteSession) -> Result<(), String> {
    locked(store)?.save_remote_session(binding)
}
/// Commit durable state before changing the worker's view of pending commands.
fn commit(
    store: &Database,
    binding: &mut RemoteSession,
    next: RemoteSession,
) -> Result<(), String> {
    journal(store, &next)?;
    *binding = next;
    Ok(())
}
/// Commands are written before I/O. A lost response leaves the original ID for
/// Retry or restart recovery; the host's receipt is the only commit boundary.
fn dispatch_outbox(
    client: &monocode_core::remote::Connections,
    machine: &str,
    store: &Database,
    binding: &mut RemoteSession,
) -> Result<Vec<Value>, String> {
    let mut receipts = Vec::new();
    while let Some(mut next) = binding.outbox.first().cloned() {
        if next["type"] != "create" && next["sessionId"].is_null() {
            next["sessionId"] = json!(
                binding
                    .session_id
                    .as_deref()
                    .ok_or("Remote session creation has not been confirmed")?
            );
            let mut durable = binding.clone();
            durable.outbox[0] = next.clone();
            commit(store, binding, durable)?;
        }
        if binding
            .uploads
            .iter()
            .any(|upload| Some(upload.command_id.as_str()) == next["commandId"].as_str())
        {
            return Err("Remote attachments have not finished uploading".into());
        }
        let receipt = match client.request(machine, "commands.dispatch", next.clone()) {
            Ok(receipt) => receipt,
            Err(error) => {
                if error.starts_with("Host rejected request:") {
                    let mut durable = binding.clone();
                    durable.rejected = Some(
                        json!({"error":error,"commands":binding.outbox,"uploads":binding.uploads}),
                    );
                    durable.outbox.clear();
                    durable.uploads.clear();
                    commit(store, binding, durable)?;
                }
                return Err(error);
            }
        };
        let id = receipt["sessionId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("Host command receipt has no session identity")?;
        if receipt["commandId"] != next["commandId"] {
            return Err("Host returned a receipt for another command".into());
        }
        if next["type"] != "create" && binding.session_id.as_deref() != Some(id) {
            return Err("Host returned a receipt for another session".into());
        }
        if receipt["revision"].as_u64().is_none() {
            return Err("Host command receipt has no revision".into());
        }
        let mut durable = binding.clone();
        if next["type"] == "create" {
            durable.session_id = Some(id.into());
        }
        durable.outbox.remove(0);
        if next["type"] == "send"
            && receipt["deferred"] != true
            && let Some(message) = next["followUpId"].as_str()
        {
            locked(store)?.save_setting(
                &format!("mono-delivered:{}:{message}", binding.summary.id),
                "1",
            )?;
        }
        commit(store, binding, durable)?;
        if next["type"] == "send" && receipt["deferred"] != true {
            receipts.push(receipt);
        }
    }
    Ok(receipts)
}
const MAX_ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024;
const ATTACHMENT_CHUNK_BYTES: usize = 512 * 1024;

fn attachment_type(path: &std::path::Path, supports_text_attachments: bool) -> (&'static str, &'static str) {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => ("image/png", "image"),
        "jpg" | "jpeg" => ("image/jpeg", "image"),
        "webp" => ("image/webp", "image"),
        "gif" => ("image/gif", "image"),
        "wav" => ("audio/wav", "audio"),
        "mp3" => ("audio/mpeg", "audio"),
        "m4a" => ("audio/mp4", "audio"),
        "txt" if supports_text_attachments => ("text/plain", "text"),
        "txt" => ("text/plain", "file"),
        "pdf" => ("application/pdf", "file"),
        _ => ("application/octet-stream", "file"),
    }
}
/// Reserves host references locally so the whole send can be journaled before
/// any attachment bytes leave this desktop. The local paths never go on wire.
fn prepare_attachments_for_host(
    files: &[std::path::PathBuf],
    command_id: &str,
    supports_text_attachments: bool,
) -> Result<(Vec<Value>, Vec<RemoteUpload>), String> {
    if files.len() > 20 {
        return Err("Too many attachments (20 maximum)".into());
    }
    let mut references = Vec::new();
    let mut uploads = Vec::new();
    for path in files {
        let metadata =
            std::fs::metadata(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        if !metadata.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }
        let size = metadata.len();
        if size > MAX_ATTACHMENT_BYTES {
            return Err(format!(
                "{} is too large to send to a remote machine (20 MB maximum)",
                path.display()
            ));
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|name| !name.trim().is_empty() && name.encode_utf16().count() <= 255)
            .ok_or("Invalid attachment file name")?;
        let id = monocode_core::remote::protocol::new_attachment_id();
        let (mime, kind) = attachment_type(path, supports_text_attachments);
        let mut reference = json!({"id":id,"name":name,"size":size,"mimeType":mime,"kind":kind});
        if kind == "text" && name.starts_with("paseo-fork-context-") {
            reference["contextKind"] = json!("chat_history");
        }
        references.push(reference);
        uploads.push(RemoteUpload {
            command_id: command_id.into(),
            id,
            path: path.clone(),
            size,
        });
    }
    Ok((references, uploads))
}
fn prepare_for_session(
    client: &monocode_core::remote::Connections,
    machine: &str,
    environment: &str,
    files: &[std::path::PathBuf],
    command_id: &str,
    supports_text_attachments: bool,
) -> Result<(Vec<Value>, Vec<RemoteUpload>), String> {
    if files.len() > 20 {
        return Err("Too many attachments (20 maximum)".into());
    }
    let mut references = Vec::new();
    let mut uploads = Vec::new();
    for path in files {
        let source = path.to_string_lossy();
        if monocode_core::remote::attachments::is_attachment_source(&source) {
            let source = monocode_core::remote::attachments::parse_source(&source)
                .ok_or("Invalid remote attachment")?;
            if source.environment != environment {
                return Err("Attachment belongs to another machine".into());
            }
            let snapshot = client.load_session(machine, &source.session, None)?;
            let file = snapshot["session"]["blocks"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|block| block["attachments"].as_array().into_iter().flatten())
                .find(|file| {
                    file["id"].as_str() == Some(source.id.as_str())
                        && file["size"].as_u64() == Some(source.size as u64)
                })
                .ok_or("Original remote attachment is no longer available")?;
            let mut reference = json!({});
            for key in ["id", "name", "mimeType", "kind", "size"] {
                reference[key] = file[key].clone();
            }
            if !supports_text_attachments && reference["kind"] == "text" {
                reference["kind"] = json!("file");
            }
            references.push(reference);
        } else {
            let (files, pending) = prepare_attachments_for_host(std::slice::from_ref(path), command_id, supports_text_attachments)?;
            references.extend(files);
            uploads.extend(pending);
        }
    }
    Ok((references, uploads))
}

fn upload_pending(
    client: &monocode_core::remote::Connections,
    machine: &str,
    store: &Database,
    binding: &mut RemoteSession,
) -> Result<(), String> {
    while let Some(upload) = binding.uploads.first().cloned() {
        let mut file = std::fs::File::open(&upload.path)
            .map_err(|e| format!("Cannot read {}: {e}", upload.path.display()))?;
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file()
            || metadata.len() != upload.size
            || upload.size > MAX_ATTACHMENT_BYTES
        {
            return Err(
                "Attachment changed before upload. Restore the original file before retrying."
                    .into(),
            );
        }
        let mut offset = 0u64;
        loop {
            let mut data = vec![0; ATTACHMENT_CHUNK_BYTES];
            let read = file.read(&mut data).map_err(|e| e.to_string())?;
            data.truncate(read);
            if read == 0 && offset > 0 {
                break;
            }
            let expected = offset + read as u64;
            if expected > upload.size {
                return Err("Attachment changed during upload".into());
            }
            let reply = client.request(machine,"attachments.upload",json!({"id":upload.id,"offset":offset,"size":upload.size,"data":STANDARD.encode(&data)}))?;
            if reply["offset"].as_u64() != Some(expected) {
                return Err("Host returned an invalid attachment offset".into());
            }
            offset = expected;
            if read == 0 {
                break;
            }
        }
        if offset != upload.size {
            return Err("Attachment changed during upload".into());
        }
        let mut durable = binding.clone();
        durable.uploads.remove(0);
        commit(store, binding, durable)?;
    }
    Ok(())
}
fn accounting(
    snapshot: &Value,
) -> (
    Option<monocode_core::context::Usage>,
    Option<monocode_core::agent::TurnMetrics>,
) {
    let context = snapshot["session"]
        .get("context")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok());
    let metrics = snapshot["session"]["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|block| block["role"] == "user" && block["draft"] != true)
        .and_then(|block| block.get("turnMetrics"))
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok());
    (context, metrics)
}

pub(crate) fn question(snapshot: &Value) -> Option<Question> {
    let prompt = &snapshot["session"]["pendingQuestion"];
    let id = prompt["requestId"].as_i64()?;
    let items = prompt["questions"]
        .as_array()?
        .iter()
        .map(|item| QuestionItem {
            id: item["id"].as_str().unwrap_or("").into(),
            prompt: item["prompt"].as_str().unwrap_or("").into(),
            multiple: item["multiSelect"] == true,
            allow_custom: item["allowCustom"] == true,
            options: item["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|option| QuestionOption {
                    id: option["id"].as_str().unwrap_or("").into(),
                    label: option["label"].as_str().unwrap_or("").into(),
                    description: option["description"].as_str().unwrap_or("").into(),
                })
                .collect(),
        })
        .collect();
    Some(Question {
        id: id.to_string(),
        title: prompt["title"].as_str().unwrap_or("Question").into(),
        items,
        auto_resolve_at: prompt["autoResolveAt"].as_u64(),
    })
}
pub(crate) fn approvals(snapshot: &Value) -> Vec<Approval> {
    snapshot["session"]["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| {
            let approval = &block["approval"];
            if !approval.is_object()
                || approval
                    .get("decided")
                    .is_some_and(|value| !value.is_null())
            {
                return None;
            }
            Some(Approval {
                id: approval["requestId"].as_i64()?.to_string(),
                title: block["tool"]["title"]
                    .as_str()
                    .or(block["text"].as_str())
                    .unwrap_or("Approval required")
                    .into(),
                detail: block["tool"]["preview"]["title"]
                    .as_str()
                    .or(block["tool"]["detail"].as_str())
                    .unwrap_or("")
                    .into(),
                can_remember: false,
            })
        })
        .collect()
}
fn reply(question: &Question, answers: Vec<Vec<String>>) -> Value {
    let mut selected = serde_json::Map::new();
    let mut custom = serde_json::Map::new();
    for (item, values) in question.items.iter().zip(answers) {
        let mut ids = vec![];
        for value in values {
            if let Some(option) = item
                .options
                .iter()
                .find(|option| option.id == value)
                .or_else(|| item.options.iter().find(|option| option.label == value))
            {
                ids.push(option.id.clone());
            } else if item.allow_custom {
                custom.insert(item.id.clone(), json!(value));
            }
        }
        if !ids.is_empty() {
            selected.insert(item.id.clone(), json!(ids));
        }
    }
    json!({"kind":"answered","answers":selected,"custom":custom})
}
pub(crate) fn run(
    summary: Session,
    prompt: String,
    settings: Settings,
    controls: std::sync::mpsc::Receiver<Control>,
    store: Database,
    cancel: Arc<AtomicBool>,
    tx: async_channel::Sender<Update>,
) {
    match monocode_core::remote::default_connections() {
        Ok(client) => run_with_client(
            client, summary, prompt, settings, controls, store, cancel, tx,
        ),
        Err(error) => {
            let _ = tx.send_blocking(update(error, true));
        }
    }
}
#[allow(
    clippy::too_many_arguments,
    reason = "Mirrors the turn worker inputs while injecting the remote transport for isolation"
)]
pub(crate) fn run_with_client(
    client: Arc<monocode_core::remote::Connections>,
    summary: Session,
    prompt: String,
    settings: Settings,
    controls: std::sync::mpsc::Receiver<Control>,
    store: Database,
    cancel: Arc<AtomicBool>,
    tx: async_channel::Sender<Update>,
) {
    run_reporting(client, summary, prompt, settings, controls, store, cancel, tx, false, |update, _| update, || {});
}

pub(crate) struct PaseoSnapshot {
    pub(crate) machine: String,
    pub(crate) id: String,
    pub(crate) session: Value,
    pub(crate) rewind_message_ids: Vec<(usize, String)>,
    pub(crate) fork_rows: Vec<Option<crate::transcript::PaseoForkRow>>,
}

pub(crate) enum TurnEvent {
    Accepted,
    Update(Box<Update>, Option<PaseoSnapshot>),
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_observing(
    client: Arc<monocode_core::remote::Connections>,
    summary: Session,
    prompt: String,
    settings: Settings,
    controls: std::sync::mpsc::Receiver<Control>,
    store: Database,
    cancel: Arc<AtomicBool>,
    tx: async_channel::Sender<TurnEvent>,
    observes_paseo: bool,
) {
    let receipt = tx.clone();
    run_reporting(
        client, summary, prompt, settings, controls, store, cancel, tx, observes_paseo,
        |update, snapshot| TurnEvent::Update(Box::new(update), snapshot),
        move || { let _ = receipt.send_blocking(TurnEvent::Accepted); },
    );
}

#[allow(clippy::too_many_arguments)]
fn run_reporting<T>(
    client: Arc<monocode_core::remote::Connections>,
    summary: Session,
    prompt: String,
    mut settings: Settings,
    controls: std::sync::mpsc::Receiver<Control>,
    store: Database,
    cancel: Arc<AtomicBool>,
    tx: async_channel::Sender<T>,
    observes_paseo: bool,
    report: impl Fn(Update, Option<PaseoSnapshot>) -> T,
    accepted: impl FnOnce(),
) {
    let mut latest_rows = Vec::new();
    let mut paseo_followups = false;
    let result = (|| -> Result<(), String> {
        if tx.is_closed() {
            return Ok(());
        }
        let operation = operation_lock(&store, summary.id);
        let guard = operation
            .lock()
            .map_err(|_| "Remote session is unavailable")?;
        let mut binding = locked(&store)?
            .remote_session(summary.id)?
            .ok_or("Remote session no longer exists")?;
        let action = settings
            .remote_action
            .take()
            .unwrap_or_else(|| json!({"type":"send"}));
        let attaching = action["type"] == "attach";
        let retrying = action["type"] == "retry";
        if !attaching
            && let Some(recovery) = binding
                .rejected
                .as_ref()
                .filter(|value| value["legacyRecovery"] == true)
        {
            return Err(recovery["error"]
                .as_str()
                .unwrap_or("Older pending requests need recovery in the original desktop app.")
                .into());
        }
        let machine = binding.machine(&client)?;
        let descriptor = if (!attaching && !retrying) || observes_paseo
            || crate::paseo_host::active() || action["paseoFollowUps"] == true
        {
            Some(
                client.request(
                    &machine.id,
                    "environment.describe",
                    json!({}),
                )?,
            )
        } else {
            None
        };
        let has = |name: &str| {
            descriptor
                .as_ref()
                .and_then(|desc| desc["capabilities"].as_array())
                .is_some_and(|caps| caps.iter().any(|c| c == name))
        };
        let paseo = has("paseo.steer");
        // A paged Paseo host slides its bounded window; track it in memory only.
        let windowed = paseo && has("paseo.history-pages");
        paseo_followups = paseo;
        let mut initial_deliveries = Vec::new();
        if !attaching && !retrying {
            if !binding.outbox.is_empty() {
                return Err("A remote command needs confirmation. Choose Retry before sending another message.".into());
            }
            if settings.operator || settings.orchestrator {
                return Err(
                    "Operator and orchestration are not available on remote projects".into(),
                );
            }
            if settings
                .model
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
            {
                let models =
                    monocode_core::catalog::remote_models(&summary.cwd, &summary.provider)?;
                if let Some(model) = models
                    .iter()
                    .find(|model| model.default)
                    .or_else(|| models.first())
                {
                    settings.model = Some(model.id.clone());
                    if settings.effort.is_none() {
                        settings.effort = model.default_effort.clone();
                    }
                    for control in &model.controls {
                        settings
                            .model_settings
                            .entry(control.id.clone())
                            .or_insert_with(|| control.current.clone());
                    }
                }
            }
            if binding.session_id.is_none() {
                let mut create = command("create", None);
                create["projectId"] = json!(binding.project.project_id);
                create["harness"] = json!(summary.provider);
                create["model"] = json!(host_model(&summary.provider, settings.model.as_deref())?);
                create["modelSettings"] = json!(model_settings(&summary.provider, &settings));
                create["runtimeMode"] = json!(settings.access.id());
                if binding.project.project_id.starts_with("paseo:") {
                    create["firstAgentContext"] = json!({"prompt":prompt,"attachments":[]});
                    if let Some(wt) = &settings.remote_worktree {
                        create["worktree"] = serde_json::to_value(wt)
                            .map_err(|e| format!("Invalid Paseo worktree spec: {e}"))?;
                    } else if let Some(workspace) = &settings.remote_workspace_id {
                        create["workspaceId"] = json!(workspace);
                    } else if let Some(path) = &settings.worktree_cwd {
                        let remote = monocode_core::remote::parse_remote_path(path)
                            .ok_or("Invalid remote worktree")?;
                        if remote.environment_id != binding.project.environment_id {
                            return Err("Worktree belongs to another machine".into());
                        }
                        create["worktreeCwd"] = json!(remote.host_path);
                    }
                } else if let Some(path) = &settings.worktree_cwd {
                    let remote = monocode_core::remote::parse_remote_path(path)
                        .ok_or("Invalid remote worktree")?;
                    if remote.environment_id != binding.project.environment_id {
                        return Err("Worktree belongs to another machine".into());
                    }
                    create["worktreeCwd"] = json!(remote.host_path);
                }
                binding.outbox.push(create);
            } else {
                let mut configure = command("configure", binding.session_id.as_deref());
                configure["model"] =
                    json!(host_model(&summary.provider, settings.model.as_deref())?);
                configure["modelSettings"] = json!(model_settings(&summary.provider, &settings));
                configure["runtimeMode"] = json!(settings.access.id());
                binding.outbox.push(configure);
            }
            let operation = action["type"].as_str().unwrap_or("send");
            let operation = if !paseo && !has("paseo.commands") && prompt.trim() == "/compact" {
                "compact"
            } else {
                operation
            };
            let mut send = command(operation, binding.session_id.as_deref());
            if paseo
                && operation == "send"
                && let Some(message) = &settings.mono_message_id
            {
                send["commandId"] = json!(message);
                send["followUpId"] = json!(message);
            }
            if matches!(operation, "send" | "draft") {
                send["text"] = json!(prompt);
                let (references, uploads) = prepare_for_session(
                    &client,
                    &machine.id,
                    &binding.project.environment_id,
                    &settings.attachments,
                    send["commandId"]
                        .as_str()
                        .ok_or("Remote command identity is missing")?,
                    has("paseo.text-attachments"),
                )?;
                send["attachments"] = json!(references);
                binding.uploads.extend(uploads);
                if settings.plan {
                    send["intent"] = json!("plan");
                }
                for key in ["draftBlockId", "planBlockId", "intent"] {
                    if let Some(value) = action.get(key) {
                        send[key] = value.clone();
                    }
                }
            } else if operation == "removeDraft" {
                send["draftBlockId"] = action["draftBlockId"].clone();
            }
            binding.outbox.push(send);
            binding.rejected = None;
            binding.summary.has_messages = true;
            binding.summary.updated_at = monocode_core::time::now_ms();
            journal(&store, &binding)?;
            if !descriptor.as_ref().and_then(|desc| desc["providers"].as_array()).is_some_and(|providers| {
                providers
                    .iter()
                    .any(|provider| provider.as_str() == Some(&summary.provider))
            }) {
                return Err(format!(
                    "{} is not installed on this machine",
                    summary.provider
                ));
            }
        }
        if !attaching {
            upload_pending(&client, &machine.id, &store, &mut binding)?;
            let receipts = dispatch_outbox(&client, &machine.id, &store, &mut binding)?;
            if !receipts.is_empty() {
                accepted();
            }
            if paseo {
                initial_deliveries = receipts
                    .iter()
                    .filter_map(|r| r["commandId"].as_str().map(str::to_owned))
                    .collect();
            }
        }
        drop(guard);
        let id = binding
            .session_id
            .clone()
            .ok_or("No remote session has been started")?;
        let mut known = None;
        let mut seen_approvals = HashSet::new();
        let mut seen_questions = HashSet::new();
        let mut last_revision = None;
        let mut window = None::<crate::transcript::WindowLayout>;
        let mut control_commands = Vec::<Value>::new();
        let mut stopping_run = None::<String>;
        loop {
            // Cancel is explicit Stop. Dropping the desktop receiver simply
            // ends observation, leaving the host process and run untouched.
            if tx.is_closed() {
                return Ok(());
            }
            let snapshot = client.load_session(&machine.id, &id, known.as_ref())?;
            let revision = snapshot["revision"].as_u64();
            let running = snapshot["status"] == "running";
            let current_approvals = approvals(&snapshot);
            let current_question = question(&snapshot);
            let mut next = update(if running { "Working…" } else { "Ready" }, !running);
            next.start = latest_rows.len();
            next.delivered = initial_deliveries.pop();
            next.follow_up_delivered.append(&mut initial_deliveries);
            next.turn_ready = paseo
                && running
                && snapshot["runId"].as_str().is_some_and(|s| !s.is_empty())
                && current_approvals.is_empty()
                && current_question.is_none();
            let mut observation = None;
            if revision != last_revision || known.is_none() {
                let mut projected = snapshot.clone();
                monocode_core::remote::attachments::qualify_snapshot(
                    &mut projected,
                    &binding.project.environment_id,
                    &id,
                );
                let (history, turns) = monocode_core::store::Store::project_remote_history(&projected)?;
                let page = windowed.then(|| crate::conversation::remote::PagedWindow::from_snapshot(
                    &projected, &client, &machine.id, &binding.project.environment_id, &id,
                )).transpose()?;
                if observes_paseo {
                    let session = &snapshot["session"];
                    let fork_rows = if let Some(page) = &page {
                        crate::conversation::remote::paseo_fork_rows(&projected, &page.layout)
                    } else {
                        let layout = monocode_core::store::Store::remote_window_layout(&projected)?;
                        crate::conversation::remote::paseo_fork_rows(&projected, &layout)
                    };
                    observation = Some(PaseoSnapshot {
                        machine: machine.id.clone(),
                        id: id.clone(),
                        session: json!({
                            "paseoSideQuestions": session["paseoSideQuestions"],
                            "paseoBackgroundWork": session["paseoBackgroundWork"],
                            "paseoBackgroundWorkCount": session["paseoBackgroundWorkCount"],
                            "paseoWorkspaceId": snapshot["paseoWorkspaceId"],
                        }),
                        rewind_message_ids: turns.into_iter().filter_map(|(row, info)| {
                            info.paseo_message_id.map(|id| (row, id))
                        }).collect(),
                        fork_rows,
                    });
                }
                if let Some(page) = page {
                    let layout = &page.layout;
                    // Rows that slid out of the host window's front leave `latest_rows`
                    // first, so `start` is relative to the slid window.
                    if let (Some(previous), Some((first, _))) = (&window, layout.first())
                        && previous.first().is_some_and(|(id, _)| id != first)
                    {
                        match previous.iter().position(|(id, _)| id == first) {
                            Some(slid) => {
                                let rows = previous[..slid].iter().map(|(_, rows)| rows).sum();
                                latest_rows.drain(..usize::min(rows, latest_rows.len()));
                            }
                            None => latest_rows.clear(),
                        }
                    }
                    window = Some(layout.clone());
                    next.window = Some(page);
                }
                let prefix = latest_rows
                    .iter()
                    .zip(&history.rows)
                    .take_while(|(known, next)| known == next)
                    .count();
                next.start = prefix;
                next.rows = history.rows[prefix..].to_vec();
                latest_rows = history.rows;
            }
            next.provider_id = snapshot["session"]["providerSessionId"]
                .as_str()
                .map(str::to_owned);
            next.model = snapshot["session"]["model"].as_str().map(str::to_owned);
            (next.context, next.metrics) = accounting(&snapshot);
            let current_ids: HashSet<_> = current_approvals.iter().map(|a| a.id.clone()).collect();
            next.approvals_resolved = seen_approvals.difference(&current_ids).cloned().collect();
            next.approvals = current_approvals
                .into_iter()
                .filter(|a| !seen_approvals.contains(&a.id))
                .collect();
            seen_approvals = current_ids;
            let question_ids: HashSet<_> = current_question.iter().map(|q| q.id.clone()).collect();
            next.questions_resolved = seen_questions.difference(&question_ids).cloned().collect();
            next.questions = current_question
                .iter()
                .filter(|q| !seen_questions.contains(&q.id))
                .cloned()
                .collect();
            seen_questions = question_ids;
            // Keep the selected desktop handle when creation's receipt binds a
            // new host session. Metadata refreshes find this binding by host ID.
            let needs_input = !seen_approvals.is_empty() || !seen_questions.is_empty();
            let title = snapshot["session"]["title"]
                .as_str()
                .unwrap_or(&binding.summary.title)
                .to_owned();
            let updated_at = snapshot["updatedAt"]
                .as_u64()
                .unwrap_or(binding.summary.updated_at);
            let metadata_changed = binding.running != running
                || binding.needs_input != needs_input
                || binding.summary.title != title
                || binding.summary.provider_id != next.provider_id
                || binding.summary.updated_at != updated_at;
            // Only a host change reaches the open view; it is never written back.
            if binding.summary.title != title {
                next.title = Some(title.clone());
            }
            binding.running = running;
            binding.needs_input = needs_input;
            binding.summary.title = title;
            binding.summary.provider_id = next.provider_id.clone();
            binding.summary.updated_at = updated_at;
            if metadata_changed {
                journal(&store, &binding)?;
            }
            let mut other_controls = Vec::new();
            while let Ok(control) = controls.try_recv() {
                if let Decision::Steer(message) = &control.decision {
                    if !paseo {
                        return Err("Steering is not supported by this remote host".into());
                    }
                    if !running || needs_input {
                        next.follow_up_deferred.push(message.id.clone());
                        continue;
                    }
                    let mut attempted = false;
                    let result = (|| -> Result<bool, String> {
                        if !binding.outbox.is_empty() {
                            return Err(
                                "A remote command needs confirmation before steering.".into()
                            );
                        }
                        if !message.attachments.is_empty() || message.mode.is_some() {
                            return Err("Paseo steering supports text only.".into());
                        }
                        let run = snapshot["runId"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .ok_or("Running host session has no run identity")?;
                        let mut send = command("send", Some(&id));
                        send["commandId"] = json!(message.id);
                        send["followUpId"] = json!(message.id);
                        send["text"] =
                            json!(message.prepared_prompt.as_deref().unwrap_or(&message.text));
                        send["activeTurnBehavior"] = json!("steer");
                        send["runId"] = json!(run);
                        binding.outbox.push(send);
                        journal(&store, &binding)?;
                        attempted = true;
                        let receipts = dispatch_outbox(&client, &machine.id, &store, &mut binding)?;
                        Ok(receipts.iter().any(|r| {
                            r["commandId"].as_str() == Some(&message.id) && r["deferred"] != true
                        }))
                    })();
                    match result {
                        Ok(true) => next.follow_up_delivered.push(message.id.clone()),
                        Ok(false) => next.follow_up_deferred.push(message.id.clone()),
                        Err(error) => {
                            if attempted && !binding.outbox.is_empty() {
                                // Keep uncertain sends for inspection, never ahead of a later Stop/approval.
                                let mut rejected = binding.clone();
                                rejected.rejected = Some(
                                    json!({"error":error,"commands":binding.outbox,"uploads":binding.uploads}),
                                );
                                rejected.outbox.clear();
                                rejected.uploads.clear();
                                commit(&store, &mut binding, rejected)?;
                            }
                            next.follow_up_errors.push((message.id.clone(), error));
                        }
                    }
                } else {
                    other_controls.push(control);
                }
            }
            tx.send_blocking(report(next, observation)).map_err(|_| "Window closed")?;
            last_revision = revision;
            if !running {
                break;
            }
            if cancel.load(Ordering::Relaxed) && stopping_run.is_none() {
                let run_id = snapshot["runId"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or("Running host session has no run identity")?;
                let mut stop = command("cancel", Some(&id));
                stop["runId"] = json!(run_id);
                control_commands.push(stop);
                stopping_run = Some(run_id.into());
            }
            for control in other_controls {
                let mut next = command("approve", Some(&id));
                next["runId"] = snapshot["runId"].clone();
                next["requestId"] = json!(
                    control
                        .id
                        .parse::<i64>()
                        .map_err(|_| "Invalid host request ID")?
                );
                match control.decision {
                    Decision::Allow | Decision::Session => next["decision"] = json!("allow"),
                    Decision::Deny
                        if current_question
                            .as_ref()
                            .is_some_and(|q| q.id == control.id) =>
                    {
                        next["type"] = json!("answer");
                        next["reply"] = json!({"kind":"skipped"});
                    }
                    Decision::Deny => next["decision"] = json!("deny"),
                    Decision::Answer(answers) => {
                        let question = current_question
                            .as_ref()
                            .filter(|q| q.id == control.id)
                            .ok_or("Host question is no longer pending")?;
                        next["type"] = json!("answer");
                        next["reply"] = reply(question, answers);
                    }
                    Decision::KeepOpen => continue,
                    Decision::Steer(_) => {
                        return Err("Steering is not supported by this remote host".into());
                    }
                }
                control_commands.push(next);
            }
            for command in control_commands.drain(..) {
                binding.outbox.push(command);
                journal(&store, &binding)?;
                dispatch_outbox(&client, &machine.id, &store, &mut binding)?;
            }
            known = Some(snapshot);
            for _ in 0..15 {
                if tx.is_closed() {
                    return Ok(());
                }
                if cancel.load(Ordering::Relaxed) && stopping_run.is_none() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut next = update(error.clone(), true);
        if paseo_followups && let Some(id) = &settings.mono_message_id {
            next.follow_up_errors.push((id.clone(), error));
        }
        // Every valid snapshot was already published. An empty error patch
        // preserves any optimistic prompt awaiting a host receipt.
        next.start = latest_rows.len();
        let _ = tx.send_blocking(report(next, None));
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::Host as TestHost;

#[cfg(test)]
fn prepare_attachments(
    files: &[std::path::PathBuf],
    command_id: &str,
) -> Result<(Vec<Value>, Vec<RemoteUpload>), String> {
    prepare_attachments_for_host(files, command_id, false)
}

#[cfg(test)]
#[test]
fn paseo_fork_context_and_plain_text_use_the_attachment_wire_contract() {
    let root = std::env::temp_dir().join(monocode_core::mono::new_id());
    std::fs::create_dir_all(&root).unwrap();
    let files = [
        root.join("notes.TXT"),
        root.join("paseo-fork-context-test.txt"),
        root.join("paseo-fork-context-photo.png"),
    ];
    for file in &files {
        std::fs::write(file, "seed").unwrap();
    }
    let (references, uploads) = prepare_attachments_for_host(&files, "test-command", true).unwrap();
    let (ordinary, ordinary_uploads) = prepare_attachments(&files, "test-command").unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(references[0]["kind"], "text");
    assert_eq!(references[0]["mimeType"], "text/plain");
    assert!(references[0].get("contextKind").is_none());
    assert_eq!(references[1], json!({
        "id": uploads[1].id,
        "name": "paseo-fork-context-test.txt",
        "size": 4,
        "mimeType": "text/plain",
        "kind": "text",
        "contextKind": "chat_history",
    }));
    assert!(references[2].get("contextKind").is_none());
    for (index, name) in ["notes.TXT", "paseo-fork-context-test.txt"].into_iter().enumerate() {
        assert_eq!(ordinary[index], json!({
            "id": ordinary_uploads[index].id,
            "name": name,
            "size": 4,
            "mimeType": "text/plain",
            "kind": "file",
        }));
    }
}
