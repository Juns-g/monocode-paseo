//! Bundle-only bootstrap for the original Shell. Never selects the official Store.
use monocode_core::{remote::Connections, store::Store};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

pub(crate) fn active() -> bool {
    crate::paseo_prototype::is_bundle()
}

/// Personal defaults are runtime data; never bundled into a public build.
pub(crate) fn prototype_config() -> Value {
    let path = std::env::var_os("PASEO_PROTOTYPE_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::paseo_prototype::data_dir().join("prototype.json"));
    std::fs::read(path)
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_else(|| json!({}))
}

pub(crate) fn terminal_path(
    enabled: bool,
    expected: &str,
    project: &str,
    endpoint: &str,
    cwd: &str,
) -> Result<String, &'static str> {
    let refused = "Terminals are not available on remote projects.";
    let binding = monocode_core::remote::parse_remote_path(project).ok_or(refused)?;
    if !enabled || expected.is_empty() || binding.environment_id != expected || !loopback(endpoint)
    {
        return Err(refused);
    }
    let path = if let Some(remote) = monocode_core::remote::parse_remote_path(cwd) {
        if remote.environment_id != expected {
            return Err(refused);
        }
        remote.host_path
    } else {
        cwd.into()
    };
    let path = Path::new(&path);
    if !path.is_absolute() || !path.is_dir() {
        return Err("Project folder not found on this Mac");
    }
    path.canonicalize()
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|_| "Project folder not found on this Mac")
}

/// The Paseo daemon shares this Mac only behind a loopback endpoint.
fn loopback(endpoint: &str) -> bool {
    let authority = endpoint
        .strip_prefix("http://")
        .or_else(|| endpoint.strip_prefix("https://"))
        .and_then(|s| s.split('/').next())
        .unwrap_or("");
    authority
        .parse::<std::net::SocketAddr>()
        .is_ok_and(|a| a.ip().is_loopback())
        || authority
            .strip_prefix("localhost:")
            .is_some_and(|port| port.parse::<u16>().is_ok())
}

/// A file link in a Paseo conversation names a `remote://` path on the
/// loopback host, which is this Mac; other remote hosts keep their paths.
pub(crate) fn local_file(
    enabled: bool,
    expected: &str,
    endpoint: &str,
    raw: &str,
) -> Option<String> {
    let remote = monocode_core::remote::parse_remote_path(raw)?;
    (enabled && !expected.is_empty() && remote.environment_id == expected && loopback(endpoint))
        .then_some(remote.host_path)
}

/// Resolution outcome for opening a file path from a trusted source conversation/project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OpenFileResolution {
    /// Convert a local Paseo `remote://<mac>/...` path to a local Mac filesystem path.
    LocalMac(String),
    /// Keep the path as-is (relative to the current project or same-host remote path).
    Keep,
    /// Refuse cross-host/local-Mac file access initiated from a remote Devbox session.
    Blocked(&'static str),
}

/// Enforces host isolation on file links: a remote Devbox session may NEVER
/// resolve a link onto this Mac's local filesystem (even if the link itself
/// declares the local Mac `serverId`, `file://`, or a bare absolute `/path`).
pub(crate) fn resolve_open_file(
    enabled: bool,
    expected: &str,
    endpoint: &str,
    source_cwd: &str,
    raw: &str,
) -> OpenFileResolution {
    let source_remote = monocode_core::remote::parse_remote_path(source_cwd);
    let source_is_foreign_remote = source_remote.as_ref().is_some_and(|src| {
        !(enabled && !expected.is_empty() && src.environment_id == expected && loopback(endpoint))
    });
    if source_is_foreign_remote {
        let src_env = source_remote
            .as_ref()
            .map(|r| r.environment_id.as_str())
            .unwrap_or("");
        if let Some(target_remote) = monocode_core::remote::parse_remote_path(raw) {
            if target_remote.environment_id != src_env {
                return OpenFileResolution::Blocked(
                    "Remote sessions cannot open files from another host.",
                );
            }
            return OpenFileResolution::Keep;
        }
        let lower = raw.to_ascii_lowercase();
        let stripped = if lower.starts_with("file://") {
            &raw[7..]
        } else {
            raw
        };
        if lower.starts_with("file:") || stripped.starts_with('/') || raw.contains("://") {
            return OpenFileResolution::Blocked("Remote sessions cannot open local Mac files.");
        }
        return OpenFileResolution::Keep;
    }
    if let Some(local) = local_file(enabled, expected, endpoint, raw) {
        return OpenFileResolution::LocalMac(local);
    }
    OpenFileResolution::Keep
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum StatusBucket {
    NeedsInput,
    Failed,
    Attention,
    Working,
    Done,
}
impl StatusBucket {
    pub(crate) const ALL: [Self; 5] = [
        Self::NeedsInput,
        Self::Failed,
        Self::Attention,
        Self::Working,
        Self::Done,
    ];
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::NeedsInput => "Needs input",
            Self::Failed => "Failed",
            Self::Attention => "Attention",
            Self::Working => "Working",
            Self::Done => "Done",
        }
    }
    pub(crate) fn from_details(details: &Value, busy: bool, approval: bool) -> Self {
        if approval {
            return Self::NeedsInput;
        }
        match details["bucket"].as_str() {
            Some("needs_input") => Self::NeedsInput,
            Some("failed") => Self::Failed,
            Some("attention") => Self::Attention,
            Some("running") => Self::Working,
            _ if busy => Self::Working,
            _ => Self::Done,
        }
    }
}

pub(crate) fn project_repo_name(project_key: &str) -> Option<String> {
    let raw = monocode_core::remote::parse_remote_path(project_key)
        .map(|p| p.host_path)
        .unwrap_or_else(|| project_key.to_owned());
    let trimmed = raw.trim_end_matches(['/', '\\']);
    std::path::Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(crate) const PROJECT_SELECTION: &str = "paseo_project_selection";
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ProjectSelection {
    pub(crate) default_names: Vec<String>,
    pub(crate) added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) removed: Vec<String>,
    /// Transient repo basenames (e.g. `demo-project`) active on the local host that
    /// should be auto-mirrored from connected remote hosts when visible and not removed.
    #[serde(skip)]
    pub(crate) mirror_repos: Vec<String>,
}
impl ProjectSelection {
    pub(crate) fn read(value: Option<&Value>) -> Self {
        value
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }
    pub(crate) fn is_removed(&self, key: &str) -> bool {
        self.removed.iter().any(|p| p == key)
    }
    pub(crate) fn includes(&self, key: &str, name: &str, available: bool) -> bool {
        if self.is_removed(key) {
            return false;
        }
        self.added.iter().any(|p| p == key)
            || (available && self.default_names.iter().any(|n| n == name))
    }
    pub(crate) fn matches_mirrored_repo(&self, key: &str, available: bool) -> Option<String> {
        if !available || self.is_removed(key) || self.mirror_repos.is_empty() {
            return None;
        }
        let repo = project_repo_name(key)?;
        self.mirror_repos
            .iter()
            .any(|wanted| wanted.eq_ignore_ascii_case(&repo))
            .then(|| repo.to_ascii_lowercase())
    }
}
pub(crate) fn project_ui(preferences: &crate::settings::Preferences) -> bool {
    active() || preferences.extra.contains_key(PROJECT_SELECTION)
}

pub(crate) const PASEO_HOSTS: &str = "paseo_hosts";

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct RemoteHostInfo {
    pub(crate) registration_id: String,
    pub(crate) server_id: Option<String>,
    pub(crate) label: String,
    pub(crate) enabled: bool,
    pub(crate) status: String,
    pub(crate) target_description: String,
    #[serde(default)]
    pub(crate) ssh_target: Option<String>,
    pub(crate) is_remote: bool,
    pub(crate) connected: bool,
    pub(crate) can_retry_direct: bool,
}

pub(crate) fn parse_hosts_response(local_server_id: &str, value: &Value) -> Vec<RemoteHostInfo> {
    let self_label = value["self"]["label"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Local Mac")
        .to_owned();
    let mut out = vec![RemoteHostInfo {
        registration_id: "self".into(),
        server_id: Some(local_server_id.to_owned()),
        label: self_label,
        enabled: true,
        status: "online".into(),
        target_description: "127.0.0.1".into(),
        ssh_target: None,
        is_remote: false,
        connected: true,
        can_retry_direct: false,
    }];
    if let Some(rows) = value["hosts"].as_array() {
        for row in rows {
            let server_id = row["serverId"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if server_id.as_deref() == Some(local_server_id) {
                continue;
            }
            let registration_id = row["registrationId"].as_str().unwrap_or("").to_owned();
            let target_description = row["targetDescription"].as_str().unwrap_or("").to_owned();
            let label = row["label"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| (!target_description.is_empty()).then_some(target_description.as_str()))
                .or(server_id.as_deref())
                .unwrap_or(if registration_id.is_empty() {
                    "Remote host"
                } else {
                    &registration_id
                })
                .to_owned();
            let enabled = row["enabled"].as_bool().unwrap_or(true);
            let status = row["status"]
                .as_str()
                .unwrap_or(if enabled { "offline" } else { "disabled" })
                .to_owned();
            let connected = row["connected"].as_bool().unwrap_or(false)
                || row["connectedEndpoint"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty());
            out.push(RemoteHostInfo {
                registration_id,
                server_id,
                label,
                enabled,
                status,
                target_description,
                ssh_target: row["sshTarget"].as_str().map(str::to_owned),
                is_remote: true,
                connected,
                can_retry_direct: row["canRetryDirect"].as_bool().unwrap_or(false),
            });
        }
    }
    out
}

pub(crate) fn list_hosts(
    connections: &Connections,
    local_server_id: &str,
) -> Result<Vec<RemoteHostInfo>, String> {
    let primary = connections.machine_for_environment(local_server_id)?;
    let value = connections.request(&primary.id, "paseo.hosts.list", json!({}))?;
    Ok(parse_hosts_response(local_server_id, &value))
}

fn cache_project_icon(
    directory: &Path,
    remote_key: &str,
    project: &Value,
) -> Result<Option<String>, String> {
    let Some(icon) = project.get("icon") else {
        return Ok(None);
    };
    let (Some(data), Some(mime)) = (icon["data"].as_str(), icon["mimeType"].as_str()) else {
        return Ok(None);
    };
    if data.len() > 2_000_000 {
        return Ok(None);
    }
    let Some(extension) = (match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/svg+xml" => Some("svg"),
        "image/webp" => Some("webp"),
        _ => None,
    }) else {
        return Ok(None);
    };
    use base64::Engine;
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
        return Ok(None);
    };
    let cache = directory.join("paseo-project-icons");
    std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    // Agent/project strings never become filesystem path segments.
    let path = cache.join(format!(
        "{}.{}",
        {
            use std::hash::{Hash, Hasher};
            let mut h = std::hash::DefaultHasher::new();
            remote_key.hash(&mut h);
            h.finish()
        },
        extension
    ));
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

pub(crate) struct ConnectedRemoteHost {
    pub(crate) server_id: String,
    pub(crate) label: String,
    pub(crate) projects: Vec<String>,
    pub(crate) all_projects: Vec<String>,
    pub(crate) labels: std::collections::HashMap<String, String>,
    pub(crate) icons: std::collections::HashMap<String, String>,
    pub(crate) summaries: Vec<(monocode_core::store::Session, bool, bool, bool)>,
    pub(crate) retained: std::collections::HashSet<i64>,
    pub(crate) presentation: std::collections::HashMap<i64, Value>,
    pub(crate) remote_folders: std::collections::HashMap<
        i64,
        (String, u64, Option<monocode_core::session_groups::RemoteFolder>),
    >,
    pub(crate) started_by: std::collections::HashMap<i64, i64>,
    pub(crate) synced_project_epochs: std::collections::HashMap<String, u64>,
}

pub(crate) fn connect_remote_host(
    directory: &Path,
    store: &Arc<Mutex<Store>>,
    connections: &Connections,
    local_server_id: &str,
    server_id: &str,
    selection: &ProjectSelection,
) -> Result<ConnectedRemoteHost, String> {
    if server_id.is_empty() || server_id == local_server_id {
        return Err("Invalid remote Paseo host".into());
    }
    let primary = connections.machine_for_environment(local_server_id)?;
    let info = connections.request(
        &primary.id,
        "paseo.hosts.connect",
        json!({ "serverId": server_id }),
    )?;
    if info["serverId"].as_str() != Some(server_id) {
        return Err("Remote Paseo daemon identity mismatch".into());
    }
    let endpoint = info["endpoint"]
        .as_str()
        .ok_or("Missing remote host endpoint")?;
    if !loopback(endpoint) {
        return Err("Remote Paseo host proxy must bind loopback".into());
    }
    let token = std::fs::read_to_string(directory.join("paseo-host-token"))
        .map_err(|e| format!("Missing Paseo host token: {e}"))?;
    let label = info["label"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(server_id)
        .to_owned();
    let machine = connections.connect(
        format!("Paseo ({label})"),
        endpoint.to_owned(),
        token.trim().to_owned(),
    )?;
    if machine.environment_id != server_id {
        let _ = connections.disconnect(&machine.id);
        return Err("Remote Paseo daemon identity mismatch".into());
    }
    let visible = connections.request(&machine.id, "projects.list", json!({}))?;
    let projects = connections.request(
        &machine.id,
        "projects.list",
        json!({"includeAll":true,"includeIcons":true}),
    )?;
    let rows = projects.as_array().ok_or("Invalid Paseo projects")?;
    if rows.is_empty() {
        return Err(crate::i18n::t("Remote Paseo host has no projects"));
    }

    let mut labels = std::collections::HashMap::new();
    let mut icons = std::collections::HashMap::new();
    let mut all_projects = Vec::new();
    let mut chosen_projects = Vec::new();

    let remembered = {
        let guard = store.lock().map_err(|_| "Store unavailable")?;
        guard.ephemeral_remote_status(&machine.environment_id);
        let mut items = Vec::with_capacity(rows.len());
        let mut mirrored_repos = std::collections::HashSet::new();
        for project in rows {
            let remote = guard.remember_remote_project(&machine.environment_id, project)?;
            let is_visible = visible
                .as_array()
                .is_some_and(|v| v.iter().any(|p| p["id"] == project["id"]));
            let name = project["name"].as_str().unwrap_or("Paseo");
            let explicit = selection.includes(&remote.key, name, is_visible);
            if explicit && let Some(repo) = project_repo_name(&remote.key) {
                mirrored_repos.insert(repo.to_ascii_lowercase());
            }
            let mirrored = !explicit
                && selection
                    .matches_mirrored_repo(&remote.key, is_visible)
                    .is_some_and(|repo| mirrored_repos.insert(repo));
            let chosen = explicit || mirrored;
            items.push((remote, project.clone(), is_visible, chosen));
        }
        items
    };

    let any_chosen = remembered.iter().any(|(_, _, _, chosen)| *chosen);
    let fallback_idx = if any_chosen {
        None
    } else {
        remembered
            .iter()
            .position(|(remote, _, is_visible, _)| *is_visible && !selection.is_removed(&remote.key))
            .or_else(|| {
                remembered
                    .iter()
                    .position(|(remote, _, _, _)| !selection.is_removed(&remote.key))
            })
    };

    let mut fetched_sessions = Vec::new();
    for (idx, (remote, project, _, chosen)) in remembered.into_iter().enumerate() {
        let include = chosen || fallback_idx == Some(idx);
        let raw_name = project["name"].as_str().unwrap_or("Paseo");
        labels.insert(remote.key.clone(), format!("{raw_name} · {label}"));
        all_projects.push(remote.key.clone());
        if let Some(icon_path) = cache_project_icon(directory, &remote.key, &project)? {
            icons.insert(remote.key.clone(), icon_path);
        }
        if include {
            chosen_projects.push(remote.key.clone());
            let fetch_epoch = Store::next_remote_sync_epoch();
            let response = connections.request(
                &machine.id,
                "sessions.list",
                json!({"projectId": remote.project_id}),
            )?;
            let values = response
                .as_array()
                .or_else(|| response["values"].as_array())
                .ok_or("Invalid Paseo sessions")?
                .clone();
            fetched_sessions.push((remote, values, fetch_epoch));
        }
    }

    let (
        summaries,
        retained_ids,
        presentation,
        remote_folders,
        started_by,
        synced_project_epochs,
    ) = {
        let guard = store.lock().map_err(|_| "Store unavailable")?;
        let mut all_summaries = Vec::new();
        let mut all_presentation = std::collections::HashMap::new();
        let mut all_remote_folders = std::collections::HashMap::new();
        let mut synced_project_epochs = std::collections::HashMap::new();
        for (remote, values, fetch_epoch) in &fetched_sessions {
            // Skip stale snapshots when a newer foreground refresh or mutation already
            // synced this project while connect_remote_host was fetching other projects.
            if guard.remote_sync_epoch(&remote.key) >= *fetch_epoch {
                continue;
            }
            let registered = guard.sync_remote_summaries(remote, values)?;
            guard.advance_remote_sync_epoch(&remote.key, *fetch_epoch);
            synced_project_epochs.insert(remote.key.clone(), *fetch_epoch);
            for (r, v) in registered.into_iter().zip(values) {
                all_presentation.insert(
                    r.summary.id,
                    json!({
                        "bucket": v["paseoBucket"],
                        "enteredAt": v["paseoStatusEnteredAt"],
                        "createdAt": v["createdAt"],
                        "workspaceAnchor": v["paseoWorkspaceAnchor"],
                        "paseoCwd": v["cwd"],
                        "paseoArchiveParentAgentId": v.get("paseoArchiveParentAgentId").unwrap_or(&v["paseoParentAgentId"]),
                        "paseoSubagentParentId": v["paseoSubagentParentId"],
                        "paseoSubagentParentServerId": v["paseoSubagentParentServerId"],
                        "paseoAgentId": v["id"],
                    }),
                );
                if let Some(agent_id) = v["id"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    all_remote_folders.insert(
                        r.summary.id,
                        (
                            agent_id.to_owned(),
                            r.summary.updated_at,
                            monocode_core::session_groups::RemoteFolder::from_json(
                                &v["paseoFolder"],
                            ),
                        ),
                    );
                }
                all_summaries.push((r.summary, r.running, r.needs_input, v["draft"] == true));
            }
        }
        let mut retained_projects: std::collections::HashSet<_> =
            chosen_projects.iter().cloned().collect();
        // Retain any project on this host that was synced or added during this process
        // (e.g. manually added from the project menu while reconnect was in flight) so
        // `compact_remote_cache` never drops live sidebar session mappings.
        retained_projects.extend(guard.synced_remote_projects(&machine.environment_id));
        guard.compact_remote_cache(&machine.environment_id, &retained_projects)?;
        // Derive surviving session IDs from Store so local unsent drafts & in-flight outbox
        // entries are preserved across reconnects just like `refresh_project_index`.
        let retained_ids: std::collections::HashSet<i64> = guard
            .sessions()?
            .into_iter()
            .filter(|s| retained_projects.contains(&s.cwd))
            .map(|s| s.id)
            .collect();
        let started_by = guard.started_links()?;
        (
            all_summaries,
            retained_ids,
            all_presentation,
            all_remote_folders,
            started_by,
            synced_project_epochs,
        )
    };

    Ok(ConnectedRemoteHost {
        server_id: machine.environment_id,
        label,
        projects: chosen_projects,
        all_projects,
        labels,
        icons,
        summaries,
        retained: retained_ids,
        presentation,
        remote_folders,
        started_by,
        synced_project_epochs,
    })
}

/// Checks an already-connected remote Paseo host for newly visible projects matching
/// `missing_repos` (e.g. a Devbox repo whose first `/ai` chat started after connect).
/// Returns `Ok(None)` when no new matching project is discovered.
pub(crate) fn discover_mirrored_remote_projects(
    directory: &Path,
    store: &Arc<Mutex<Store>>,
    connections: &Connections,
    server_id: &str,
    host_label: &str,
    selection: &ProjectSelection,
    already_visible: &std::collections::HashSet<String>,
    missing_repos: &[String],
) -> Result<Option<ConnectedRemoteHost>, String> {
    if missing_repos.is_empty() {
        return Ok(None);
    }
    let machine = connections.machine_for_environment(server_id)?;
    let visible = connections.request(&machine.id, "projects.list", json!({}))?;
    let projects = connections.request(
        &machine.id,
        "projects.list",
        json!({"includeAll":true,"includeIcons":true}),
    )?;
    let rows = projects.as_array().ok_or("Invalid Paseo projects")?;
    if rows.is_empty() {
        return Ok(None);
    }
    let label = if host_label.trim().is_empty() {
        server_id.to_owned()
    } else {
        host_label.trim().to_owned()
    };

    let mut labels = std::collections::HashMap::new();
    let mut icons = std::collections::HashMap::new();
    let mut all_projects = Vec::new();
    let mut newly_chosen = Vec::new();
    let mut matched_repos = std::collections::HashSet::new();
    let mut to_fetch = Vec::new();

    {
        let guard = store.lock().map_err(|_| "Store unavailable")?;
        for project in rows {
            let remote = guard.remember_remote_project(&machine.environment_id, project)?;
            let is_visible = visible
                .as_array()
                .is_some_and(|v| v.iter().any(|p| p["id"] == project["id"]));
            let raw_name = project["name"].as_str().unwrap_or("Paseo");
            labels.insert(remote.key.clone(), format!("{raw_name} · {label}"));
            all_projects.push(remote.key.clone());
            if let Some(icon_path) = cache_project_icon(directory, &remote.key, project)? {
                icons.insert(remote.key.clone(), icon_path);
            }
            if already_visible.contains(&remote.key) || !is_visible || selection.is_removed(&remote.key) {
                continue;
            }
            if let Some(repo) = project_repo_name(&remote.key)
                && missing_repos.iter().any(|w| w.eq_ignore_ascii_case(&repo))
                && matched_repos.insert(repo.to_ascii_lowercase())
            {
                newly_chosen.push(remote.key.clone());
                to_fetch.push(remote);
            }
        }
    }

    if to_fetch.is_empty() {
        return Ok(None);
    }

    let mut fetched_sessions = Vec::new();
    for remote in to_fetch {
        let fetch_epoch = Store::next_remote_sync_epoch();
        let response = connections.request(
            &machine.id,
            "sessions.list",
            json!({"projectId": remote.project_id}),
        )?;
        let values = response
            .as_array()
            .or_else(|| response["values"].as_array())
            .ok_or("Invalid Paseo sessions")?
            .clone();
        fetched_sessions.push((remote, values, fetch_epoch));
    }

    let (
        summaries,
        retained_ids,
        presentation,
        remote_folders,
        started_by,
        synced_project_epochs,
    ) = {
        let guard = store.lock().map_err(|_| "Store unavailable")?;
        let mut all_summaries = Vec::new();
        let mut all_presentation = std::collections::HashMap::new();
        let mut all_remote_folders = std::collections::HashMap::new();
        let mut synced_project_epochs = std::collections::HashMap::new();
        for (remote, values, fetch_epoch) in &fetched_sessions {
            if guard.remote_sync_epoch(&remote.key) >= *fetch_epoch {
                continue;
            }
            let registered = guard.sync_remote_summaries(remote, values)?;
            guard.advance_remote_sync_epoch(&remote.key, *fetch_epoch);
            synced_project_epochs.insert(remote.key.clone(), *fetch_epoch);
            for (r, v) in registered.into_iter().zip(values) {
                all_presentation.insert(
                    r.summary.id,
                    json!({
                        "bucket": v["paseoBucket"],
                        "enteredAt": v["paseoStatusEnteredAt"],
                        "createdAt": v["createdAt"],
                        "workspaceAnchor": v["paseoWorkspaceAnchor"],
                        "paseoCwd": v["cwd"],
                        "paseoArchiveParentAgentId": v.get("paseoArchiveParentAgentId").unwrap_or(&v["paseoParentAgentId"]),
                        "paseoSubagentParentId": v["paseoSubagentParentId"],
                        "paseoSubagentParentServerId": v["paseoSubagentParentServerId"],
                        "paseoAgentId": v["id"],
                    }),
                );
                if let Some(agent_id) = v["id"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    all_remote_folders.insert(
                        r.summary.id,
                        (
                            agent_id.to_owned(),
                            r.summary.updated_at,
                            monocode_core::session_groups::RemoteFolder::from_json(
                                &v["paseoFolder"],
                            ),
                        ),
                    );
                }
                all_summaries.push((r.summary, r.running, r.needs_input, v["draft"] == true));
            }
        }
        let chosen_set: std::collections::HashSet<_> = newly_chosen.iter().cloned().collect();
        let retained_ids: std::collections::HashSet<i64> = guard
            .sessions()?
            .into_iter()
            .filter(|s| chosen_set.contains(&s.cwd))
            .map(|s| s.id)
            .collect();
        let started_by = guard.started_links()?;
        (
            all_summaries,
            retained_ids,
            all_presentation,
            all_remote_folders,
            started_by,
            synced_project_epochs,
        )
    };

    Ok(Some(ConnectedRemoteHost {
        server_id: machine.environment_id,
        label,
        projects: newly_chosen,
        all_projects,
        labels,
        icons,
        summaries,
        retained: retained_ids,
        presentation,
        remote_folders,
        started_by,
        synced_project_epochs,
    }))
}

pub(crate) struct OpenedPaseoAgent {
    pub(crate) session_id: i64,
    pub(crate) summary: monocode_core::store::Session,
    pub(crate) running: bool,
    pub(crate) needs_input: bool,
    pub(crate) draft: bool,
    pub(crate) presentation: Option<Value>,
    pub(crate) project_key: String,
    pub(crate) project_label: Option<String>,
    pub(crate) icon_path: Option<String>,
    pub(crate) connected_host: Option<ConnectedRemoteHost>,
}

/// Ensures the target Paseo host is connected and the target `(server_id, agent_id)`
/// is registered in the local `Store`, returning its local session handle so `Shell`
/// can jump straight into it across hosts and repositories.
pub(crate) fn ensure_remote_agent_session(
    directory: &Path,
    store: &Arc<Mutex<Store>>,
    connections: &Connections,
    local_server_id: &str,
    target_server_id: &str,
    target_agent_id: &str,
    target_cwd: &str,
    host_label: &str,
    selection: &ProjectSelection,
) -> Result<OpenedPaseoAgent, String> {
    let mut connected_host = None;
    if connections.machine_for_environment(target_server_id).is_err() {
        if target_server_id == local_server_id {
            return Err("Local Paseo host is not connected".into());
        }
        connected_host = Some(connect_remote_host(
            directory,
            store,
            connections,
            local_server_id,
            target_server_id,
            selection,
        )?);
    }
    let machine = connections.machine_for_environment(target_server_id)?;

    // Fast path: already registered in Store (either previously or by `connect_remote_host`).
    {
        let guard = store.lock().map_err(|_| "Store unavailable")?;
        if let Some(local_id) = guard.find_remote_session_id(target_server_id, target_agent_id)?
            && let Some(remote) = guard.remote_session(local_id)?
        {
            return Ok(OpenedPaseoAgent {
                session_id: local_id,
                project_key: remote.project.key,
                summary: remote.summary,
                running: false,
                needs_input: false,
                draft: false,
                presentation: None,
                project_label: None,
                icon_path: None,
                connected_host,
            });
        }
    }

    // Fast path for provider-native subagents (`paseo-subagent:<parent>:<subagent>`):
    // open directly via Paseo's provider_subagents endpoint instead of scanning `sessions.list`.
    if target_agent_id.starts_with("paseo-subagent:") {
        let opened = connections.request(
            &machine.id,
            "paseo.providerSubagent.open",
            json!({"sessionId": target_agent_id}),
        )?;
        let matched_project = opened
            .get("project")
            .filter(|v| v.is_object())
            .ok_or("Missing Paseo provider subagent project")?
            .clone();
        let matched_session = opened
            .get("session")
            .filter(|v| v.is_object())
            .ok_or("Missing Paseo provider subagent summary")?
            .clone();
        let (remote_project, summary) = {
            let guard = store.lock().map_err(|_| "Store unavailable")?;
            guard.ephemeral_remote_status(&machine.environment_id);
            let remote_project =
                guard.remember_remote_project(&machine.environment_id, &matched_project)?;
            let summary = guard.register_remote_summary(&remote_project, &matched_session)?;
            (remote_project, summary)
        };
        let raw_name = matched_project["name"].as_str().unwrap_or("Paseo");
        let project_label = if target_server_id == local_server_id || host_label.trim().is_empty() {
            Some(raw_name.to_owned())
        } else {
            Some(format!("{raw_name} · {host_label}"))
        };
        let icon_path = cache_project_icon(directory, &remote_project.key, &matched_project)
            .ok()
            .flatten();
        let presentation = Some(json!({
            "bucket": matched_session["paseoBucket"],
            "enteredAt": matched_session["paseoStatusEnteredAt"],
            "createdAt": matched_session["createdAt"],
            "workspaceAnchor": false,
            "paseoCwd": matched_session["cwd"],
            "paseoArchiveParentAgentId": matched_session["paseoParentAgentId"],
            "paseoSubagentParentId": matched_session["paseoSubagentParentId"],
            "paseoSubagentParentServerId": matched_session["paseoSubagentParentServerId"],
            "paseoAgentId": matched_session["id"],
            "isSubagent": true,
            "paseoProviderSubagent": true,
        }));
        let running = matched_session["status"].as_str() == Some("running");
        return Ok(OpenedPaseoAgent {
            session_id: summary.id,
            summary,
            running,
            needs_input: false,
            draft: false,
            presentation,
            project_key: remote_project.key,
            project_label,
            icon_path,
            connected_host,
        });
    }

    // Slow path: locate the session's project on `machine` and register it into Store.
    let projects_val = connections.request(
        &machine.id,
        "projects.list",
        json!({"includeAll": true, "includeIcons": true}),
    )?;
    let rows = projects_val
        .as_array()
        .ok_or("Invalid Paseo projects response")?;
    let target_norm = target_cwd.trim_end_matches('/');
    let mut ordered_indices: Vec<usize> = (0..rows.len()).collect();
    ordered_indices.sort_by_key(|&ix| {
        let cwd = rows[ix]["cwd"].as_str().unwrap_or("").trim_end_matches('/');
        if !target_norm.is_empty() && cwd == target_norm {
            0usize
        } else if !target_norm.is_empty() && (target_norm.starts_with(cwd) || cwd.starts_with(target_norm)) {
            1
        } else {
            2
        }
    });

    let mut matched: Option<(Value, Value)> = None;
    for ix in ordered_indices {
        let project = &rows[ix];
        let Some(project_id) = project["id"].as_str() else {
            continue;
        };
        let Ok(response) = connections.request(
            &machine.id,
            "sessions.list",
            json!({"projectId": project_id}),
        ) else {
            continue;
        };
        let Some(values) = response
            .as_array()
            .or_else(|| response["values"].as_array())
        else {
            continue;
        };
        if let Some(session) = values
            .iter()
            .find(|v| v["id"].as_str() == Some(target_agent_id))
        {
            matched = Some((project.clone(), session.clone()));
            break;
        }
    }
    let (matched_project, matched_session) =
        matched.ok_or_else(|| format!("未在宿主机上找到会话 {target_agent_id}"))?;

    let (remote_project, summary) = {
        let guard = store.lock().map_err(|_| "Store unavailable")?;
        guard.ephemeral_remote_status(&machine.environment_id);
        let remote_project =
            guard.remember_remote_project(&machine.environment_id, &matched_project)?;
        let summary = guard.register_remote_summary(&remote_project, &matched_session)?;
        (remote_project, summary)
    };
    let raw_name = matched_project["name"].as_str().unwrap_or("Paseo");
    let project_label = if target_server_id == local_server_id || host_label.trim().is_empty() {
        Some(raw_name.to_owned())
    } else {
        Some(format!("{raw_name} · {host_label}"))
    };
    let icon_path = cache_project_icon(directory, &remote_project.key, &matched_project)
        .ok()
        .flatten();
    let presentation = Some(json!({
        "bucket": matched_session["paseoBucket"],
        "enteredAt": matched_session["paseoStatusEnteredAt"],
        "createdAt": matched_session["createdAt"],
        "workspaceAnchor": matched_session["paseoWorkspaceAnchor"],
        "paseoCwd": matched_session["cwd"],
        "paseoArchiveParentAgentId": matched_session.get("paseoArchiveParentAgentId").unwrap_or(&matched_session["paseoParentAgentId"]),
        "paseoSubagentParentId": matched_session["paseoSubagentParentId"],
        "paseoSubagentParentServerId": matched_session["paseoSubagentParentServerId"],
        "paseoAgentId": matched_session["id"],
    }));
    let running = matched_session["status"].as_str() == Some("running");
    let needs_input = matched_session["needsInput"].as_bool().unwrap_or(false);
    let draft = matched_session["draft"] == true;
    Ok(OpenedPaseoAgent {
        session_id: summary.id,
        summary,
        running,
        needs_input,
        draft,
        presentation,
        project_key: remote_project.key,
        project_label,
        icon_path,
        connected_host,
    })
}

pub(crate) struct Host {
    pub(crate) child: Arc<Mutex<Child>>,
    pub(crate) cwd: String,
    pub(crate) server_id: String,
    pub(crate) endpoint: String,
    pub(crate) store: Option<Store>,
    pub(crate) selection: ProjectSelection,
    pub(crate) projects: Vec<String>,
    pub(crate) all_projects: Vec<String>,
    pub(crate) icons: std::collections::HashMap<String, String>,
    pub(crate) labels: std::collections::HashMap<String, String>,
    pub(crate) hosts: Vec<RemoteHostInfo>,
    pub(crate) remote_folders: std::collections::HashMap<
        String,
        std::collections::HashMap<
            i64,
            (String, u64, Option<monocode_core::session_groups::RemoteFolder>),
        >,
    >,
}
impl Drop for Host {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
impl Host {
    pub(crate) fn install_quit(child: Arc<Mutex<Child>>, cx: &mut gpui::App) {
        cx.on_app_quit(move |cx| {
            let child = child.clone();
            cx.background_executor().spawn(async move {
                if let Ok(mut child) = child.lock() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            })
        })
        .detach();
    }
}

fn resources() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("PASEO_PROTOTYPE_RESOURCES") {
        return Ok(path.into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(exe
        .parent()
        .and_then(Path::parent)
        .ok_or("Missing bundle")?
        .join("Resources"))
}

pub(crate) fn start(directory: &Path) -> Result<Host, String> {
    let resource = resources()?;
    let node = prototype_config()
        .get("nodePath")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .map(Ok)
        .unwrap_or_else(|| {
            std::fs::read_to_string(resource.join("node-path.txt")).map_err(|e| e.to_string())
        })?;
    let mut child = Command::new(node.trim())
        .arg(resource.join("paseo-host.mjs"))
        .arg(directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdout = child.stdout.take().ok_or("Missing host output")?;
    let mut host = Host {
        child: Arc::new(Mutex::new(child)),
        cwd: String::new(),
        server_id: String::new(),
        endpoint: String::new(),
        store: None,
        selection: Default::default(),
        labels: Default::default(),
        projects: Vec::new(),
        all_projects: Vec::new(),
        icons: Default::default(),
        hosts: Vec::new(),
        remote_folders: Default::default(),
    };
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
        let _ = send.send(result);
    });
    let line = receive
        .recv_timeout(Duration::from_secs(40))
        .map_err(|_| "Paseo host startup timed out")?
        .map_err(|e| e.to_string())?;
    let info: Value = serde_json::from_str(&line)
        .map_err(|_| "Paseo host did not start; daemon connection or loopback unavailable")?;
    let connections = Connections::new(directory);
    let remembered = connections
        .list()?
        .first()
        .map(|m| m.environment_id.clone());
    let expected = prototype_config()["serverId"]
        .as_str()
        .map(str::to_owned)
        .or(remembered);
    if info["serverId"].as_str().is_none_or(str::is_empty)
        || expected
            .as_deref()
            .is_some_and(|expected| info["serverId"] != expected)
    {
        return Err("Paseo daemon identity mismatch".into());
    }
    // This directory belongs only to this bundle. Exactly one machine is provisioned.
    for old in connections.list()? {
        connections.disconnect(&old.id)?;
    }
    let machine = connections.connect(
        "Paseo".into(),
        info["endpoint"]
            .as_str()
            .ok_or("Missing host endpoint")?
            .into(),
        info["token"]
            .as_str()
            .ok_or("Missing host credential")?
            .into(),
    )?;
    if machine.environment_id != info["serverId"].as_str().unwrap_or("") {
        return Err("Paseo daemon identity mismatch".into());
    }
    host.server_id = machine.environment_id.clone();
    host.endpoint = machine.endpoint.clone();
    host.hosts = list_hosts(&connections, &host.server_id)
        .unwrap_or_else(|_| parse_hosts_response(&host.server_id, &json!({})));
    let db = Store::open_monocode(&directory.join("monocode.db"))?;
    db.ephemeral_remote_status(&machine.environment_id);
    let visible = connections.request(&machine.id, "projects.list", json!({}))?;
    let projects = connections.request(
        &machine.id,
        "projects.list",
        json!({"includeAll":true,"includeIcons":true}),
    )?;
    let saved = db
        .ui_state()?
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    host.selection = ProjectSelection::read(
        saved
            .as_ref()
            .and_then(|v| v["preferences"].get(PROJECT_SELECTION)),
    );
    if saved
        .as_ref()
        .and_then(|v| v["preferences"].get(PROJECT_SELECTION))
        .is_none()
    {
        host.selection.default_names = prototype_config()["defaultProjectNames"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if host.selection.default_names.is_empty()
            && let Some(name) = visible
                .as_array()
                .and_then(|a| a.first())
                .and_then(|p| p["name"].as_str())
        {
            host.selection.default_names.push(name.into());
        }
    }
    let selected = saved
        .as_ref()
        .and_then(|v| v["project"].as_str())
        .map(str::to_owned);
    let mut remembered_local = Vec::new();
    for project in projects.as_array().ok_or("Invalid Paseo projects")? {
        let remote = db.remember_remote_project(&machine.environment_id, project)?;
        let is_visible = visible
            .as_array()
            .is_some_and(|rows| rows.iter().any(|p| p["id"] == project["id"]));
        let chosen = host.selection.includes(
            &remote.key,
            project["name"].as_str().unwrap_or(""),
            is_visible,
        );
        if chosen {
            let sessions = connections.request(
                &machine.id,
                "sessions.list",
                json!({"projectId":remote.project_id}),
            )?;
            let values = sessions.as_array().ok_or("Invalid Paseo sessions")?;
            let registered = db.sync_remote_summaries(&remote, values)?;
            let project_folders: std::collections::HashMap<_, _> = registered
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
                            monocode_core::session_groups::RemoteFolder::from_json(
                                &v["paseoFolder"],
                            ),
                        ),
                    ))
                })
                .collect();
            if !project_folders.is_empty() {
                host.remote_folders
                    .insert(remote.key.clone(), project_folders);
            }
        }
        host.labels.insert(
            remote.key.clone(),
            project["name"].as_str().unwrap_or("Paseo").into(),
        );
        host.all_projects.push(remote.key.clone());
        if chosen {
            host.projects.push(remote.key.clone());
        }
        if let Some(icon_path) = cache_project_icon(directory, &remote.key, project)? {
            host.icons.insert(remote.key.clone(), icon_path);
        }
        remembered_local.push((remote, is_visible));
    }
    if host.all_projects.is_empty() {
        return Err("Paseo has no projects".into());
    }
    if host.projects.is_empty() {
        let fallback_local = remembered_local
            .iter()
            .find(|(remote, is_visible)| *is_visible && !host.selection.is_removed(&remote.key))
            .or_else(|| {
                remembered_local
                    .iter()
                    .find(|(remote, _)| !host.selection.is_removed(&remote.key))
            });
        if let Some((remote, _)) = fallback_local {
            let sessions = connections.request(
                &machine.id,
                "sessions.list",
                json!({"projectId": remote.project_id}),
            )?;
            let values = sessions.as_array().ok_or("Invalid Paseo sessions")?;
            let registered = db.sync_remote_summaries(remote, values)?;
            let project_folders: std::collections::HashMap<_, _> = registered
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
                            monocode_core::session_groups::RemoteFolder::from_json(
                                &v["paseoFolder"],
                            ),
                        ),
                    ))
                })
                .collect();
            if !project_folders.is_empty() {
                host.remote_folders
                    .insert(remote.key.clone(), project_folders);
            }
            host.projects.push(remote.key.clone());
        }
    }
    host.cwd = resolve_boot_cwd(&host.projects, &host.selection, selected.as_deref());
    if host.projects.is_empty() && !host.selection.is_removed(&host.cwd) {
        host.projects.push(host.cwd.clone());
    }
    let retained: std::collections::HashSet<_> = host.projects.iter().cloned().collect();
    // Hidden project directories can be fetched on demand; no background registration.
    db.compact_remote_cache(&machine.environment_id, &retained)?;
    host.store = Some(db);
    Ok(host)
}

/// Preserves the user's saved project space order across restarts while pruning
/// removed entries and stale local projects no longer chosen on `local_server_id`,
/// keeping saved remote host spaces in their exact slots, and appending any newly
/// chosen local projects at the end.
pub(crate) fn merge_boot_projects(
    saved_projects: &[String],
    local_server_id: &str,
    local_chosen: &[String],
    selection: &ProjectSelection,
) -> Vec<String> {
    let local_prefix = format!("remote://{local_server_id}/");
    let mut merged = Vec::new();
    for p in saved_projects {
        if p.is_empty() || selection.is_removed(p) || merged.iter().any(|e| e == p) {
            continue;
        }
        if p.starts_with(&local_prefix) {
            if local_chosen.iter().any(|c| c == p) {
                merged.push(p.clone());
            }
        } else if p.starts_with("remote://") {
            merged.push(p.clone());
        }
    }
    for p in local_chosen {
        if !p.is_empty() && !selection.is_removed(p) && !merged.iter().any(|e| e == p) {
            merged.push(p.clone());
        }
    }
    merged
}

/// Resolves the active startup project without resurrecting explicitly removed local projects.
fn resolve_boot_cwd(
    chosen_local_projects: &[String],
    selection: &ProjectSelection,
    saved_project: Option<&str>,
) -> String {
    if let Some(first) = chosen_local_projects.first() {
        return first.clone();
    }
    if let Some(saved) = saved_project
        .filter(|s| !s.is_empty() && !selection.is_removed(s))
    {
        return saved.to_owned();
    }
    if let Some(added) = selection
        .added
        .iter()
        .find(|p| !p.is_empty() && !selection.is_removed(p))
    {
        return added.clone();
    }
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

fn check_scratch(directory: &Path) -> Result<(), String> {
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let canonical = directory.canonicalize().map_err(|e| e.to_string())?;
    let temporary = std::env::temp_dir()
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !canonical.starts_with(&temporary) && !canonical.starts_with("/private/tmp") {
        return Err("Host checks require an isolated temporary directory".into());
    }
    Ok(())
}

pub(crate) fn check(directory: &Path) -> Result<(), String> {
    check_scratch(directory)?;
    let mut host = start(directory)?;
    let connections = Connections::new(directory);
    let machine = connections.list()?.into_iter().next().ok_or("No machine")?;
    let db = host.store.take().ok_or("Bootstrap store missing")?;
    let sessions = db.sessions()?;
    let selected = sessions
        .iter()
        .find(|s| s.cwd == host.cwd && !s.archived)
        .ok_or("No sessions in default project")?;
    let binding = db
        .remote_session(selected.id)?
        .ok_or("Missing remote identity")?;
    let workspace_choices = connections.request(
        &machine.id,
        "paseo.workspaces",
        json!({"projectId":binding.project.project_id}),
    )?;
    let workspace_choices = workspace_choices
        .as_array()
        .ok_or("Invalid workspace choices")?;
    let id = binding.session_id.ok_or("Missing agent ID")?;
    let snapshot = connections.load_session(&machine.id, &id, None)?;
    let repeated = connections.load_session(&machine.id, &id, Some(&snapshot))?;
    if snapshot["session"]["id"] != id || repeated["session"]["id"] != id {
        return Err("Wrong agent".into());
    }
    let (history, turns) = Store::project_remote_history(&snapshot)?;
    let descriptor = connections.request(&machine.id, "environment.describe", json!({}))?;
    println!(
        "{}",
        json!({"serverId":machine.environment_id,"agentId":id,"sessions":sessions.len(),"nativeRows":history.rows.len(),
        "nativeTurns":turns.len(),"revision":snapshot["revision"],"version":descriptor["name"],"shell":"original",
        "identityVerified":true,"readOnly":true,"workspaceChoicesRead":true,"workspaceChoiceCount":workspace_choices.len(),"visibleProjects":host.projects.len(),"allProjects":host.all_projects.len(),"iconsResolved":host.icons.len(),"visibleProjectNames":host.projects.iter().filter_map(|key|host.labels.get(key)).collect::<Vec<_>>(),"defaultProjectMatchesNewest":host.projects.first()==Some(&host.cwd)})
    );
    Ok(())
}

/// Initial-open background path, twice over the newest sessions. Deliberately
/// omits view/clearAttention and never attaches a runtime or sends a command.
pub(crate) fn switch_check(directory: &Path) -> Result<(), String> {
    check_scratch(directory)?;
    let mut host = start(directory)?;
    let store = Arc::new(Mutex::new(
        host.store.take().ok_or("Bootstrap store missing")?,
    ));
    let client = Arc::new(Connections::new(directory));
    let mut sessions = store.lock().map_err(|e| e.to_string())?.sessions()?;
    sessions.retain(|s| !s.archived);
    sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
    sessions.truncate(10);
    if sessions.is_empty() {
        return Err("No Paseo sessions to measure".into());
    }
    let mut samples = Vec::new();
    for pass in ["cold", "warm"] {
        for (index, session) in sessions.iter().enumerate() {
            let prepared = crate::conversation::remote::prepare_remote_open(
                &store,
                session.id,
                None,
                Some(client.clone()),
                true,
            )?;
            samples.push(json!({"pass":pass,"sessionIndex":index,"phases":prepared.timings}));
        }
    }
    println!(
        "{}",
        json!({"readOnly":true,"sameInitialOpenWorker":true,
        "viewCommands":0,"sessions":sessions.len(),"samples":samples})
    );
    Ok(())
}

#[cfg(target_os = "macos")]
fn disk_bytes() -> Option<u64> {
    let mut usage: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::proc_pid_rusage(
            std::process::id() as i32,
            libc::RUSAGE_INFO_V2,
            (&mut usage as *mut libc::rusage_info_v2).cast(),
        )
    };
    (result == 0).then_some(usage.ri_diskio_byteswritten)
}
#[cfg(not(target_os = "macos"))]
fn disk_bytes() -> Option<u64> {
    None
}

/// Same worker as Shell and same single-snapshot persistence as Conversation;
/// metadata/history reads only. No view/clearAttention or agent commands.
pub(crate) fn perf_check(directory: &Path) -> Result<(), String> {
    check_scratch(directory)?;
    let mut host = start(directory)?;
    let client = Connections::new(directory);
    let machine = client.list()?.into_iter().next().ok_or("No machine")?;
    let db = host.store.take().ok_or("Bootstrap store missing")?;
    let sessions = db.sessions()?;
    let selected = sessions
        .iter()
        .find(|s| {
            s.cwd == host.cwd
                && !s.archived
                && db
                    .remote_session(s.id)
                    .ok()
                    .flatten()
                    .is_some_and(|r| !r.running && !r.needs_input)
        })
        .ok_or("No idle session in default project; retry when quiet")?;
    let binding = db
        .remote_session(selected.id)?
        .ok_or("Missing remote binding")?;
    let agent = binding.session_id.clone().ok_or("Missing agent identity")?;
    let store = Arc::new(Mutex::new(db));
    let warm =
        crate::runtime::remote::refresh_project_index(&store, &client, &host.cwd, None, true)?
            .ok_or("Initial index missing")?;
    let mut revision = warm.revision;
    let mut structure = warm
        .structural_revision
        .ok_or("Structural directory revision missing")?;
    let warm_lock_ms = warm.lock_ms;
    let mut snapshot = client.load_session(&machine.id, &agent, None)?;
    store
        .lock()
        .map_err(|_| "Store unavailable")?
        .register_remote_summary(&binding.project, &snapshot)?;
    let before = store
        .lock()
        .map_err(|_| "Store unavailable")?
        .sidecar_write_metrics();
    let os_before = disk_bytes();
    let started = std::time::Instant::now();
    let mut directory_changes = 0;
    let mut snapshot_changes = 0;
    let mut volatile_changes = 0;
    let mut structural_changes = 0;
    let mut max_lock_ms = 0f64;
    let mut max_snapshot_lock_ms = 0f64;
    for tick in 1..=10 {
        let due = Duration::from_secs(tick * 3);
        if let Some(wait) = due.checked_sub(started.elapsed()) {
            std::thread::sleep(wait);
        }
        if let Some(index) = crate::runtime::remote::refresh_project_index(
            &store,
            &client,
            &host.cwd,
            revision.as_deref(),
            true,
        )? {
            revision = index.revision;
            directory_changes += 1;
            let next_structure = index
                .structural_revision
                .ok_or("Structural directory revision missing")?;
            if next_structure != structure {
                structural_changes += 1;
            } else {
                volatile_changes += 1;
            }
            structure = next_structure;
            max_lock_ms = max_lock_ms.max(index.lock_ms);
        }
        let next = client.load_session(&machine.id, &agent, Some(&snapshot))?;
        if next["revision"] != snapshot["revision"] {
            snapshot_changes += 1;
        }
        let guard = store.lock().map_err(|_| "Store unavailable")?;
        let held = std::time::Instant::now();
        guard.register_remote_summary(&binding.project, &next)?;
        max_snapshot_lock_ms = max_snapshot_lock_ms.max(held.elapsed().as_secs_f64() * 1000.);
        drop(guard);
        snapshot = next;
    }
    let after = store
        .lock()
        .map_err(|_| "Store unavailable")?
        .sidecar_write_metrics();
    let os_written = os_before
        .zip(disk_bytes())
        .map(|(before, after)| after.saturating_sub(before));
    let logical = after.1 - before.1;
    println!(
        "{}",
        json!({"readOnlyDaemon":true,"windowOpened":false,"serverId":machine.environment_id,
        "sessions":sessions.len(),"visibleProjects":host.projects.len(),"allProjects":host.all_projects.len(),
        "seconds":started.elapsed().as_secs_f64(),"ticks":10,"sidecarWrites":after.0-before.0,"sidecarPayloadBytes":logical,
        "nativeDiskBytesWritten":os_written,"warmRefreshLockMs":warm_lock_ms,"maxRefreshLockMs":max_lock_ms,
        "maxSnapshotLockMs":max_snapshot_lock_ms,"directoryChanges":directory_changes,"volatileDirectoryChanges":volatile_changes,"structuralDirectoryChanges":structural_changes,"snapshotChanges":snapshot_changes,
        "steady":structural_changes==0 && snapshot_changes==0,"targetBytes":1_000_000,
        "targetMet":logical<1_000_000 && os_written.is_some_and(|bytes|bytes<1_000_000)})
    );
    Ok(())
}

/// Pure UI restrictions for this bundle; never changes real-host defaults.
pub(crate) fn restrict_workspace(w: &mut crate::workspace::Workspace) {
    if !w.preferences.extra.contains_key("paseo_local_ui_v1") {
        w.preferences.notes = true;
        w.sidebar_notes_visible = true;
        w.preferences.working_agents = true;
        w.sidebar_activity_visible = true;
        w.preferences
            .extra
            .insert("paseo_local_ui_v1".into(), json!(true));
    }

    w.sidebar_automations_visible = false;
    w.sidebar_inbox_visible = false;
    w.preferences.monos = false;
    w.preferences.quick_composer = false;
    // Paseo quota defaults to remaining %, once; later explicit choices are kept.
    if !w.preferences.extra.contains_key("paseo_usage_v1") {
        w.preferences.show_remaining_usage = true;
        w.preferences
            .extra
            .insert("paseo_usage_v1".into(), json!(true));
    }
    w.preferences.idle_agents = 0;
    w.title_order.retain(|tab| {
        matches!(
            tab,
            crate::workspace::TitleTab::Session(_)
                | crate::workspace::TitleTab::Search
                | crate::workspace::TitleTab::App(crate::workspace::AppView::Notes)
        )
    });
    w.scope_focus.retain(|_, tab| {
        matches!(
            tab,
            crate::workspace::TitleTab::Session(_)
                | crate::workspace::TitleTab::Search
                | crate::workspace::TitleTab::App(crate::workspace::AppView::Notes)
        )
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gpui::{App, AppContext, TestAppContext, px};
    fn configure(cx: &mut App) {
        let preferences = crate::settings::Preferences {
            paced_reveal: false,
            ..Default::default()
        };
        crate::theme::configure(&preferences, false);
        cx.set_global(preferences);
        crate::input::bind(cx);
        crate::popover::bind(cx);
        crate::shell::bind_keys(cx);
        cx.set_reduce_motion(true);
    }
    #[test]
    fn local_terminal_authority_and_status_order_are_explicit() {
        let dir = std::env::temp_dir().join(format!(
            "paseo-terminal-test-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let cwd = dir.as_path().to_str().unwrap();
        let project = format!("remote://fixture{cwd}");
        assert_eq!(
            terminal_path(true, "fixture", &project, "http://127.0.0.1:1234", cwd).unwrap(),
            dir.as_path().canonicalize().unwrap().to_str().unwrap()
        );
        assert!(
            terminal_path(false, "fixture", &project, "http://127.0.0.1:1234", cwd)
                .unwrap_err()
                .contains("remote projects")
        );
        assert!(terminal_path(true, "other", &project, "http://127.0.0.1:1234", cwd).is_err());
        assert!(
            terminal_path(
                true,
                "fixture",
                &project,
                "http://example.invalid:1234",
                cwd
            )
            .is_err()
        );
        assert_eq!(
            terminal_path(
                true,
                "fixture",
                &project,
                "http://127.0.0.1:1234",
                "/synthetic/missing-folder"
            )
            .unwrap_err(),
            "Project folder not found on this Mac"
        );
        let link = format!("remote://fixture{cwd}/src/main.rs:12:1");
        assert_eq!(
            local_file(true, "fixture", "http://127.0.0.1:1234", &link).unwrap(),
            format!("{cwd}/src/main.rs:12:1")
        );
        assert!(local_file(false, "fixture", "http://127.0.0.1:1234", &link).is_none());
        assert!(local_file(true, "other", "http://127.0.0.1:1234", &link).is_none());
        assert!(local_file(true, "fixture", "http://example.invalid:1234", &link).is_none());
        assert!(local_file(true, "fixture", "http://127.0.0.1:1234", "/plain/path").is_none());
        assert_eq!(
            StatusBucket::ALL.map(StatusBucket::label),
            ["Needs input", "Failed", "Attention", "Working", "Done"]
        );
        for (value, wanted) in [
            ("needs_input", StatusBucket::NeedsInput),
            ("failed", StatusBucket::Failed),
            ("attention", StatusBucket::Attention),
            ("running", StatusBucket::Working),
            ("done", StatusBucket::Done),
        ] {
            assert_eq!(
                StatusBucket::from_details(&json!({"bucket":value}), false, false),
                wanted
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn project_selection_defaults_and_add_back_are_persistent_opt_in() {
        let config = ProjectSelection {
            default_names: vec!["Workspace".into(), "Helpers".into()],
            added: vec![],
            ..Default::default()
        };
        assert!(config.includes("daily", "Workspace", true));
        assert!(config.includes("bots", "Helpers", true));
        assert!(!config.includes("fixture", "fixture", true));
        assert!(!config.includes("daily", "Workspace", false));
        let mut config = config;
        config.added.push("fixture".into());
        config.removed.push("daily".into());
        config.mirror_repos.push("demo-project".into());
        assert!(!config.includes("daily", "Workspace", true));
        assert_eq!(
            config.matches_mirrored_repo("remote://srv-b/workspace/demo/work/demo-project", true),
            Some("demo-project".into())
        );
        assert_eq!(
            config.matches_mirrored_repo("remote://srv-b/workspace/demo/work/demo-project", false),
            None
        );
        config
            .removed
            .push("remote://srv-b/workspace/demo/work/demo-project".into());
        assert_eq!(
            config.matches_mirrored_repo("remote://srv-b/workspace/demo/work/demo-project", true),
            None
        );
        let value = serde_json::to_value(config).unwrap();
        assert!(value.get("mirrorRepos").is_none());
        let restored = ProjectSelection::read(Some(&value));
        assert!(restored.includes("fixture", "fixture", false));
        assert!(!restored.includes("daily", "Workspace", true));
        assert!(restored.mirror_repos.is_empty());
        assert!(!project_ui(&crate::settings::Preferences::default()));

        // Archiving the last local project must not resurrect it on restart.
        let archived_only = ProjectSelection {
            default_names: vec![],
            added: vec![],
            removed: vec!["remote://srv-mac/Users/demo/demo-project".into()],
            mirror_repos: vec![],
        };
        let cwd = resolve_boot_cwd(
            &[],
            &archived_only,
            Some("remote://srv-mac/Users/demo/demo-project"),
        );
        assert_ne!(cwd, "remote://srv-mac/Users/demo/demo-project");
        assert!(!archived_only.is_removed(&cwd));
        let cwd_with_saved_remote = resolve_boot_cwd(
            &[],
            &archived_only,
            Some("remote://srv-demo-a/workspace/demo/demo-project"),
        );
        assert_eq!(cwd_with_saved_remote, "remote://srv-demo-a/workspace/demo/demo-project");

        let mac_ai = "remote://srv-mac/Users/demo/demo-project".to_owned();
        let mac_canal = "remote://srv-mac/Users/demo/canal-mono".to_owned();
        let mac_stale = "remote://srv-mac/Users/demo/stale".to_owned();
        let mac_new = "remote://srv-mac/Users/demo/new-proj".to_owned();
        let remote_ai = "remote://srv-ai/remote/code/demo-project".to_owned();
        let remote_demo_a = "remote://srv-demo-a/remote/code/demo-project".to_owned();
        let removed_remote = "remote://srv-ai/remote/code/canal-mono".to_owned();
        let merge_selection = ProjectSelection {
            default_names: vec![],
            added: vec![mac_ai.clone(), mac_canal.clone(), remote_ai.clone(), remote_demo_a.clone()],
            removed: vec![removed_remote.clone()],
            mirror_repos: vec![],
        };
        let saved_order = vec![
            remote_ai.clone(),
            mac_ai.clone(),
            mac_stale,
            removed_remote,
            mac_canal.clone(),
            remote_demo_a.clone(),
        ];
        assert_eq!(
            merge_boot_projects(
                &saved_order,
                "srv-mac",
                &[mac_canal.clone(), mac_ai.clone()],
                &merge_selection,
            ),
            vec![remote_ai.clone(), mac_ai.clone(), mac_canal.clone(), remote_demo_a.clone()]
        );
        assert_eq!(
            merge_boot_projects(
                &saved_order,
                "srv-mac",
                &[mac_canal.clone(), mac_ai.clone(), mac_new.clone()],
                &merge_selection,
            ),
            vec![remote_ai, mac_ai, mac_canal, remote_demo_a, mac_new]
        );
    }
    #[gpui::test]
    fn paseo_default_shell_exposes_new_chat_and_dispatches_selected_project_draft(
        cx: &mut TestAppContext,
    ) {
        cx.update(configure);
        let window = cx.add_window(|_, cx| crate::shell::paseo_shell_fixture(cx));
        let cx = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("new-tab").is_some(),
            "original titlebar + exists"
        );
        // Switch by the real original project tab, then click the new affordance.
        let project = cx.debug_bounds("project-space-1").expect("Helpers tab");
        cx.simulate_click(project.center(), Default::default());
        cx.run_until_parked();
        let button = cx
            .debug_bounds("sidebar-new-chat")
            .expect("New chat visible");
        cx.simulate_click(button.center(), Default::default());
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                assert_eq!(shell.workspace.project, "remote://paseo-fixture/second");
                shell.paseo_fixture_check_draft_and_add(cx);
            })
            .unwrap();
    }
    #[gpui::test]
    fn original_shell_mounts_remote_identity_and_real_workspace_layout(cx: &mut TestAppContext) {
        cx.update(configure);
        let window = cx.add_window(|_, cx| crate::shell::paseo_shell_fixture(cx));
        cx.refresh().unwrap();
        window
            .update(cx, |shell, _, _| {
                assert!(
                    shell
                        .workspace
                        .project
                        .starts_with("remote://paseo-fixture/")
                );
                assert!(!shell.workspace.preferences.monos);
                assert!(!shell.workspace.sidebar_automations_visible);
                assert_eq!(shell.workspace.tabs.len(), 1);
            })
            .unwrap();
    }
    #[gpui::test]
    fn adapter_blocks_replay_into_original_transcript(cx: &mut TestAppContext) {
        cx.update(configure);
        let Some(directory) = std::env::var_os("PASEO_R8_BLOCKS") else {
            return;
        };
        let window = cx.add_window(|_, _| crate::transcript::TranscriptView::new());
        let files = std::fs::read_dir(directory)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(files.len(), 16);
        let mut count = 0;
        for file in files {
            let snapshots: Vec<Value> =
                serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap();
            for snapshot in snapshots {
                count += 1;
                let (history, turns) = Store::project_remote_history(&snapshot).unwrap();
                window
                    .update(cx, |view, _, cx| {
                        view.paseo_mode();
                        view.set_turns(turns);
                        view.restore_history(history.rows, cx);
                        let _ = view.test_work_rows(false, cx);
                    })
                    .unwrap();
                cx.refresh().unwrap();
            }
        }
        assert_eq!(count, 37);
    }
    #[gpui::test]
    fn authoritative_paseo_history_replacement_drops_removed_tail(cx: &mut TestAppContext) {
        cx.update(configure);
        let window = cx.add_window(|_, _| crate::transcript::TranscriptView::new());
        window
            .update(cx, |view, _, cx| {
                view.paseo_mode();
                for texts in [
                    vec!["old question", "old answer", "old tail"],
                    vec!["new answer"],
                    vec![],
                ] {
                    let rows = texts
                        .iter()
                        .map(|text| monocode_core::transcript::Row {
                            role: "assistant".into(),
                            text: (*text).into(),
                            first: true,
                            sent_at: None,
                        })
                        .collect();
                    view.install_prepared_history(
                        crate::transcript::PreparedHistory::new(rows, false),
                        cx,
                    );
                    assert_eq!(
                        view.source_rows()
                            .iter()
                            .map(|r| r.text.as_str())
                            .collect::<Vec<_>>(),
                        texts
                    );
                }
            })
            .unwrap();
    }
    #[test]
    #[cfg(target_os = "macos")]
    #[ignore = "Requires Metal; actual original Shell, synthetic data, no OS window/daemon"]
    fn render_paseo_full_shell_fixture() {
        let mut cx = gpui::HeadlessAppContext::with_platform(
            Arc::new(gpui_apple::AppleTextSystem::new()),
            Arc::new(crate::assets::Assets),
            || {
                Ok(Some(Box::new(
                    gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
                )))
            },
        );
        cx.update(configure);
        let window = cx
            .open_window(gpui::size(px(1180.), px(800.)), |_, cx| {
                cx.new(crate::shell::paseo_shell_fixture)
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.run_until_parked();
        let image = cx.capture_screenshot(window.into()).unwrap();
        let expected = cx
            .update_window(window.into(), |_, window, _| {
                window.bounds().size.to_device_pixels(window.scale_factor())
            })
            .unwrap();
        assert_eq!(
            (image.width(), image.height()),
            (expected.width.0 as u32, expected.height.0 as u32)
        );
        let output = PathBuf::from(
            std::env::var_os("PASEO_R11B_RENDER_DIR")
                .or_else(|| std::env::var_os("PASEO_R11_RENDER_DIR"))
                .or_else(|| std::env::var_os("PASEO_R9_RENDER_DIR"))
                .or_else(|| std::env::var_os("PASEO_R8_RENDER_DIR"))
                .expect("Set isolated render directory"),
        );
        std::fs::create_dir_all(&output).unwrap();
        image.save(output.join("r11-default-window.png")).unwrap();

        cx.update_window(window.into(), |shell, window, cx| {
            shell
                .downcast::<crate::shell::Shell>()
                .unwrap()
                .update(cx, |shell, cx| {
                    shell.paseo_fixture_show_switcher(window, cx);
                });
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.capture_screenshot(window.into())
            .unwrap()
            .save(output.join("r11-project-switcher.png"))
            .unwrap();
        cx.update_window(window.into(), |shell, window, cx| {
            shell
                .downcast::<crate::shell::Shell>()
                .unwrap()
                .update(cx, |shell, cx| {
                    shell.paseo_fixture_show_favorites(window, cx)
                });
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.capture_screenshot(window.into())
            .unwrap()
            .save(output.join("r11-favorites.png"))
            .unwrap();
        for lang in ["en", "zh-CN"] {
            cx.update_window(window.into(), |shell, window, cx| {
                shell
                    .downcast::<crate::shell::Shell>()
                    .unwrap()
                    .update(cx, |shell, cx| {
                        shell.paseo_fixture_r11b(lang, true, true, window, cx)
                    });
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.capture_screenshot(window.into())
                .unwrap()
                .save(output.join(format!("r11b-{lang}-terminal-status.png")))
                .unwrap();
            cx.update_window(window.into(), |shell, window, cx| {
                shell
                    .downcast::<crate::shell::Shell>()
                    .unwrap()
                    .update(cx, |shell, cx| {
                        shell.paseo_fixture_show_favorites(window, cx)
                    });
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.capture_screenshot(window.into())
                .unwrap()
                .save(output.join(format!("r11b-{lang}-favorites.png")))
                .unwrap();
        }
        cx.update_window(window.into(), |shell, window, cx| {
            shell
                .downcast::<crate::shell::Shell>()
                .unwrap()
                .update(cx, |shell, cx| shell.paseo_fixture_show_queue(window, cx));
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.capture_screenshot(window.into())
            .unwrap()
            .save(output.join("r13-native-queue.png"))
            .unwrap();
    }

    pub(crate) struct MockLoopbackHost {
        pub(crate) endpoint: String,
        stopped: Arc<std::sync::atomic::AtomicBool>,
        join: Option<std::thread::JoinHandle<()>>,
    }
    impl MockLoopbackHost {
        pub(crate) fn spawn(
            env_id: &'static str,
            expected_token: &'static str,
            capabilities: Vec<&'static str>,
            mut handler: impl FnMut(&str, &Value) -> Result<Value, String> + Send + 'static,
        ) -> Self {
            use std::io::{Read, Write};
            use std::sync::atomic::{AtomicBool, Ordering};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            listener.set_nonblocking(true).unwrap();
            let stopped = Arc::new(AtomicBool::new(false));
            let done = stopped.clone();
            let join = std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    let (mut stream, _) = match listener.accept() {
                        Ok(pair) => pair,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                            continue;
                        }
                        Err(_) => break,
                    };
                    stream.set_nonblocking(false).unwrap();
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut size = 0usize;
                    let mut authorized = false;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                size = v.trim().parse().unwrap_or(0);
                            } else if k.eq_ignore_ascii_case("authorization") {
                                authorized = v.trim() == format!("Bearer {expected_token}");
                            }
                        }
                    }
                    let mut buf = vec![0u8; size];
                    let _ = reader.read_exact(&mut buf);
                    if !authorized {
                        let body = r#"{"error":"Device credential is invalid"}"#;
                        let _ = write!(
                            stream,
                            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        continue;
                    }
                    let req: Value = serde_json::from_slice(&buf).unwrap_or_else(|_| json!({}));
                    let method = req["method"].as_str().unwrap_or("");
                    let reply = if method == "environment.describe" {
                        Ok(json!({
                            "protocolVersion": 1,
                            "environmentId": env_id,
                            "name": format!("Paseo {env_id}"),
                            "providers": ["codex"],
                            "capabilities": capabilities,
                        }))
                    } else if req["environmentId"].as_str() != Some(env_id) {
                        Err("Host identity changed".into())
                    } else {
                        handler(method, &req["params"])
                    };
                    let (status, payload) = match reply {
                        Ok(result) => ("200 OK", json!({ "result": result }).to_string()),
                        Err(error) => ("400 Bad Request", json!({ "error": error }).to_string()),
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                        payload.len()
                    );
                }
            });
            Self {
                endpoint,
                stopped,
                join: Some(join),
            }
        }
    }
    impl Drop for MockLoopbackHost {
        fn drop(&mut self) {
            self.stopped
                .store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    #[test]
    fn multihost_terminal_and_local_file_isolation_and_cross_host_session_scoping() {
        // Remote Devbox paths must never pass terminal_path or local_file against local-mac-id.
        assert_eq!(
            terminal_path(
                true,
                "local-mac-id",
                "remote://demo-host-a/home/user/repo",
                "http://127.0.0.1:1234",
                "/home/user/repo",
            ),
            Err("Terminals are not available on remote projects.")
        );
        assert_eq!(
            local_file(
                true,
                "local-mac-id",
                "http://127.0.0.1:1234",
                "remote://demo-host-a/home/user/repo/src/lib.rs:10:1",
            ),
            None
        );
        assert_eq!(
            local_file(
                true,
                "local-mac-id",
                "http://127.0.0.1:1234",
                "remote://local-mac-id/Users/user/repo/src/lib.rs:10:1",
            ),
            Some("/Users/user/repo/src/lib.rs:10:1".into())
        );

        // Identical repo cwds and identical agent IDs on Local Mac vs demo-host-a vs demo-host-b
        // never collide on project keys, session handles, or parent/child links.
        let store = Store::open(Path::new(":memory:")).unwrap();
        let proj_json =
            json!({"id": "paseo:/work/demo-project", "cwd": "/work/demo-project", "name": "demo-project"});
        let mac_proj = store
            .remember_remote_project("local-mac-id", &proj_json)
            .unwrap();
        let demo_a_proj = store
            .remember_remote_project("demo-host-a", &proj_json)
            .unwrap();
        let ai_proj = store
            .remember_remote_project("demo-host-b-id", &proj_json)
            .unwrap();
        assert_ne!(mac_proj.key, demo_a_proj.key);
        assert_ne!(demo_a_proj.key, ai_proj.key);
        assert_ne!(mac_proj.key, ai_proj.key);

        let mac_sessions = vec![
            json!({"id": "shared-root", "title": "Mac Root", "harness": "codex", "model": "codex:gpt-5.4", "status": "idle", "updatedAt": 1000}),
        ];
        let demo_a_sessions = vec![
            json!({"id": "shared-root", "title": "DemoA Root", "harness": "codex", "model": "codex:gpt-5.4", "status": "idle", "updatedAt": 2000}),
            json!({"id": "demo_a-child-only", "title": "Demo A Child", "harness": "codex", "model": "codex:gpt-5.4", "status": "running", "updatedAt": 2100, "paseoParentAgentId": "shared-root"}),
            json!({"id": "orphan-foreign-child", "title": "Orphan Child", "harness": "codex", "model": "codex:gpt-5.4", "status": "idle", "updatedAt": 2200, "paseoParentAgentId": "mac-only-parent"}),
        ];
        let mac_only = vec![
            json!({"id": "shared-root", "title": "Mac Root", "harness": "codex", "model": "codex:gpt-5.4", "status": "idle", "updatedAt": 1000}),
            json!({"id": "mac-only-parent", "title": "Mac Only Parent", "harness": "codex", "model": "codex:gpt-5.4", "status": "idle", "updatedAt": 1500}),
        ];
        let _ = mac_sessions;
        let mac_reg = store.sync_remote_summaries(&mac_proj, &mac_only).unwrap();
        let demo_a_reg = store
            .sync_remote_summaries(&demo_a_proj, &demo_a_sessions)
            .unwrap();
        assert_ne!(mac_reg[0].summary.id, demo_a_reg[0].summary.id);
        let links = store.started_links().unwrap();
        // demo_a-child-only links ONLY to DemoA's shared-root, NEVER Mac's shared-root.
        assert_eq!(
            links.get(&demo_a_reg[1].summary.id),
            Some(&demo_a_reg[0].summary.id)
        );
        // orphan-foreign-child does NOT cross-link to mac-only-parent on local-mac-id!
        assert_eq!(links.get(&demo_a_reg[2].summary.id), None);
    }

    #[test]
    fn multihost_discovery_and_connect_remote_host_roundtrip() {
        const TOKEN: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC";
        let dir = std::env::temp_dir().join(format!(
            "paseo-multihost-rust-test-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("paseo-host-token"), TOKEN).unwrap();

        let demo_a_server = MockLoopbackHost::spawn(
            "srv-demo-a",
            TOKEN,
            vec!["sessions", "paseo.workspaces", "paseo.usage"],
            |method, _params| match method {
                "projects.list" => Ok(json!([
                    {"id": "paseo:/home/user/demo-project", "cwd": "/home/user/demo-project", "name": "demo-project", "exists": true, "active": true}
                ])),
                "sessions.list" => Ok(json!([
                    {"id": "demo_a-root", "title": "Demo Host A Task", "harness": "codex", "model": "codex:gpt-5.4", "status": "idle", "updatedAt": 5000, "paseoBucket": "done", "paseoWorkspaceAnchor": true},
                    {"id": "demo_a-sub", "title": "Devbox Subagent", "harness": "codex", "model": "codex:gpt-5.4", "status": "running", "updatedAt": 5100, "paseoBucket": "running", "paseoParentAgentId": "demo_a-root"}
                ])),
                _ => Err(format!("unexpected remote method {method}")),
            },
        );
        let demo_a_endpoint = demo_a_server.endpoint.clone();

        let local_server = MockLoopbackHost::spawn(
            "local-mac-id",
            TOKEN,
            vec!["sessions", "paseo.hosts", "files.read"],
            move |method, params| match method {
                "paseo.hosts.list" => Ok(json!({
                    "supported": true,
                    "self": {"serverId": "local-mac-id", "label": "Local Mac"},
                    "hosts": [
                        {"registrationId": "r1", "serverId": "srv-demo-a", "label": "demo-host-a", "enabled": true, "status": "online", "targetDescription": "ssh://demo-host-a", "connected": false},
                        {"registrationId": "r2", "serverId": "srv-demo-b", "label": "demo-host-b", "enabled": true, "status": "offline", "canRetryDirect": true, "targetDescription": "ssh://demo-host-b", "connected": false}
                    ]
                })),
                "paseo.hosts.connect" => match params["serverId"].as_str() {
                    Some("srv-demo-a") => Ok(json!({
                        "serverId": "srv-demo-a",
                        "label": "demo-host-a",
                        "status": "online",
                        "endpoint": demo_a_endpoint,
                        "isRemote": true,
                    })),
                    Some("srv-non-loopback") => Ok(json!({
                        "serverId": "srv-non-loopback",
                        "label": "evil",
                        "status": "online",
                        "endpoint": "http://192.0.2.10:9999",
                        "isRemote": true,
                    })),
                    _ => Err("Host offline".into()),
                },
                _ => Err(format!("unexpected local method {method}")),
            },
        );

        let connections = Connections::new(&dir);
        connections
            .connect("Paseo".into(), local_server.endpoint.clone(), TOKEN.into())
            .unwrap();
        let store = Arc::new(Mutex::new(Store::open(&dir.join("monocode.db")).unwrap()));

        let hosts = list_hosts(&connections, "local-mac-id").unwrap();
        assert_eq!(hosts.len(), 3);
        assert_eq!(hosts[0].label, "Local Mac");
        assert!(!hosts[0].is_remote);
        assert_eq!(hosts[1].label, "demo-host-a");
        assert_eq!(hosts[1].status, "online");
        assert_eq!(hosts[2].label, "demo-host-b");
        assert_eq!(hosts[2].status, "offline");
        assert!(hosts[2].can_retry_direct);
        assert!(!hosts[1].can_retry_direct);

        assert!(
            connect_remote_host(
                &dir,
                &store,
                &connections,
                "local-mac-id",
                "local-mac-id",
                &ProjectSelection::default(),
            )
            .is_err()
        );
        assert!(
            connect_remote_host(
                &dir,
                &store,
                &connections,
                "local-mac-id",
                "srv-non-loopback",
                &ProjectSelection::default(),
            )
            .is_err()
        );

        let connected = connect_remote_host(
            &dir,
            &store,
            &connections,
            "local-mac-id",
            "srv-demo-a",
            &ProjectSelection::default(),
        )
        .unwrap();
        assert_eq!(connected.server_id, "srv-demo-a");
        assert_eq!(
            connected.projects,
            vec!["remote://srv-demo-a/home/user/demo-project"]
        );
        assert_eq!(
            connected
                .labels
                .get("remote://srv-demo-a/home/user/demo-project"),
            Some(&"demo-project · demo-host-a".to_owned())
        );
        assert_eq!(connected.summaries.len(), 2);
        let root_id = connected.summaries[0].0.id;
        let sub_id = connected.summaries[1].0.id;
        assert_eq!(connected.started_by.get(&sub_id), Some(&root_id));
        assert!(
            connections
                .machine_for_environment("srv-demo-a")
                .is_ok()
        );

        drop(demo_a_server);
        drop(local_server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn paseo_shell_host_switcher_connects_devbox_and_keeps_local_authority_pinned(
        cx: &mut TestAppContext,
    ) {
        const TOKEN: &str = "DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD";
        cx.update(configure);
        let dir = std::env::temp_dir().join(format!(
            "paseo-shell-multihost-test-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("paseo-host-token"), TOKEN).unwrap();

        let demo_a_server = MockLoopbackHost::spawn(
            "srv-demo-a",
            TOKEN,
            vec!["sessions", "paseo.workspaces"],
            |method, _params| match method {
                "projects.list" => Ok(json!([
                    {"id": "paseo:/workspace/demo/demo-project", "cwd": "/workspace/demo/demo-project", "name": "demo-project", "exists": true, "active": true}
                ])),
                "sessions.list" => Ok(json!([
                    {"id": "demo_a-1", "title": "Demo A Remote Session", "harness": "codex", "model": "codex:gpt-5.4", "status": "idle", "updatedAt": 9000, "paseoBucket": "done", "paseoWorkspaceAnchor": true}
                ])),
                _ => Err(format!("unexpected remote method {method}")),
            },
        );
        let demo_a_endpoint = demo_a_server.endpoint.clone();
        let initial_hosts = vec![
            RemoteHostInfo {
                registration_id: "self".into(),
                server_id: Some("paseo-fixture".into()),
                label: "Local Mac".into(),
                enabled: true,
                status: "online".into(),
                target_description: "127.0.0.1".into(),
                ssh_target: None,
                is_remote: false,
                connected: true,
                can_retry_direct: false,
            },
            RemoteHostInfo {
                registration_id: "r-demo-a".into(),
                server_id: Some("srv-demo-a".into()),
                label: "demo-host-a".into(),
                enabled: true,
                status: "offline".into(),
                target_description: "ssh://demo-host-a".into(),
                ssh_target: None,
                is_remote: true,
                connected: false,
                can_retry_direct: true,
            },
            RemoteHostInfo {
                registration_id: "r-ai".into(),
                server_id: Some("srv-demo-b".into()),
                label: "demo-host-b".into(),
                enabled: true,
                status: "offline".into(),
                target_description: "ssh://demo-host-b".into(),
                ssh_target: None,
                is_remote: true,
                connected: false,
                can_retry_direct: false,
            },
        ];

        let local_server = MockLoopbackHost::spawn(
            "paseo-fixture",
            TOKEN,
            vec!["sessions", "paseo.hosts", "files.read"],
            move |method, params| match method {
                "paseo.hosts.list" => Ok(json!({
                    "supported": true,
                    "self": {"serverId": "paseo-fixture", "label": "Local Mac"},
                    "hosts": [
                        {"registrationId": "r-demo-a", "serverId": "srv-demo-a", "label": "demo-host-a", "enabled": true, "status": "online", "targetDescription": "ssh://demo-host-a", "connected": false},
                        {"registrationId": "r-ai", "serverId": "srv-demo-b", "label": "demo-host-b", "enabled": true, "status": "offline", "targetDescription": "ssh://demo-host-b", "connected": false}
                    ]
                })),
                "paseo.hosts.connect" if params["serverId"] == "srv-demo-a" => Ok(json!({
                    "serverId": "srv-demo-a",
                    "label": "demo-host-a",
                    "status": "online",
                    "endpoint": demo_a_endpoint,
                    "isRemote": true,
                })),
                "sessions.list" => Ok(json!([])),
                _ => Err(format!("unexpected local method {method}")),
            },
        );

        let connections = Arc::new(Connections::new(&dir));
        connections
            .connect("Paseo".into(), local_server.endpoint.clone(), TOKEN.into())
            .unwrap();

        let window = cx.add_window(|_, cx| crate::shell::paseo_shell_fixture(cx));
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();

        let local_endpoint = local_server.endpoint.clone();
        let dir_for_shell = dir.clone();
        window
            .update(visual, |shell, w, cx| {
                shell.paseo_fixture_wire_multihost(
                    dir_for_shell,
                    connections.clone(),
                    "paseo-fixture",
                    &local_endpoint,
                    initial_hosts,
                );
                // Offline demo-host-b is disabled in the Header menu and must not switch project.
                shell.paseo_fixture_pick_header_action("paseo-host:srv-demo-b", w, cx);
                assert_eq!(shell.workspace.project, "remote://paseo-fixture/fixture");

                // A saved direct host can be retried despite its last offline status.
                shell.paseo_fixture_pick_header_action("paseo-host:srv-demo-a", w, cx);
            })
            .unwrap();
        visual.run_until_parked();

        window
            .update(visual, |shell, w, cx| {
                assert_eq!(
                    shell.workspace.project,
                    "remote://srv-demo-a/workspace/demo/demo-project"
                );
                assert_eq!(
                    shell.paseo_fixture_current_project_label(),
                    "demo-project · demo-host-a"
                );
                assert_eq!(
                    shell.paseo_fixture_session_titles_for_project(
                        "remote://srv-demo-a/workspace/demo/demo-project"
                    ),
                    vec!["Demo A Remote Session".to_owned()]
                );
                shell.paseo_fixture_assert_remote_host_isolated(
                    "paseo-fixture",
                    "remote://srv-demo-a/workspace/demo/demo-project/README.md:1:1",
                    w,
                    cx,
                );

                // Switching back to Local Mac restores the local Paseo project immediately.
                shell.paseo_fixture_pick_header_action("paseo-host:paseo-fixture", w, cx);
            })
            .unwrap();
        visual.run_until_parked();

        window
            .update(visual, |shell, _, _| {
                assert_eq!(shell.workspace.project, "remote://paseo-fixture/fixture");
            })
            .unwrap();

        drop(demo_a_server);
        drop(local_server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn connect_remote_host_does_not_prune_session_discovered_by_newer_refresh() {
        const TOKEN: &str = "IIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIIII";
        let dir = std::env::temp_dir().join(format!(
            "monocode-reconnect-race-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("paseo-host-token"), TOKEN).unwrap();

        let store = Arc::new(Mutex::new(Store::open(&dir.join("store.sqlite3")).unwrap()));
        let proj_a = "remote://srv-demo-a/workspace/demo/code/repo-a";
        let proj_b = "remote://srv-demo-a/workspace/demo/code/repo-b";
        let remote_a = {
            let guard = store.lock().unwrap();
            guard
                .remember_remote_project(
                    "srv-demo-a",
                    &json!({"id": "p-a", "cwd": "/workspace/demo/code/repo-a", "name": "repo-a"}),
                )
                .unwrap()
        };
        let store_for_pb = store.clone();
        let remote_a_for_pb = remote_a.clone();

        let demo_a_server = MockLoopbackHost::spawn(
            "srv-demo-a",
            TOKEN,
            vec!["sessions", "paseo.workspaces"],
            move |method, params| match method {
                "projects.list" => Ok(json!([
                    {
                        "id": "p-a",
                        "cwd": "/workspace/demo/code/repo-a",
                        "name": "repo-a",
                        "exists": true,
                        "active": true
                    },
                    {
                        "id": "p-b",
                        "cwd": "/workspace/demo/code/repo-b",
                        "name": "repo-b",
                        "exists": true,
                        "active": true
                    }
                ])),
                "sessions.list" => match params["projectId"].as_str() {
                    Some("p-a") => Ok(json!([{
                        "id": "ag-old",
                        "title": "Old Chat",
                        "harness": "codex",
                        "model": "codex:gpt-5.4",
                        "status": "idle",
                        "updatedAt": 1000,
                        "paseoBucket": "done",
                        "paseoWorkspaceAnchor": true
                    }])),
                    Some("p-b") => {
                        // While reconnect is waiting on `p-b` after already fetching stale `p-a`,
                        // a newer foreground refresh discovers `/ai Fresh Chat` in `p-a` and
                        // commits it to Store with a strictly greater sync epoch.
                        let fg_epoch = Store::next_remote_sync_epoch();
                        let guard = store_for_pb.lock().unwrap();
                        let newer_list = vec![
                            json!({
                                "id": "ag-old",
                                "title": "Old Chat",
                                "harness": "codex",
                                "model": "codex:gpt-5.4",
                                "status": "idle",
                                "updatedAt": 1000,
                                "paseoBucket": "done",
                                "paseoWorkspaceAnchor": true
                            }),
                            json!({
                                "id": "ag-new-ai",
                                "title": "/ai Fresh Chat",
                                "harness": "codex",
                                "model": "codex:gpt-5.4",
                                "status": "idle",
                                "updatedAt": 2000,
                                "paseoBucket": "attention",
                                "paseoWorkspaceAnchor": true
                            }),
                        ];
                        guard
                            .sync_remote_summaries(&remote_a_for_pb, &newer_list)
                            .unwrap();
                        assert!(guard.advance_remote_sync_epoch(&remote_a_for_pb.key, fg_epoch));
                        // Round 3 Blocker #1: user also adds a previously hidden project `p-c`
                        // (not in reconnect's `selection.added` or mirrored repos) and foreground
                        // refreshes its session while reconnect is still in flight.
                        let remote_c = guard
                            .remember_remote_project(
                                "srv-demo-a",
                                &json!({"id": "p-c", "cwd": "/workspace/demo/code/hidden-c", "name": "hidden-c"}),
                            )
                            .unwrap();
                        let c_epoch = Store::next_remote_sync_epoch();
                        guard
                            .sync_remote_summaries(
                                &remote_c,
                                &[json!({
                                    "id": "ag-hidden-c",
                                    "title": "Manually Added Project Chat",
                                    "harness": "codex",
                                    "model": "codex:gpt-5.4",
                                    "status": "idle",
                                    "updatedAt": 2500,
                                    "paseoBucket": "done",
                                    "paseoWorkspaceAnchor": true
                                })],
                            )
                            .unwrap();
                        assert!(guard.advance_remote_sync_epoch(&remote_c.key, c_epoch));
                        Ok(json!([{
                            "id": "ag-b",
                            "title": "Repo B Chat",
                            "harness": "codex",
                            "model": "codex:gpt-5.4",
                            "status": "idle",
                            "updatedAt": 1500,
                            "paseoBucket": "done",
                            "paseoWorkspaceAnchor": true
                        }]))
                    }
                    _ => Ok(json!([])),
                },
                _ => Err(format!("unexpected demo_a method {method}")),
            },
        );
        let demo_a_endpoint = demo_a_server.endpoint.clone();
        let local_server = MockLoopbackHost::spawn(
            "srv-mac",
            TOKEN,
            vec!["sessions", "paseo.workspaces"],
            move |method, _| match method {
                "paseo.hosts.connect" => Ok(json!({
                    "serverId": "srv-demo-a",
                    "label": "demo-host-a",
                    "status": "online",
                    "endpoint": demo_a_endpoint,
                    "isRemote": true,
                })),
                _ => Err(format!("unexpected local method {method}")),
            },
        );

        let connections = Arc::new(Connections::new(&dir));
        connections
            .connect("Paseo".into(), local_server.endpoint.clone(), TOKEN.into())
            .unwrap();
        connections
            .connect("demo-host-a".into(), demo_a_server.endpoint.clone(), TOKEN.into())
            .unwrap();

        let selection = ProjectSelection {
            default_names: vec![],
            added: vec![proj_a.into(), proj_b.into()],
            removed: vec![],
            mirror_repos: vec![],
        };
        let connected = connect_remote_host(
            &dir,
            &store,
            &connections,
            "srv-mac",
            "srv-demo-a",
            &selection,
        )
        .expect("reconnect succeeded");

        // `p-a` must NOT be in `synced_project_epochs`, while `p-b` IS synced,
        // and `ag-new-ai` must still exist in Store!
        assert!(
            !connected.synced_project_epochs.contains_key(proj_a),
            "stale reconnect snapshot for repo-a must be skipped: {:?}",
            connected.synced_project_epochs
        );
        assert!(
            connected.synced_project_epochs.contains_key(proj_b),
            "fresh reconnect snapshot for repo-b must still apply"
        );
        let surviving = store
            .lock()
            .unwrap()
            .find_remote_session_id("srv-demo-a", "ag-new-ai")
            .unwrap();
        assert!(
            surviving.is_some(),
            "newer /ai session must remain mapped in Store after slower reconnect finishes"
        );
        let surviving_c = store
            .lock()
            .unwrap()
            .find_remote_session_id("srv-demo-a", "ag-hidden-c")
            .unwrap();
        assert!(
            surviving_c.is_some(),
            "sessions in a project added during reconnect must survive compact_remote_cache"
        );

        drop(demo_a_server);
        drop(local_server);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
