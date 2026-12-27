//! Paseo host routing for new conversations, per-draft host switching,
//! and the persisted "default host for new chats" preference.
use super::*;
use crate::{
    conversation::{SetDefaultNewChatHost, SwitchDraftHost},
    paseo_host::ConnectedRemoteHost,
};
use monocode_core::store::Store;
use std::time::{Duration, Instant};

pub(super) const PASEO_AGGREGATE_REPO_HOSTS: &str = "paseo_aggregate_repo_hosts";
const AUTO_CONNECT_BACKOFF: Duration = Duration::from_secs(60);

pub(super) fn project_repo_name(project_key: &str) -> Option<String> {
    crate::paseo_host::project_repo_name(project_key)
}

impl Shell {
    fn host_project_candidates(
        &self,
        server_id: &str,
        extra_visible: &[String],
        extra_all: &[String],
    ) -> (Vec<String>, Vec<String>) {
        let selection = crate::paseo_host::ProjectSelection::read(
            self.workspace
                .preferences
                .extra
                .get(crate::paseo_host::PROJECT_SELECTION),
        );
        let prefix = format!("remote://{server_id}/");
        let mut visible: Vec<String> = Vec::new();
        for p in self.workspace.projects.iter().chain(extra_visible.iter()) {
            if p.starts_with(&prefix)
                && !selection.is_removed(p)
                && !visible.iter().any(|existing| existing == p)
            {
                visible.push(p.clone());
            }
        }
        let stored_all: Vec<String> = self
            .workspace
            .preferences
            .extra
            .get("paseo_all_projects")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let mut all: Vec<String> = Vec::new();
        for p in extra_all.iter().chain(stored_all.iter()) {
            if p.starts_with(&prefix)
                && !selection.is_removed(p)
                && !all.iter().any(|existing| existing == p)
            {
                all.push(p.clone());
            }
        }
        (visible, all)
    }

    pub(super) fn resolve_matching_repo_on_host(
        &self,
        server_id: &str,
        source_project: &str,
        extra_visible: &[String],
        extra_all: &[String],
    ) -> Option<String> {
        let repo = project_repo_name(source_project)?;
        let (visible, all) = self.host_project_candidates(server_id, extra_visible, extra_all);
        let search_hidden = self.sidebar_aggregate_hosts_enabled() || visible.is_empty();
        visible
            .iter()
            .chain(search_hidden.then_some(all.iter()).into_iter().flatten())
            .find(|p| {
                project_repo_name(p)
                    .is_some_and(|candidate| candidate.eq_ignore_ascii_case(&repo))
            })
            .cloned()
    }

    pub(super) fn resolve_project_on_host(
        &self,
        server_id: &str,
        preferred_source_project: Option<&str>,
        extra_visible: &[String],
        extra_all: &[String],
    ) -> Option<String> {
        if let Some(source) = preferred_source_project
            && let Some(matched) =
                self.resolve_matching_repo_on_host(server_id, source, extra_visible, extra_all)
        {
            return Some(matched);
        }
        let (visible, all) = self.host_project_candidates(server_id, extra_visible, extra_all);
        if let Some(focused) = visible
            .iter()
            .filter_map(|p| {
                let sid = self.workspace.project_focus.get(p)?;
                let updated = self
                    .session_summaries
                    .get(sid)
                    .map(|s| s.updated_at)
                    .unwrap_or(0);
                Some((updated, p))
            })
            .max_by_key(|(updated, _)| *updated)
            .map(|(_, p)| p.clone())
        {
            return Some(focused);
        }
        visible
            .into_iter()
            .next()
            .or_else(|| all.into_iter().next())
    }

    pub(super) fn host_label_for(&self, server_id: &str) -> String {
        self.paseo_hosts()
            .iter()
            .find(|h| h.server_id.as_deref() == Some(server_id))
            .map(footer_status::host_display_name)
            .unwrap_or_else(|| server_id.to_owned())
    }

    fn cached_host_catalog(
        target_cwd: &str,
    ) -> Option<(Vec<Kind>, HashMap<Kind, Vec<String>>)> {
        monocode_core::catalog::cached_remote_catalog(target_cwd)
    }

    fn validate_choice_against_cached_catalog(
        &self,
        target_cwd: &str,
        mut choice: new_chat_choice::NewChatChoice,
        cx: &App,
    ) -> new_chat_choice::NewChatChoice {
        if let Some((providers, models)) = Self::cached_host_catalog(target_cwd) {
            if !providers.is_empty() && !providers.contains(&choice.kind) {
                choice = self.new_chat_choice(target_cwd, false, cx);
                if !providers.contains(&choice.kind) {
                    choice.kind = if providers.contains(&Kind::Hermes) {
                        Kind::Hermes
                    } else {
                        providers[0]
                    };
                    choice.model = None;
                }
            }
            if let Some(ref model) = choice.model
                && models
                    .get(&choice.kind)
                    .is_some_and(|list| !list.is_empty() && !list.iter().any(|id| id == model))
            {
                choice.model = None;
            }
        }
        choice
    }

    pub(super) fn target_host_chat_choice(
        &self,
        target_cwd: &str,
        cx: &App,
    ) -> new_chat_choice::NewChatChoice {
        let mut choice = self.new_chat_choice(target_cwd, false, cx);
        let source_env =
            monocode_core::remote::parse_remote_path(&self.workspace.project).map(|p| p.environment_id);
        let target_env =
            monocode_core::remote::parse_remote_path(target_cwd).map(|p| p.environment_id);
        let cross_host = source_env != target_env;
        if cross_host && Self::cached_host_catalog(target_cwd).is_none() {
            // Avoid carrying an unverified provider/model from another host when the target
            // host catalog isn't cached yet; NewSessionDefaults::create verifies on the target host.
            let target_project_model = self
                .workspace
                .preferences
                .project_providers
                .get(target_cwd)
                .and_then(|p| p.models.get(choice.kind.id()));
            if target_project_model.is_none() {
                choice.model = None;
            }
            choice.verify_catalog = true;
        }
        self.validate_choice_against_cached_catalog(target_cwd, choice, cx)
    }

    pub(super) fn paseo_remote_project_selection(&self) -> crate::paseo_host::ProjectSelection {
        let mut selection = crate::paseo_host::ProjectSelection::read(
            self.workspace
                .preferences
                .extra
                .get(crate::paseo_host::PROJECT_SELECTION),
        );
        if self.sidebar_aggregate_hosts_enabled() {
            let local_env = self.paseo_local_environment();
            let mut repos: Vec<String> = Vec::new();
            let mut push_repo = |project_key: &str| {
                let Some(repo) = project_repo_name(project_key) else {
                    return;
                };
                if !repos.iter().any(|existing| existing.eq_ignore_ascii_case(&repo)) {
                    repos.push(repo);
                }
            };
            for p in &self.workspace.projects {
                let on_local = local_env.is_none_or(|local| {
                    monocode_core::remote::parse_remote_path(p)
                        .is_some_and(|parsed| parsed.environment_id == local)
                });
                if on_local {
                    push_repo(p);
                }
            }
            if local_env.is_none_or(|local| {
                monocode_core::remote::parse_remote_path(&self.workspace.project)
                    .is_some_and(|parsed| parsed.environment_id == local)
            }) {
                push_repo(&self.workspace.project);
            }
            selection.mirror_repos = repos;
        }
        selection
    }

    pub(super) fn sidebar_aggregate_hosts_enabled(&self) -> bool {
        crate::paseo_host::project_ui(&self.workspace.preferences)
            && self
                .workspace
                .preferences
                .extra
                .get(PASEO_AGGREGATE_REPO_HOSTS)
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
    }

    /// Returns the active project plus any visible sibling projects on *other* Paseo hosts
    /// sharing the same repository basename when cross-host aggregation is enabled and no
    /// specific worktree filter is active.
    pub(super) fn sidebar_scope_projects_for(&self, project: &str) -> Vec<String> {
        let mut projects = vec![project.to_owned()];
        if !self.sidebar_aggregate_hosts_enabled()
            || !project.starts_with("remote://")
            || self.worktree_focus.contains_key(project)
        {
            return projects;
        }
        let Some(base_env) = monocode_core::remote::parse_remote_path(project)
            .map(|p| p.environment_id)
        else {
            return projects;
        };
        let Some(base_repo) = project_repo_name(project) else {
            return projects;
        };
        let mut seen_envs = HashSet::from([base_env]);
        for candidate in &self.workspace.projects {
            if candidate == project || !candidate.starts_with("remote://") {
                continue;
            }
            let Some(other_env) = monocode_core::remote::parse_remote_path(candidate)
                .map(|p| p.environment_id)
            else {
                continue;
            };
            if seen_envs.contains(&other_env) {
                continue;
            }
            if project_repo_name(candidate)
                .is_some_and(|repo| repo.eq_ignore_ascii_case(&base_repo))
                && !projects.iter().any(|existing| existing == candidate)
            {
                seen_envs.insert(other_env);
                projects.push(candidate.clone());
            }
        }
        projects
    }

    pub(super) fn project_in_sidebar_scope(&self, active_project: &str, candidate: &str) -> bool {
        if active_project == candidate {
            return true;
        }
        self.sidebar_scope_projects_for(active_project)
            .iter()
            .any(|p| p == candidate)
    }

    /// Canonical project key owning saved sidebar folders for `project`'s aggregated scope.
    /// Anchors folders on the local host's checkout when present so clicking between local
    /// and Devbox conversations never hides or splits folders.
    pub(super) fn sidebar_groups_owner_for(&self, project: &str) -> String {
        let scope = self.sidebar_scope_projects_for(project);
        if scope.len() > 1
            && let Some(local_env) = self.paseo_local_environment()
            && let Some(local_project) = scope.iter().find(|p| {
                monocode_core::remote::parse_remote_path(p)
                    .is_some_and(|parsed| parsed.environment_id == local_env)
            })
        {
            return local_project.clone();
        }
        project.to_owned()
    }

    /// Subtle host badge shown on remote rows when the current sidebar aggregates multiple hosts.
    /// Local host rows stay untagged so tags never flicker when switching active conversations.
    pub(super) fn aggregated_remote_host_label(&self, session_cwd: &str) -> Option<String> {
        if self.sidebar_scope_projects_for(&self.workspace.project).len() <= 1 {
            return None;
        }
        let env = monocode_core::remote::parse_remote_path(session_cwd)?.environment_id;
        if self.paseo_local_environment() == Some(env.as_str()) {
            return None;
        }
        Some(self.host_label_for(&env))
    }

    pub(super) fn project_is_archived_or_removed(&self, cwd: &str) -> bool {
        self.workspace.archived_projects.iter().any(|p| p == cwd)
            || (crate::paseo_host::project_ui(&self.workspace.preferences)
                && crate::paseo_host::ProjectSelection::read(
                    self.workspace
                        .preferences
                        .extra
                        .get(crate::paseo_host::PROJECT_SELECTION),
                )
                .is_removed(cwd))
    }

    pub(super) fn next_remote_index_epoch(&mut self) -> u64 {
        Store::next_remote_sync_epoch()
    }

    pub(super) fn bump_remote_index_epoch(&mut self, project: &str) -> u64 {
        let epoch = self.next_remote_index_epoch();
        self.remote_project_applied_epoch
            .insert(project.to_owned(), epoch);
        epoch
    }

    /// Silently connects enabled, online remote Paseo hosts in the background without
    /// changing active project/focus or displaying error banners on transient failure.
    /// Also retries hosts whose sidecar proxy connected (`connected == true`) but whose
    /// initial project/session directory import has not succeeded yet.
    pub(super) fn auto_connect_remote_paseo_hosts(&mut self, cx: &mut Context<Self>) {
        if !crate::paseo_host::project_ui(&self.workspace.preferences) {
            return;
        }
        let Some(local_env) = self.paseo_local_environment().map(str::to_owned) else {
            return;
        };
        if self.remote.machine_for_environment(&local_env).is_err() {
            return;
        }
        let now = Instant::now();
        let targets: Vec<String> = self
            .paseo_hosts()
            .into_iter()
            .filter(|h| {
                h.is_remote
                    && footer_status::host_enabled(h)
                    && (h.connected || h.status == "online")
            })
            .filter_map(|h| h.server_id)
            .filter(|id| {
                id != &local_env
                    && (!self.host_is_ready_locally(id) || !self.paseo_imported_hosts.contains(id))
                    && self.paseo_connecting_host.as_deref() != Some(id.as_str())
                    && !self.paseo_auto_connecting.contains(id)
                    && self
                        .paseo_auto_connect_backoff
                        .get(id)
                        .is_none_or(|at| now.saturating_duration_since(*at) >= AUTO_CONNECT_BACKOFF)
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        let selection = self.paseo_remote_project_selection();
        for target_server_id in targets {
            self.paseo_auto_connecting.insert(target_server_id.clone());
            let directory = self.remote_dir.clone();
            let store = self.store.clone();
            let connections = self.remote.clone();
            let local_env = local_env.clone();
            let selection = selection.clone();
            let server_id_for_work = target_server_id.clone();
            let work = cx.background_executor().spawn(async move {
                crate::paseo_host::connect_remote_host(
                    &directory,
                    &store,
                    &connections,
                    &local_env,
                    &server_id_for_work,
                    &selection,
                )
            });
            cx.spawn(async move |this, cx| {
                let result = work.await;
                let _ = this.update(cx, |this, cx| {
                    this.paseo_auto_connecting.remove(&target_server_id);
                    match result {
                        Ok(connected) => {
                            let still_enabled = this.paseo_hosts().iter().any(|h| {
                                h.is_remote
                                    && h.server_id.as_deref() == Some(connected.server_id.as_str())
                                    && footer_status::host_enabled(h)
                            });
                            if !still_enabled {
                                let remote = this.remote.clone();
                                let env_id = connected.server_id;
                                cx.background_executor()
                                    .spawn(async move {
                                        if let Ok(machine) = remote.machine_for_environment(&env_id)
                                        {
                                            let _ = remote.disconnect(&machine.id);
                                        }
                                    })
                                    .detach();
                                return;
                            }
                            this.paseo_auto_connect_backoff.remove(&target_server_id);
                            this.apply_connected_remote_host(connected, cx);
                            this.persist(cx);
                            this.invalidate_chrome(cx);
                            this.refresh_sidebar_structure(cx);
                            cx.notify();
                        }
                        Err(_) => {
                            this.paseo_auto_connect_backoff
                                .insert(target_server_id, Instant::now());
                        }
                    }
                });
            })
            .detach();
        }
    }

    /// Checks already-connected & imported remote Paseo hosts for newly active projects
    /// matching local visible repo basenames (e.g. first `/ai` conversation appearing on
    /// a connected Devbox for a repo that had no conversations at startup).
    pub(super) fn discover_mirrored_remote_projects(&mut self, cx: &mut Context<Self>) {
        if !crate::paseo_host::project_ui(&self.workspace.preferences)
            || !self.sidebar_aggregate_hosts_enabled()
        {
            return;
        }
        let Some(local_env) = self.paseo_local_environment().map(str::to_owned) else {
            return;
        };
        let selection = self.paseo_remote_project_selection();
        if selection.mirror_repos.is_empty() {
            return;
        }
        let already_visible: HashSet<String> = self.workspace.projects.iter().cloned().collect();
        let hosts: Vec<(String, String, Vec<String>)> = self
            .paseo_hosts()
            .into_iter()
            .filter(|h| h.is_remote && footer_status::host_enabled(h))
            .filter_map(|h| {
                let server_id = h.server_id?;
                if server_id == local_env
                    || !self.host_is_ready_locally(&server_id)
                    || !self.paseo_imported_hosts.contains(&server_id)
                    || self.paseo_connecting_host.as_deref() == Some(server_id.as_str())
                    || self.paseo_auto_connecting.contains(&server_id)
                    || self.paseo_mirror_discovering.contains(&server_id)
                {
                    return None;
                }
                let prefix = format!("remote://{server_id}/");
                // Only count currently visible projects on this host; exact archived
                // paths in `selection.removed` are skipped inside
                // `paseo_host::discover_mirrored_remote_projects` so archiving `/old/repo`
                // never blocks discovering a newly active `/new/repo`.
                let existing_repos: Vec<String> = self
                    .workspace
                    .projects
                    .iter()
                    .filter(|p| p.starts_with(&prefix))
                    .filter_map(|p| project_repo_name(p))
                    .collect();
                let missing: Vec<String> = selection
                    .mirror_repos
                    .iter()
                    .filter(|wanted| {
                        !existing_repos
                            .iter()
                            .any(|have| have.eq_ignore_ascii_case(wanted))
                    })
                    .cloned()
                    .collect();
                if missing.is_empty() {
                    return None;
                }
                Some((server_id, h.label, missing))
            })
            .collect();

        for (target_server_id, host_label, missing_repos) in hosts {
            self.paseo_mirror_discovering
                .insert(target_server_id.clone());
            let directory = self.remote_dir.clone();
            let store = self.store.clone();
            let connections = self.remote.clone();
            let selection = selection.clone();
            let already_visible = already_visible.clone();
            let server_id_for_work = target_server_id.clone();
            let work = cx.background_executor().spawn(async move {
                crate::paseo_host::discover_mirrored_remote_projects(
                    &directory,
                    &store,
                    &connections,
                    &server_id_for_work,
                    &host_label,
                    &selection,
                    &already_visible,
                    &missing_repos,
                )
            });
            cx.spawn(async move |this, cx| {
                let result = work.await;
                let _ = this.update(cx, |this, cx| {
                    this.paseo_mirror_discovering.remove(&target_server_id);
                    let Ok(Some(discovered)) = result else {
                        return;
                    };
                    let still_ready = this.paseo_hosts().iter().any(|h| {
                        h.is_remote
                            && h.server_id.as_deref() == Some(discovered.server_id.as_str())
                            && footer_status::host_enabled(h)
                    }) && this.host_is_ready_locally(&discovered.server_id);
                    if !still_ready {
                        return;
                    }
                    this.apply_connected_remote_host(discovered, cx);
                    this.persist(cx);
                    this.invalidate_chrome(cx);
                    this.refresh_sidebar_structure(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub(super) fn apply_connected_remote_host(
        &mut self,
        connected: ConnectedRemoteHost,
        cx: &mut Context<Self>,
    ) -> (String, Vec<String>, Vec<String>) {
        let mut hosts = self.paseo_hosts();
        for h in &mut hosts {
            if h.server_id.as_deref() == Some(connected.server_id.as_str()) {
                h.connected = true;
                h.status = "online".into();
                if !connected.label.is_empty() {
                    h.label = connected.label.clone();
                }
            }
        }
        self.workspace.preferences.extra.insert(
            crate::paseo_host::PASEO_HOSTS.into(),
            serde_json::to_value(&hosts).unwrap_or_default(),
        );

        let mut all: Vec<String> = self
            .workspace
            .preferences
            .extra
            .get("paseo_all_projects")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        for key in &connected.all_projects {
            if !all.iter().any(|existing| existing == key) {
                all.push(key.clone());
            }
        }
        self.workspace
            .preferences
            .extra
            .insert("paseo_all_projects".into(), serde_json::json!(all));

        for (key, label) in connected.labels {
            self.workspace
                .project_appearance
                .entry(key)
                .or_insert_with(|| monocode_core::project_appearance::ProjectAppearance {
                    name: label,
                    ..Default::default()
                });
        }
        for (key, path) in connected.icons {
            self.workspace
                .project_appearance
                .entry(key)
                .or_default()
                .logo = Some(path);
        }

        let previous: HashMap<i64, Option<String>> = connected
            .presentation
            .keys()
            .map(|id| {
                (
                    *id,
                    self.remote_details
                        .get(id)
                        .and_then(|d| d["bucket"].as_str())
                        .map(str::to_owned),
                )
            })
            .collect();
        self.paseo_imported_hosts.insert(connected.server_id.clone());
        self.unsupported_folder_sync_hosts
            .remove(&connected.server_id);
        let current_selection = crate::paseo_host::ProjectSelection::read(
            self.workspace
                .preferences
                .extra
                .get(crate::paseo_host::PROJECT_SELECTION),
        );
        let accepted_projects: Vec<String> = connected
            .projects
            .into_iter()
            .filter(|p| !current_selection.is_removed(p))
            .collect();
        let fresh_projects: HashSet<&str> = accepted_projects
            .iter()
            .filter(|p| {
                connected.synced_project_epochs.get(*p).is_some_and(|&epoch| {
                    epoch
                        > self
                            .remote_project_applied_epoch
                            .get(*p)
                            .copied()
                            .unwrap_or(0)
                })
            })
            .map(String::as_str)
            .collect();
        let summary_ids: HashSet<i64> = connected
            .summaries
            .iter()
            .filter(|(summary, _, _, _)| fresh_projects.contains(summary.cwd.as_str()))
            .map(|(summary, _, _, _)| summary.id)
            .collect();
        // Union Store-retained IDs (which include local unsent drafts & in-flight outbox items)
        // with incoming summary IDs so reconnect never misclassifies local drafts as deleted.
        let mut retained = connected.retained;
        retained.extend(summary_ids.iter().copied());
        let removed: Vec<i64> = self
            .order
            .iter()
            .copied()
            .filter(|id| {
                self.session_summaries.get(id).is_some_and(|s| {
                    fresh_projects.contains(s.cwd.as_str())
                        && !retained.contains(id)
                        && (s.has_messages || s.provider_id.is_some())
                })
            })
            .collect();
        for id in removed {
            self.remote_marks.remove(&id);
            self.busy_sessions.remove(&id);
            self.started_by.remove(&id);
            self.order.retain(|existing| *existing != id);
            if let Some(view) = self.sessions.get(&id) {
                view.update(cx, |view, cx| {
                    view.remote_connection_error("This conversation was deleted on the host.", cx)
                });
            }
            self.refresh_session_mark(id, cx);
            if self.workspace.tab_of(id).is_none() {
                self.session_summaries.remove(&id);
                self.sessions.remove(&id);
            }
        }
        self.remote_details.extend(
            connected
                .presentation
                .into_iter()
                .filter(|(id, _)| summary_ids.contains(id)),
        );
        let mut fresh_remote_folders: HashMap<
            String,
            HashMap<i64, (String, u64, Option<monocode_core::session_groups::RemoteFolder>)>,
        > = HashMap::new();
        let mut connected_remote_folders = connected.remote_folders;
        for (summary, running, waiting, draft) in connected.summaries {
            if !fresh_projects.contains(summary.cwd.as_str()) {
                continue;
            }
            let id = summary.id;
            let summary_cwd = summary.cwd.clone();
            if let Some(folder_entry) = connected_remote_folders.remove(&id) {
                fresh_remote_folders
                    .entry(summary_cwd)
                    .or_default()
                    .insert(id, folder_entry);
            }
            self.started_by.remove(&id);
            if let Some(parent) = connected.started_by.get(&id) {
                self.started_by.insert(id, *parent);
            }
            if draft {
                self.draft_sessions.insert(id);
            } else {
                self.draft_sessions.remove(&id);
            }
            if !self.order.contains(&id) {
                self.order.push(id);
            }
            if let Some(view) = self.sessions.get(&id) {
                view.update(cx, |view, cx| {
                    if !view.busy {
                        if remote_sessions::session_summary_changed(&view.summary, &summary) {
                            view.summary = summary.clone();
                            cx.notify();
                        }
                    } else if view.summary.title != summary.title {
                        view.summary.title = summary.title.clone();
                        cx.emit(crate::conversation::SessionChanged);
                        cx.notify();
                    }
                });
            }
            self.session_summaries.insert(id, summary);
            let before = previous.get(&id).and_then(|b| b.as_deref());
            self.apply_remote_row(id, before, running, waiting, cx);
        }

        for p in &accepted_projects {
            if fresh_projects.contains(p.as_str()) {
                self.remote_revisions.remove(p);
                if let Some(&epoch) = connected.synced_project_epochs.get(p) {
                    self.remote_project_applied_epoch.insert(p.clone(), epoch);
                }
            }
            self.add_paseo_project(p, cx);
        }
        for (project_key, folders) in fresh_remote_folders {
            self.reconcile_remote_folders_for_project(&project_key, folders, cx);
        }
        cx.set_global(self.workspace.preferences.clone());
        (
            connected.server_id,
            accepted_projects,
            connected.all_projects,
        )
    }

    pub(super) fn set_default_new_chat_host(
        &mut self,
        server_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let normalized = server_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if self.workspace.preferences.default_new_chat_host == normalized {
            return;
        }
        self.workspace.preferences.default_new_chat_host = normalized;
        cx.set_global(self.workspace.preferences.clone());
        self.persist(cx);
        self.invalidate_chrome(cx);
        cx.notify();
    }

    pub(super) fn handle_set_default_new_chat_host(
        &mut self,
        event: &SetDefaultNewChatHost,
        cx: &mut Context<Self>,
    ) {
        self.set_default_new_chat_host(event.0.clone(), cx);
    }

    pub(super) fn effective_new_chat_host(&self) -> Option<String> {
        if !crate::paseo_host::project_ui(&self.workspace.preferences) {
            return None;
        }
        let target = self
            .workspace
            .preferences
            .default_new_chat_host
            .as_deref()
            .filter(|s| !s.is_empty())?;
        let hosts = self.paseo_hosts();
        let host = hosts.iter().find(|h| h.server_id.as_deref() == Some(target))?;
        let selectable = !host.is_remote
            || (footer_status::host_enabled(host)
                && (host.connected || host.status == "online" || host.can_retry_direct));
        selectable.then(|| target.to_owned())
    }

    /// Returns true when `server_id` is a known remote Paseo host whose sidecar proxy
    /// or Rust connection record is missing/disconnected and must be (re)connected first.
    pub(super) fn remote_host_needs_reconnect(&self, server_id: &str) -> bool {
        if self.paseo_local_environment() == Some(server_id) {
            return false;
        }
        self.paseo_hosts().iter().any(|h| {
            h.is_remote
                && h.server_id.as_deref() == Some(server_id)
                && (!h.connected || self.remote.machine_for_environment(server_id).is_err())
        })
    }

    /// Requires both a Rust connection record AND an active sidecar proxy (`connected == true`)
    /// for remote hosts so a disabled-then-re-enabled host always re-establishes its proxy.
    pub(super) fn host_is_ready_locally(&self, server_id: &str) -> bool {
        if self.paseo_local_environment() == Some(server_id) {
            return true;
        }
        !self.remote_host_needs_reconnect(server_id)
            && self.remote.machine_for_environment(server_id).is_ok()
    }

    pub(super) fn new_chat_host_menu_items(&self) -> Vec<MenuItem> {
        let hosts = self.paseo_hosts();
        let default_host = self
            .workspace
            .preferences
            .default_new_chat_host
            .as_deref()
            .filter(|s| !s.is_empty());
        let mut items = Vec::with_capacity(hosts.len() * 2 + 5);
        items.push(MenuItem::Header(crate::i18n::t("New chat on host").into()));
        for host in &hosts {
            let is_default = host
                .server_id
                .as_deref()
                .is_some_and(|id| default_host == Some(id));
            let (status_label, dot_color, selectable, _) =
                footer_status::host_visual(host, self.paseo_connecting_host.as_deref());
            let value = if is_default {
                format!("{status_label} · {}", crate::i18n::t("Default"))
            } else {
                status_label
            };
            let action_id = match &host.server_id {
                Some(id) => format!("new-chat-host:{id}"),
                None => format!("new-chat-host-unready:{}", host.registration_id),
            };
            items.push(
                MenuAction::new(action_id, footer_status::host_display_name(host))
                    .icon(if host.is_remote {
                        "globe"
                    } else {
                        "circle-dot"
                    })
                    .icon_color(dot_color)
                    .value(value)
                    .disabled(!selectable || self.paseo_connecting_host.is_some())
                    .into(),
            );
        }
        items.push(MenuItem::Separator);
        items.push(MenuItem::Header(
            crate::i18n::t("Default for new chats").into(),
        ));
        items.push(
            MenuAction::new(
                "default-new-chat-host:follow",
                crate::i18n::t("Follow current project"),
            )
            .checked(default_host.is_none())
            .into(),
        );
        for host in &hosts {
            if !footer_status::host_enabled(host) {
                continue;
            }
            let Some(server_id) = host.server_id.as_deref() else {
                continue;
            };
            items.push(
                MenuAction::new(
                    format!("default-new-chat-host:{server_id}"),
                    footer_status::host_display_name(host),
                )
                .icon(if host.is_remote {
                    "globe"
                } else {
                    "circle-dot"
                })
                .checked(default_host == Some(server_id))
                .into(),
            );
        }
        items
    }

    pub(super) fn run_new_chat_host_menu(&mut self, action: &str, cx: &mut Context<Self>) {
        if action == "default-new-chat-host:follow" {
            self.set_default_new_chat_host(None, cx);
        } else if let Some(server_id) = action.strip_prefix("default-new-chat-host:") {
            self.set_default_new_chat_host(Some(server_id.to_owned()), cx);
        } else if let Some(server_id) = action.strip_prefix("new-chat-host:") {
            self.new_chat_on_host(server_id.to_owned(), cx);
        }
    }

    pub(super) fn new_chat_on_host(&mut self, target_server_id: String, cx: &mut Context<Self>) {
        let source_project = self.workspace.project.clone();
        if self.host_is_ready_locally(&target_server_id) {
            if let Some(target_cwd) = self.resolve_project_on_host(
                &target_server_id,
                Some(&source_project),
                &[],
                &[],
            ) {
                self.add_paseo_project(&target_cwd, cx);
                let choice = self.target_host_chat_choice(&target_cwd, cx);
                self.create_session_in_project(target_cwd, choice, false, None, true, cx);
                return;
            }
            if self.paseo_local_environment() == Some(target_server_id.as_str()) {
                self.error = Some(
                    crate::i18n::t("No active projects on {host}")
                        .replace("{host}", &self.host_label_for(&target_server_id)),
                );
                cx.notify();
                return;
            }
        }
        let Some(local_env) = self.paseo_local_environment().map(str::to_owned) else {
            return;
        };
        if target_server_id == local_env {
            return;
        }
        if self.paseo_connecting_host.is_some() {
            return;
        }
        self.host_route_revision += 1;
        let revision = (self.navigation_revision, self.host_route_revision);
        self.paseo_connecting_host = Some(target_server_id.clone());
        self.error = None;
        self.invalidate_chrome(cx);
        cx.notify();

        self.paseo_auto_connect_backoff.remove(&target_server_id);
        let directory = self.remote_dir.clone();
        let store = self.store.clone();
        let connections = self.remote.clone();
        let selection = self.paseo_remote_project_selection();
        let work = cx.background_executor().spawn(async move {
            crate::paseo_host::connect_remote_host(
                &directory,
                &store,
                &connections,
                &local_env,
                &target_server_id,
                &selection,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.paseo_connecting_host = None;
                match result {
                    Ok(connected) => {
                        let (server_id, projects, all_projects) =
                            this.apply_connected_remote_host(connected, cx);
                        if (this.navigation_revision, this.host_route_revision) == revision {
                            if let Some(target_cwd) = this.resolve_project_on_host(
                                &server_id,
                                Some(&source_project),
                                &projects,
                                &all_projects,
                            ) {
                                this.add_paseo_project(&target_cwd, cx);
                                let choice = this.target_host_chat_choice(&target_cwd, cx);
                                this.create_session_in_project(
                                    target_cwd, choice, false, None, true, cx,
                                );
                            } else {
                                this.error = Some(
                                    crate::i18n::t("No active projects on {host}")
                                        .replace("{host}", &this.host_label_for(&server_id)),
                                );
                            }
                        }
                        this.persist(cx);
                        this.invalidate_chrome(cx);
                        this.refresh_sidebar_structure(cx);
                        cx.notify();
                    }
                    Err(error) => {
                        this.error = Some(error);
                        this.refresh_paseo_hosts(cx);
                        this.invalidate_chrome(cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn resolve_draft_target_cwd(
        &mut self,
        source_id: i64,
        server_id: &str,
        source_cwd: &str,
        extra_visible: &[String],
        extra_all: &[String],
        cx: &App,
    ) -> Option<(String, bool)> {
        if let Some(matched) =
            self.resolve_matching_repo_on_host(server_id, source_cwd, extra_visible, extra_all)
        {
            return Some((matched, true));
        }
        let has_content = self.sessions.get(&source_id).is_some_and(|view| {
            let payload = view.read(cx).draft_transfer_payload(cx);
            !payload.text.trim().is_empty()
                || !payload.attachments.is_empty()
                || payload.fork_context.is_some()
        });
        if has_content {
            let repo = project_repo_name(source_cwd)
                .unwrap_or_else(|| self.project_label(source_cwd));
            let host = self.host_label_for(server_id);
            self.error = Some(
                crate::i18n::t("No matching repository “{repo}” on {host}")
                    .replace("{repo}", &repo)
                    .replace("{host}", &host),
            );
            None
        } else {
            self.resolve_project_on_host(server_id, Some(source_cwd), extra_visible, extra_all)
                .map(|cwd| (cwd, false))
        }
    }

    pub(super) fn switch_draft_host(&mut self, req: SwitchDraftHost, cx: &mut Context<Self>) {
        if self.deleting.contains(&req.source_id)
            || self.switching_draft_host == Some(req.source_id)
            || self.fan_out_sources.contains_key(&req.source_id)
        {
            return;
        }
        let Some(source_view) = self.sessions.get(&req.source_id).cloned() else {
            return;
        };
        let (can_switch, source_cwd) = {
            let view = source_view.read(cx);
            (view.can_switch_draft_host(cx), view.summary.cwd.clone())
        };
        if !can_switch {
            return;
        }
        if monocode_core::remote::parse_remote_path(&source_cwd)
            .is_some_and(|p| p.environment_id == req.server_id)
        {
            return;
        }
        if self.host_is_ready_locally(&req.server_id) {
            if let Some((target_cwd, matched_repo)) = self.resolve_draft_target_cwd(
                req.source_id,
                &req.server_id,
                &source_cwd,
                &[],
                &[],
                cx,
            ) {
                self.host_route_revision += 1;
                let revision = (self.navigation_revision, self.host_route_revision);
                self.finish_switch_draft_host(
                    req.source_id,
                    req.server_id,
                    source_cwd,
                    target_cwd,
                    matched_repo,
                    revision,
                    true,
                    cx,
                );
            } else {
                cx.notify();
            }
            return;
        }
        let Some(local_env) = self.paseo_local_environment().map(str::to_owned) else {
            return;
        };
        if req.server_id == local_env || self.paseo_connecting_host.is_some() {
            return;
        }
        self.host_route_revision += 1;
        let revision = (self.navigation_revision, self.host_route_revision);
        self.paseo_connecting_host = Some(req.server_id.clone());
        self.error = None;
        self.invalidate_chrome(cx);
        cx.notify();

        self.paseo_auto_connect_backoff.remove(&req.server_id);
        let directory = self.remote_dir.clone();
        let store = self.store.clone();
        let connections = self.remote.clone();
        let target_server_id = req.server_id;
        let source_id = req.source_id;
        let selection = self.paseo_remote_project_selection();
        let work = cx.background_executor().spawn(async move {
            crate::paseo_host::connect_remote_host(
                &directory,
                &store,
                &connections,
                &local_env,
                &target_server_id,
                &selection,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.paseo_connecting_host = None;
                match result {
                    Ok(connected) => {
                        let (server_id, projects, all_projects) =
                            this.apply_connected_remote_host(connected, cx);
                        if (this.navigation_revision, this.host_route_revision) == revision
                            && let Some((target_cwd, matched_repo)) = this
                                .resolve_draft_target_cwd(
                                    source_id,
                                    &server_id,
                                    &source_cwd,
                                    &projects,
                                    &all_projects,
                                    cx,
                                )
                        {
                            this.finish_switch_draft_host(
                                source_id,
                                server_id,
                                source_cwd,
                                target_cwd,
                                matched_repo,
                                revision,
                                true,
                                cx,
                            );
                        }
                        this.persist(cx);
                        this.invalidate_chrome(cx);
                        this.refresh_sidebar_structure(cx);
                        cx.notify();
                    }
                    Err(error) => {
                        this.error = Some(error);
                        this.refresh_paseo_hosts(cx);
                        this.invalidate_chrome(cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_switch_draft_host(
        &mut self,
        source_id: i64,
        target_server_id: String,
        source_cwd: String,
        target_cwd: String,
        matched_repo: bool,
        revision: (u64, u64),
        retry_allowed: bool,
        cx: &mut Context<Self>,
    ) {
        if (self.navigation_revision, self.host_route_revision) != revision
            || self.workspace.active != Some(source_id)
            || self.deleting.contains(&source_id)
            || self.switching_draft_host == Some(source_id)
            || self.fan_out_sources.contains_key(&source_id)
        {
            return;
        }
        let Some(source_view) = self.sessions.get(&source_id).cloned() else {
            return;
        };
        if !source_view.read(cx).can_switch_draft_host(cx) {
            return;
        }
        let payload = source_view.read(cx).draft_transfer_payload(cx);
        let choice = self.validate_choice_against_cached_catalog(
            &target_cwd,
            new_chat_choice::NewChatChoice {
                kind: payload.provider,
                model: payload.model.clone(),
                verify_catalog: false,
            },
            cx,
        );
        let mut fallback_choice = self.target_host_chat_choice(&target_cwd, cx);
        fallback_choice.verify_catalog = true;
        let defaults = self
            .event_session_defaults(choice.kind, choice.model.clone(), &target_cwd, cx)
            .unwrap_or_else(|_| {
                session_loading::NewSessionDefaults::read(
                    fallback_choice.clone(),
                    &target_cwd,
                    &self.workspace.preferences,
                    cx,
                )
            });
        let fallback_defaults = session_loading::NewSessionDefaults::read(
            fallback_choice,
            &target_cwd,
            &self.workspace.preferences,
            cx,
        );
        self.switching_draft_host = Some(source_id);
        let store = self.store.clone();
        let attachments = payload.attachments.clone();
        let create_cwd = target_cwd.clone();
        let chosen_kind = choice.kind;
        let chosen_model = choice.model;
        let check_remote_catalog =
            Self::cached_host_catalog(&target_cwd).is_none()
                && monocode_core::remote::parse_remote_path(&target_cwd).is_some();
        let work = cx.background_executor().spawn(async move {
            let effective_defaults = if check_remote_catalog {
                match monocode_core::catalog::remote_catalog(&create_cwd) {
                    Ok(catalog) => {
                        let provider_ok = catalog.providers.is_empty()
                            || catalog.providers.contains(&chosen_kind);
                        let model_ok = chosen_model.as_deref().is_none_or(|m| {
                            catalog.models.get(&chosen_kind).is_none_or(|list| {
                                list.is_empty() || list.iter().any(|entry| entry.id == m)
                            })
                        });
                        if provider_ok && model_ok {
                            defaults
                        } else {
                            fallback_defaults
                        }
                    }
                    Err(_) => defaults,
                }
            } else {
                defaults
            };
            let (summary, settings) =
                effective_defaults.create(&*locked(&store)?, &create_cwd, None)?;
            let id = summary.id;
            match fan_out::copy_session_attachments(&store, id, &attachments) {
                Ok(copied) => Ok::<_, String>((summary, settings, copied)),
                Err(error) => {
                    let _ = Store::delete_shared(&store, id);
                    Err(error)
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.switching_draft_host == Some(source_id) {
                    this.switching_draft_host = None;
                }
                match result {
                    Ok((summary, settings, copied_attachments)) => {
                        let new_id = summary.id;
                        let still_valid = (this.navigation_revision, this.host_route_revision)
                            == revision
                            && !this.project_is_archived_or_removed(&target_cwd)
                            && this.workspace.active == Some(source_id)
                            && !this.deleting.contains(&source_id)
                            && !this.fan_out_sources.contains_key(&source_id)
                            && this
                                .sessions
                                .get(&source_id)
                                .is_some_and(|v| v.read(cx).can_switch_draft_host(cx));
                        if !still_valid {
                            let store = this.store.clone();
                            cx.background_executor()
                                .spawn(async move {
                                    let _ = Store::delete_shared(&store, new_id);
                                })
                                .detach();
                            return;
                        }
                        let live = this.sessions[&source_id]
                            .read(cx)
                            .draft_transfer_payload(cx);
                        let live_has_content = !live.text.trim().is_empty()
                            || !live.attachments.is_empty()
                            || live.fork_context.is_some();
                        if !matched_repo && live_has_content {
                            let store = this.store.clone();
                            cx.background_executor()
                                .spawn(async move {
                                    let _ = Store::delete_shared(&store, new_id);
                                })
                                .detach();
                            let repo = project_repo_name(&source_cwd)
                                .unwrap_or_else(|| this.project_label(&source_cwd));
                            let host = this.host_label_for(&target_server_id);
                            this.error = Some(
                                crate::i18n::t("No matching repository “{repo}” on {host}")
                                    .replace("{repo}", &repo)
                                    .replace("{host}", &host),
                            );
                            cx.notify();
                            return;
                        }
                        if live.attachments != payload.attachments {
                            let store = this.store.clone();
                            cx.background_executor()
                                .spawn(async move {
                                    let _ = Store::delete_shared(&store, new_id);
                                })
                                .detach();
                            if retry_allowed {
                                this.finish_switch_draft_host(
                                    source_id,
                                    target_server_id,
                                    source_cwd,
                                    target_cwd,
                                    matched_repo,
                                    revision,
                                    false,
                                    cx,
                                );
                            } else {
                                this.error = Some(crate::i18n::t(
                                    "Draft changed while switching hosts; try again.",
                                ));
                                cx.notify();
                            }
                            return;
                        }
                        this.add_paseo_project(&target_cwd, cx);
                        let new_view = this.register_event_session(summary, settings, cx);
                        new_view.update(cx, |view, cx| {
                            view.apply_draft_transfer(live, copied_attachments, cx);
                        });
                        if let Some(tab) = this.workspace.tab_of(source_id) {
                            this.workspace.swap_session(source_id, new_id);
                            if let Some(next) = this.workspace.tab_of(new_id) {
                                this.replace_title_tab_key(tab, next);
                            }
                            this.workspace
                                .tab_workspaces
                                .insert(new_id, target_cwd.clone());
                        }
                        this.workspace.project = target_cwd.clone();
                        this.activate_session(new_id, window, cx);
                        this.discard_draft_session(source_id, cx);
                        this.invalidate_chrome(cx);
                        this.refresh_sidebar_structure(cx);
                        cx.notify();
                    }
                    Err(error) => {
                        this.error = Some(error);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paseo_host::RemoteHostInfo;

    fn sample_hosts() -> Vec<RemoteHostInfo> {
        vec![
            RemoteHostInfo {
                registration_id: "self".into(),
                server_id: Some("srv-mac".into()),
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
                registration_id: "demo-host-b".into(),
                server_id: Some("srv-demo".into()),
                label: "demo-host-b".into(),
                enabled: true,
                status: "online".into(),
                target_description: "10.0.0.2".into(),
                ssh_target: None,
                is_remote: true,
                connected: true,
                can_retry_direct: true,
            },
        ]
    }

    #[gpui::test]
    fn default_new_chat_host_routes_new_chat_to_matching_repo(cx: &mut gpui::TestAppContext) {
        let (window, _, _) = crate::shell::tests::window(cx);
        let mac_project = "remote://srv-mac/Users/demo/work/code/demo-project";
        let devbox_other = "remote://srv-demo/workspace/demo/work/other";
        let devbox_scope = "remote://srv-demo/workspace/demo/work/code/demo-project";
        window
            .update(cx, |shell, _, cx| {
                cx.set_reduce_motion(true);
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({}),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(sample_hosts()).unwrap(),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_all_projects".into(),
                    serde_json::json!([mac_project, devbox_other, devbox_scope]),
                );
                shell.workspace.projects = vec![
                    mac_project.into(),
                    devbox_other.into(),
                    devbox_scope.into(),
                ];
                shell.workspace.project = mac_project.into();

                let resolved = shell.resolve_project_on_host(
                    "srv-demo",
                    Some(mac_project),
                    &[],
                    &[],
                );
                assert_eq!(resolved.as_deref(), Some(devbox_scope));

                shell.set_default_new_chat_host(Some("srv-demo".into()), cx);
                assert_eq!(
                    shell.effective_new_chat_host().as_deref(),
                    Some("srv-demo")
                );
                assert_eq!(
                    cx.global::<crate::settings::Preferences>()
                        .default_new_chat_host
                        .as_deref(),
                    Some("srv-demo")
                );

                // Disconnected remote host is NOT treated as ready locally.
                let mut disconnected = sample_hosts();
                disconnected[1].connected = false;
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(disconnected).unwrap(),
                );
                assert!(!shell.host_is_ready_locally("srv-demo"));

                // Clear default -> falls back to following current project.
                shell.set_default_new_chat_host(None, cx);
                assert_eq!(shell.effective_new_chat_host(), None);
            })
            .unwrap();
    }

    #[gpui::test]
    fn non_empty_draft_refuses_host_switch_without_matching_repo(cx: &mut gpui::TestAppContext) {
        let (window, _, _) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, window, cx| {
                cx.set_reduce_motion(true);
                let (mac_only, devbox_other) = {
                    let store = locked(&shell.store).unwrap();
                    let mac = store
                        .remember_remote_project(
                            "srv-mac",
                            &serde_json::json!({"id": "p-mac", "cwd": "/Users/demo/work/repo-a"}),
                        )
                        .unwrap();
                    let devbox = store
                        .remember_remote_project(
                            "srv-demo",
                            &serde_json::json!({"id": "p-devbox", "cwd": "/workspace/demo/work/repo-b"}),
                        )
                        .unwrap();
                    (mac.key, devbox.key)
                };
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({}),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(sample_hosts()).unwrap(),
                );
                shell.workspace.projects = vec![mac_only.clone(), devbox_other.clone()];
                shell.workspace.project = mac_only.clone();
                cx.set_global(shell.workspace.preferences.clone());
                let draft = locked(&shell.store)
                    .unwrap()
                    .create("codex", &mac_only)
                    .unwrap();
                let draft_id = draft.id;
                shell.add(draft, cx);
                shell.activate_session(draft_id, window, cx);
                shell.sessions[&draft_id].update(cx, |v, cx| {
                    v.input
                        .update(cx, |input, cx| input.set_text("Repo A specific prompt".into(), cx));
                });

                let resolved = shell.resolve_draft_target_cwd(
                    draft_id,
                    "srv-demo",
                    &mac_only,
                    &[],
                    &[],
                    cx,
                );
                assert!(resolved.is_none());
                assert!(shell.error.as_deref().is_some_and(|e| e.contains("repo-a")));

                // Empty draft CAN switch to the target host's available project.
                shell.error = None;
                shell.sessions[&draft_id].update(cx, |v, cx| {
                    v.input
                        .update(cx, |input, cx| input.set_text(String::new(), cx));
                });
                let resolved_empty = shell.resolve_draft_target_cwd(
                    draft_id,
                    "srv-demo",
                    &mac_only,
                    &[],
                    &[],
                    cx,
                );
                assert_eq!(resolved_empty, Some((devbox_other.clone(), false)));

                // Repeat switch click while already connecting must NOT bump route revision.
                shell.paseo_connecting_host = Some("srv-demo".into());
                let before_rev = (shell.navigation_revision, shell.host_route_revision);
                let mut disconnected = sample_hosts();
                disconnected[1].connected = false;
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(disconnected).unwrap(),
                );
                shell.switch_draft_host(
                    SwitchDraftHost {
                        source_id: draft_id,
                        server_id: "srv-demo".into(),
                    },
                    cx,
                );
                assert_eq!(
                    (shell.navigation_revision, shell.host_route_revision),
                    before_rev
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn target_host_choice_does_not_leak_source_project_model(cx: &mut gpui::TestAppContext) {
        let (window, _, _) = crate::shell::tests::window(cx);
        let mac_project = "remote://srv-mac/Users/demo/work/demo-project";
        let devbox_project = "remote://srv-demo/workspace/demo/work/demo-project";
        window
            .update(cx, |shell, _, cx| {
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({}),
                );
                shell.workspace.project = mac_project.into();
                let mac_defaults = shell
                    .workspace
                    .preferences
                    .project_providers
                    .entry(mac_project.into())
                    .or_default();
                mac_defaults.provider = Some("claude".into());
                mac_defaults
                    .models
                    .insert("claude".into(), "mac-only-opus".into());
                shell.workspace.preferences.recent_models = vec![crate::settings::ModelChoice {
                    provider: "claude".into(),
                    model: Some("mac-only-opus".into()),
                }];
                let choice = shell.target_host_chat_choice(devbox_project, cx);
                assert_ne!(choice.model.as_deref(), Some("mac-only-opus"));
                assert!(choice.verify_catalog);
            })
            .unwrap();
    }

    #[gpui::test]
    fn finish_switch_draft_host_preserves_text_and_copies_attachments(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, first, _) = crate::shell::tests::window(cx);
        let temp_dir = std::env::temp_dir().join(format!(
            "monocode-draft-host-switch-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let src_attachment = temp_dir.join("notes.txt");
        std::fs::write(&src_attachment, "hello devbox").unwrap();

        let (draft_id, devbox_project) = window
            .update(cx, |shell, window, cx| {
                cx.set_reduce_motion(true);
                let disk_store = Store::open(&temp_dir.join("monocode.db")).unwrap();
                shell.store = Arc::new(Mutex::new(disk_store));
                let (mac_project, devbox_project) = {
                    let store = locked(&shell.store).unwrap();
                    let mac = store
                        .remember_remote_project(
                            "srv-mac",
                            &serde_json::json!({"id": "p-mac", "cwd": "/Users/demo/work/demo-project"}),
                        )
                        .unwrap();
                    let devbox = store
                        .remember_remote_project(
                            "srv-demo",
                            &serde_json::json!({"id": "p-devbox", "cwd": "/workspace/demo/work/demo-project"}),
                        )
                        .unwrap();
                    (mac.key, devbox.key)
                };
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({}),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(sample_hosts()).unwrap(),
                );
                cx.set_global(shell.workspace.preferences.clone());
                let draft = {
                    let store = locked(&shell.store).unwrap();
                    store.create("codex", &mac_project).unwrap()
                };
                let draft_id = draft.id;
                let staged_in_source = {
                    let store = locked(&shell.store).unwrap();
                    let dir = store.thread_attachments_dir(draft_id).unwrap().unwrap();
                    std::fs::create_dir_all(&dir).unwrap();
                    let dest = dir.join("pasted.txt");
                    std::fs::copy(&src_attachment, &dest).unwrap();
                    dest
                };
                shell.add(draft, cx);
                shell.activate_session(draft_id, window, cx);
                let view = shell.sessions[&draft_id].clone();
                view.update(cx, |v, cx| {
                    v.input
                        .update(cx, |input, cx| input.set_text("Keep this prompt".into(), cx));
                    v.push_test_attachment(staged_in_source);
                });
                let revision = (shell.navigation_revision, shell.host_route_revision);
                shell.finish_switch_draft_host(
                    draft_id,
                    "srv-demo".into(),
                    mac_project.clone(),
                    devbox_project.clone(),
                    true,
                    revision,
                    true,
                    cx,
                );
                let _ = first;
                (draft_id, devbox_project)
            })
            .unwrap();

        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();

        window
            .update(cx, |shell, _, cx| {
                let active = shell.workspace.active.expect("switched draft active");
                assert_ne!(active, draft_id);
                assert_eq!(shell.workspace.project, devbox_project);
                assert!(!shell.session_summaries.contains_key(&draft_id));
                let view = shell.sessions[&active].read(cx);
                let payload = view.draft_transfer_payload(cx);
                assert_eq!(view.summary.cwd, devbox_project);
                assert_eq!(payload.text, "Keep this prompt");
                assert_eq!(payload.attachments.len(), 1);
                assert_ne!(payload.attachments[0], src_attachment);
                assert_eq!(
                    std::fs::read_to_string(&payload.attachments[0]).unwrap(),
                    "hello devbox"
                );
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[gpui::test]
    fn sidebar_new_chat_host_and_draft_host_picker_render_for_multi_host(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, _, _) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, window, cx| {
                cx.set_reduce_motion(true);
                let (mac_project, devbox_project) = {
                    let store = locked(&shell.store).unwrap();
                    let mac = store
                        .remember_remote_project(
                            "srv-mac",
                            &serde_json::json!({"id": "p-mac", "cwd": "/Users/demo/work/demo-project"}),
                        )
                        .unwrap();
                    let devbox = store
                        .remember_remote_project(
                            "srv-demo",
                            &serde_json::json!({"id": "p-devbox", "cwd": "/workspace/demo/work/demo-project"}),
                        )
                        .unwrap();
                    (mac.key, devbox.key)
                };
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({}),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(sample_hosts()).unwrap(),
                );
                shell.workspace.projects = vec![mac_project.clone(), devbox_project];
                shell.workspace.project = mac_project.clone();
                cx.set_global(shell.workspace.preferences.clone());
                let draft = {
                    let store = locked(&shell.store).unwrap();
                    store.create("codex", &mac_project).unwrap()
                };
                let draft_id = draft.id;
                shell.add(draft, cx);
                shell.activate_session(draft_id, window, cx);
                cx.notify();
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("sidebar-new-chat").is_some());
        assert!(visual.debug_bounds("sidebar-new-chat-host").is_some());
        assert!(visual.debug_bounds("paseo-host-selector").is_some());

        // Clicking sidebar-new-chat-host opens MenuTarget::NewChatHost cleanly.
        let trigger = visual
            .debug_bounds("sidebar-new-chat-host")
            .unwrap()
            .center();
        visual.simulate_click(trigger, gpui::Modifiers::none());
        visual.run_until_parked();
        window
            .update(cx, |shell, _, _| {
                assert!(shell.menu_open(&MenuTarget::NewChatHost));
            })
            .unwrap();

        // Classic layout also exposes the multi-host New Chat picker.
        window
            .update(cx, |shell, _, cx| {
                shell.close_menu(cx);
                shell.workspace.classic_layout = true;
                shell.invalidate_chrome(cx);
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("classic-new-session-host").is_some());
        let classic_trigger = visual
            .debug_bounds("classic-new-session-host")
            .unwrap()
            .center();
        visual.simulate_click(classic_trigger, gpui::Modifiers::none());
        visual.run_until_parked();
        window
            .update(cx, |shell, _, _| {
                assert!(shell.menu_open(&MenuTarget::NewChatHost));
            })
            .unwrap();
    }

    fn wait_for(cx: &mut gpui::TestAppContext, mut done: impl FnMut(&mut gpui::TestAppContext) -> bool) {
        for _ in 0..3000 {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("condition not reached within timeout");
    }

    #[gpui::test]
    fn paseo_remote_project_selection_mirrors_local_repos_and_respects_removed(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, _, _) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, window, cx| {
                let mac_ai = "remote://srv-mac/Users/demo/work/demo-project".to_owned();
                let mac_canal = "remote://srv-mac/Users/demo/work/demo-repo-c".to_owned();
                let demo_a_wt = "remote://srv-demo-a/workspace/demo/worktrees/demo-feature".to_owned();
                let demo_a_ai = "remote://srv-demo-a/workspace/demo/code/demo-project".to_owned();
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({
                        "defaultNames": [],
                        "added": [mac_ai, mac_canal, demo_a_wt]
                    }),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.projects = vec![mac_ai.clone(), mac_canal.clone(), demo_a_wt.clone()];
                shell.workspace.project = mac_ai.clone();

                let selection = shell.paseo_remote_project_selection();
                // Mirrors local visible repos only (not unrelated remote worktrees).
                assert!(selection.mirror_repos.iter().any(|r| r == "demo-project"));
                assert!(selection.mirror_repos.iter().any(|r| r == "demo-repo-c"));
                assert!(!selection.mirror_repos.iter().any(|r| r == "demo-feature"));
                assert_eq!(
                    selection.matches_mirrored_repo(&demo_a_ai, true),
                    Some("demo-project".into())
                );

                // Removing a remote project records it in `removed` so auto-mirroring respects it.
                shell.add_paseo_project(&demo_a_ai, cx);
                shell.archive_project(&demo_a_ai, window, cx);
                let after_remove = shell.paseo_remote_project_selection();
                assert!(after_remove.is_removed(&demo_a_ai));
                assert_eq!(after_remove.matches_mirrored_repo(&demo_a_ai, true), None);

                // Explicitly re-adding clears `removed`.
                shell.add_paseo_project(&demo_a_ai, cx);
                let after_readd = shell.paseo_remote_project_selection();
                assert!(!after_readd.is_removed(&demo_a_ai));
                assert!(after_readd.includes(&demo_a_ai, "demo-project", true));
            })
            .unwrap();
    }

    #[gpui::test]
    fn cross_host_same_repo_sidebar_aggregation_tabs_folders_and_toggle(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, _, _) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, window, cx| {
                let (mac_ai, mac_same_leaf, demo_a_ai, demo_a_other) = {
                    let store = locked(&shell.store).unwrap();
                    let mac_ai = store
                        .remember_remote_project(
                            "srv-mac",
                            &serde_json::json!({"id": "p-mac-ai", "cwd": "/Users/demo/work/demo-project"}),
                        )
                        .unwrap()
                        .key;
                    let mac_same_leaf = store
                        .remember_remote_project(
                            "srv-mac",
                            &serde_json::json!({"id": "p-mac-tmp", "cwd": "/Users/demo/tmp/demo-project"}),
                        )
                        .unwrap()
                        .key;
                    let demo_a_ai = store
                        .remember_remote_project(
                            "srv-demo",
                            &serde_json::json!({"id": "p-demo_a-ai", "cwd": "/workspace/demo/code/demo-project"}),
                        )
                        .unwrap()
                        .key;
                    let demo_a_other = store
                        .remember_remote_project(
                            "srv-demo",
                            &serde_json::json!({"id": "p-demo_a-other", "cwd": "/workspace/demo/code/other_repo"}),
                        )
                        .unwrap()
                        .key;
                    (mac_ai, mac_same_leaf, demo_a_ai, demo_a_other)
                };

                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({}),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(sample_hosts()).unwrap(),
                );
                shell.workspace.projects = vec![
                    mac_ai.clone(),
                    mac_same_leaf.clone(),
                    demo_a_ai.clone(),
                    demo_a_other.clone(),
                ];
                shell.workspace.project = mac_ai.clone();
                cx.set_global(shell.workspace.preferences.clone());

                let sessions = {
                    let store = locked(&shell.store).unwrap();
                    let mut s1 = store.create("codex", &mac_ai).unwrap();
                    s1.title = "Mac main".into();
                    s1.has_messages = true;
                    s1.updated_at = 1000;
                    let mut s2 = store.create("claude", &demo_a_ai).unwrap();
                    s2.title = "Chat /agy · 新任务".into();
                    s2.has_messages = true;
                    s2.updated_at = 2000;
                    let mut s3 = store.create("codex", &demo_a_ai).unwrap();
                    s3.title = "Cross-host subagent".into();
                    s3.has_messages = true;
                    s3.updated_at = 1500;
                    let mut s4 = store.create("codex", &mac_same_leaf).unwrap();
                    s4.title = "Same host duplicate leaf".into();
                    s4.has_messages = true;
                    s4.updated_at = 1200;
                    let mut s5 = store.create("codex", &demo_a_other).unwrap();
                    s5.title = "Other repo".into();
                    s5.has_messages = true;
                    s5.updated_at = 1300;
                    [s1, s2, s3, s4, s5]
                };
                let [mac_id, demo_a_ai_id, demo_a_sub_id, mac_dup_id, demo_a_other_id] = [
                    sessions[0].id,
                    sessions[1].id,
                    sessions[2].id,
                    sessions[3].id,
                    sessions[4].id,
                ];
                for s in sessions {
                    shell.add(s, cx);
                }

                shell.remote_details.insert(
                    mac_id,
                    serde_json::json!({"paseoAgentId": "ag-mac-main", "bucket": "done"}),
                );
                shell.remote_details.insert(
                    demo_a_ai_id,
                    serde_json::json!({"paseoAgentId": "ag-demo_a-chat", "bucket": "attention"}),
                );
                shell.remote_details.insert(
                    demo_a_sub_id,
                    serde_json::json!({
                        "paseoAgentId": "ag-demo_a-sub",
                        "paseoSubagentParentId": "ag-mac-main",
                        "paseoSubagentParentServerId": "srv-mac",
                        "bucket": "running"
                    }),
                );

                // Save a folder on Mac demo-project.
                shell.update_groups(cx, |groups| {
                    groups.folders.push(monocode_core::session_groups::Folder {
                        id: "f-mac".into(),
                        name: "Pinned Group".into(),
                        collapsed: false,
                        session_ids: vec![mac_id],
                        color_index: None,
                        custom_color: None,
                    });
                });

                // Default ON: aggregates Mac demo-project + Devbox demo-project (excluding same-host leaf & other repo).
                assert!(shell.sidebar_aggregate_hosts_enabled());
                let ids = shell.sidebar_session_ids(cx);
                assert!(ids.contains(&mac_id));
                assert!(ids.contains(&demo_a_ai_id));
                assert!(ids.contains(&demo_a_sub_id));
                assert!(!ids.contains(&mac_dup_id));
                assert!(!ids.contains(&demo_a_other_id));

                // Cross-host subagent nests under its Mac parent instead of showing top-level.
                let (started, children) = shell.started_groups(&mac_ai, &ids, cx);
                assert!(children.contains(&demo_a_sub_id));
                assert_eq!(started.get(&mac_id), Some(&vec![demo_a_sub_id]));

                // Local Mac rows stay untagged; remote rows show host label cleanly.
                assert_eq!(shell.aggregated_remote_host_label(&mac_ai), None);
                assert_eq!(
                    shell.aggregated_remote_host_label(&demo_a_ai).as_deref(),
                    Some("demo-host-b")
                );

                // Open both Mac and Devbox tabs: switching to Devbox keeps Mac tab visible,
                // preserves Mac's folders, keeps host tags stable, and keeps sidebar_scope unchanged.
                shell.activate_session(mac_id, window, cx);
                let scope_on_mac = shell.sidebar_scope();
                shell.activate_session(demo_a_ai_id, window, cx);
                assert_eq!(shell.workspace.project, demo_a_ai);
                assert_eq!(shell.sidebar_scope(), scope_on_mac);
                assert_eq!(shell.aggregated_remote_host_label(&mac_ai), None);
                assert_eq!(
                    shell.aggregated_remote_host_label(&demo_a_ai).as_deref(),
                    Some("demo-host-b")
                );
                assert_eq!(shell.project_groups().folders.len(), 1);
                assert_eq!(shell.project_groups().folders[0].id, "f-mac");
                let visible_tabs = shell.visible_tabs(cx);
                assert!(visible_tabs.contains(&crate::workspace::TitleTab::Session(mac_id)));
                assert!(visible_tabs.contains(&crate::workspace::TitleTab::Session(demo_a_ai_id)));

                // Toggling aggregation OFF isolates the sidebar back to the single host project.
                shell.change_session_filter("paseo-aggregate-hosts", cx);
                assert!(!shell.sidebar_aggregate_hosts_enabled());
                let single_ids = shell.sidebar_session_ids(cx);
                assert!(!single_ids.contains(&mac_id));
                assert!(single_ids.contains(&demo_a_ai_id));
                assert_eq!(shell.aggregated_remote_host_label(&demo_a_ai), None);
            })
            .unwrap();
    }

    #[gpui::test]
    fn background_remote_refresh_loads_new_devbox_sessions_and_isolates_errors(
        cx: &mut gpui::TestAppContext,
    ) {
        const TOKEN: &str = "DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD";
        let temp_dir = std::env::temp_dir().join(format!(
            "monocode-bg-refresh-test-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let mac_server = crate::paseo_host::tests::MockLoopbackHost::spawn(
            "srv-mac",
            TOKEN,
            vec!["sessions", "paseo.workspaces"],
            |method, _params| match method {
                "sessions.sync" => Ok(serde_json::json!({
                    "kind": "snapshot",
                    "session": {"id": "mac-active", "title": "Mac active", "harness": "codex", "status": "idle"},
                    "messages": [],
                    "running": false
                })),
                _ => Ok(serde_json::json!([])),
            },
        );
        let demo_a_server = crate::paseo_host::tests::MockLoopbackHost::spawn(
            "srv-demo-a",
            TOKEN,
            vec!["sessions", "paseo.workspaces"],
            |method, _params| match method {
                "sessions.list" => Ok(serde_json::json!([
                    {
                        "id": "chat-ai-new",
                        "title": "Chat /agy · 新需求排查",
                        "harness": "claude",
                        "model": "claude:opus-4.6",
                        "status": "idle",
                        "updatedAt": 9000,
                        "paseoBucket": "attention",
                        "paseoWorkspaceAnchor": true
                    }
                ])),
                _ => Err(format!("unexpected method {method}")),
            },
        );
        let flaky_server = crate::paseo_host::tests::MockLoopbackHost::spawn(
            "srv-flaky",
            TOKEN,
            vec!["sessions"],
            |_, _| Err("transient host timeout".into()),
        );

        let (window, _, _) = crate::shell::tests::window(cx);
        let (mac_ai, demo_a_ai, mac_chat_id) = window
            .update(cx, |shell, window, cx| {
                cx.set_reduce_motion(true);
                shell.remote_dir = temp_dir.clone();
                shell.remote = Arc::new(monocode_core::remote::Connections::new(&temp_dir));
                shell
                    .remote
                    .connect("Local Mac".into(), mac_server.endpoint.clone(), TOKEN.into())
                    .unwrap();
                shell
                    .remote
                    .connect("Demo Host A".into(), demo_a_server.endpoint.clone(), TOKEN.into())
                    .unwrap();
                shell
                    .remote
                    .connect("Flaky".into(), flaky_server.endpoint.clone(), TOKEN.into())
                    .unwrap();
                let (mac_ai, demo_a_ai, flaky_proj) = {
                    let store = locked(&shell.store).unwrap();
                    let mac = store
                        .remember_remote_project(
                            "srv-mac",
                            &serde_json::json!({"id": "p-mac", "cwd": "/Users/demo/work/demo-project"}),
                        )
                        .unwrap();
                    let demo_a = store
                        .remember_remote_project(
                            "srv-demo-a",
                            &serde_json::json!({"id": "p-demo_a", "cwd": "/workspace/demo/code/demo-project"}),
                        )
                        .unwrap();
                    let flaky = store
                        .remember_remote_project(
                            "srv-flaky",
                            &serde_json::json!({"id": "p-flaky", "cwd": "/workspace/demo/code/flaky_repo"}),
                        )
                        .unwrap();
                    (mac.key, demo_a.key, flaky.key)
                };
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({}),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(vec![
                        RemoteHostInfo {
                            registration_id: "local".into(),
                            server_id: Some("srv-mac".into()),
                            label: "Local Mac".into(),
                            enabled: true,
                            status: "online".into(),
                            target_description: String::new(),
                            ssh_target: None,
                            is_remote: false,
                            connected: true,
                            can_retry_direct: false,
                        },
                        RemoteHostInfo {
                            registration_id: "reg-demo-a".into(),
                            server_id: Some("srv-demo-a".into()),
                            label: "Devbox · 日常编排".into(),
                            enabled: true,
                            status: "online".into(),
                            target_description: "ssh://demo-host-a".into(),
                            ssh_target: None,
                            is_remote: true,
                            connected: true,
                            can_retry_direct: false,
                        },
                        RemoteHostInfo {
                            registration_id: "reg-flaky".into(),
                            server_id: Some("srv-flaky".into()),
                            label: "Flaky Host".into(),
                            enabled: true,
                            status: "online".into(),
                            target_description: "ssh://flaky".into(),
                            ssh_target: None,
                            is_remote: true,
                            connected: true,
                            can_retry_direct: false,
                        },
                    ])
                    .unwrap(),
                );
                shell.workspace.projects = vec![mac_ai.clone(), demo_a_ai.clone(), flaky_proj];
                shell.workspace.project = mac_ai.clone();
                cx.set_global(shell.workspace.preferences.clone());
                let mut mac_chat = locked(&shell.store)
                    .unwrap()
                    .create("codex", &mac_ai)
                    .unwrap();
                mac_chat.title = "Mac active".into();
                let mac_chat_id = mac_chat.id;
                shell.add(mac_chat, cx);
                let mac_view = shell.ensure_session(mac_chat_id, cx).unwrap();
                let remote = shell.remote.clone();
                mac_view.update(cx, |v, _| v.set_remote_client(remote));
                shell.activate_session(mac_chat_id, window, cx);
                shell.refresh_background_remote_projects(cx);
                (mac_ai, demo_a_ai, mac_chat_id)
            })
            .unwrap();

        wait_for(cx, |cx| {
            window
                .update(cx, |shell, _, _| !shell.background_remote_refreshing)
                .unwrap()
        });

        window
            .update(cx, |shell, _, cx| {
                // Active Mac project & conversation were untouched and got NO error from Flaky Host.
                assert_eq!(shell.workspace.project, mac_ai);
                assert_eq!(shell.workspace.active, Some(mac_chat_id));
                assert!(shell.error.is_none());
                assert!(shell.sessions[&mac_chat_id].read(cx).remote_error().is_none());

                // New Devbox /ai chat appeared in summaries, Global Agents Main tab, and aggregated sidebar!
                let new_demo_a_id = shell
                    .session_summaries
                    .values()
                    .find(|s| s.cwd == demo_a_ai && s.title == "Chat /agy · 新需求排查")
                    .map(|s| s.id)
                    .expect("new devbox /ai session synced in background");
                assert!(shell.sidebar_session_ids(cx).contains(&new_demo_a_id));
                let snap = shell.global_agents_snapshot(cx);
                assert!(
                    snap.main_entries.iter().any(|e| e.id == new_demo_a_id),
                    "new devbox /ai chat appears in Global Agents Main tab"
                );
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[gpui::test]
    fn auto_connect_remote_paseo_hosts_connects_online_silently_and_mirrors_repos(
        cx: &mut gpui::TestAppContext,
    ) {
        const TOKEN: &str = "EEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEE";
        let temp_dir = std::env::temp_dir().join(format!(
            "monocode-autoconnect-test-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();
        std::fs::write(temp_dir.join("paseo-host-token"), TOKEN).unwrap();
        let demo_a_server = crate::paseo_host::tests::MockLoopbackHost::spawn(
            "srv-demo-a",
            TOKEN,
            vec!["sessions", "paseo.workspaces"],
            |method, _params| match method {
                "projects.list" => Ok(serde_json::json!([
                    {"id": "paseo:/workspace/demo/code/demo-project", "cwd": "/workspace/demo/code/demo-project", "name": "demo-project", "exists": true, "active": true},
                    {"id": "paseo:/workspace/demo/worktrees/old-wt", "cwd": "/workspace/demo/worktrees/old-wt", "name": "old-wt", "exists": true, "active": true}
                ])),
                "sessions.list" => {
                    if _params["projectId"].as_str() == Some("paseo:/workspace/demo/code/demo-project") {
                        Ok(serde_json::json!([
                            {
                                "id": "demo_a-chat-1",
                                "title": "Chat /omp · 自动拉取验证",
                                "harness": "codex",
                                "model": "codex:gpt-5.4",
                                "status": "idle",
                                "updatedAt": 8000,
                                "paseoBucket": "attention",
                                "paseoWorkspaceAnchor": true
                            }
                        ]))
                    } else {
                        Ok(serde_json::json!([]))
                    }
                }
                _ => Err(format!("unexpected demo_a method {method}")),
            },
        );
        let demo_a_endpoint = demo_a_server.endpoint.clone();
        let local_server = crate::paseo_host::tests::MockLoopbackHost::spawn(
            "srv-mac",
            TOKEN,
            vec!["sessions", "paseo.workspaces"],
            move |method, params| match method {
                "paseo.hosts.connect" => {
                    let target = params["serverId"].as_str().unwrap_or("");
                    if target == "srv-demo-a" {
                        Ok(serde_json::json!({
                            "serverId": "srv-demo-a",
                            "label": "Devbox · 日常编排",
                            "status": "online",
                            "endpoint": demo_a_endpoint,
                            "isRemote": true
                        }))
                    } else {
                        Err("host unreachable".into())
                    }
                }
                _ => Err(format!("unexpected local method {method}")),
            },
        );

        let (window, _, _) = crate::shell::tests::window(cx);
        let (mac_ai, mac_chat_id) = window
            .update(cx, |shell, window, cx| {
                shell.remote_dir = temp_dir.clone();
                shell.remote = Arc::new(monocode_core::remote::Connections::new(&temp_dir));
                shell
                    .remote
                    .connect("Paseo".into(), local_server.endpoint.clone(), TOKEN.into())
                    .unwrap();
                let mac_ai = locked(&shell.store)
                    .unwrap()
                    .remember_remote_project(
                        "srv-mac",
                        &serde_json::json!({"id": "p-mac", "cwd": "/Users/demo/work/demo-project"}),
                    )
                    .unwrap()
                    .key;
                let old_wt = "remote://srv-demo-a/workspace/demo/worktrees/old-wt".to_owned();
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({
                        "defaultNames": [],
                        "added": [mac_ai, old_wt]
                    }),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(vec![
                        RemoteHostInfo {
                            registration_id: "local".into(),
                            server_id: Some("srv-mac".into()),
                            label: "Local Mac".into(),
                            enabled: true,
                            status: "online".into(),
                            target_description: String::new(),
                            ssh_target: None,
                            is_remote: false,
                            connected: true,
                            can_retry_direct: false,
                        },
                        RemoteHostInfo {
                            registration_id: "reg-demo-a".into(),
                            server_id: Some("srv-demo-a".into()),
                            label: "Devbox · 日常编排".into(),
                            enabled: true,
                            status: "online".into(),
                            target_description: "ssh://demo-host-a".into(),
                            ssh_target: None,
                            is_remote: true,
                            connected: false,
                            can_retry_direct: false,
                        },
                        RemoteHostInfo {
                            registration_id: "reg-fail".into(),
                            server_id: Some("srv-fail".into()),
                            label: "Broken Host".into(),
                            enabled: true,
                            status: "online".into(),
                            target_description: "ssh://broken".into(),
                            ssh_target: None,
                            is_remote: true,
                            connected: false,
                            can_retry_direct: false,
                        },
                        RemoteHostInfo {
                            registration_id: "reg-off".into(),
                            server_id: Some("srv-off".into()),
                            label: "Offline Host".into(),
                            enabled: true,
                            status: "offline".into(),
                            target_description: "ssh://offline".into(),
                            ssh_target: None,
                            is_remote: true,
                            connected: false,
                            can_retry_direct: false,
                        },
                        RemoteHostInfo {
                            registration_id: "reg-disabled".into(),
                            server_id: Some("srv-disabled".into()),
                            label: "Disabled Host".into(),
                            enabled: false,
                            status: "online".into(),
                            target_description: "ssh://disabled".into(),
                            ssh_target: None,
                            is_remote: true,
                            connected: false,
                            can_retry_direct: false,
                        },
                    ])
                    .unwrap(),
                );
                shell.workspace.projects = vec![mac_ai.clone()];
                shell.workspace.project = mac_ai.clone();
                cx.set_global(shell.workspace.preferences.clone());
                let mut mac_chat = locked(&shell.store)
                    .unwrap()
                    .create("codex", &mac_ai)
                    .unwrap();
                mac_chat.title = "Mac active".into();
                let mac_chat_id = mac_chat.id;
                shell.add(mac_chat, cx);
                let mac_view = shell.ensure_session(mac_chat_id, cx).unwrap();
                let remote = shell.remote.clone();
                mac_view.update(cx, |v, _| v.set_remote_client(remote));
                shell.activate_session(mac_chat_id, window, cx);
                shell.auto_connect_remote_paseo_hosts(cx);
                (mac_ai, mac_chat_id)
            })
            .unwrap();

        wait_for(cx, |cx| {
            window
                .update(cx, |shell, _, _| shell.paseo_auto_connecting.is_empty())
                .unwrap()
        });

        window
            .update(cx, |shell, _, cx| {
                // Active Mac project & chat were NOT stolen, and Broken Host failed silently.
                assert_eq!(shell.workspace.project, mac_ai);
                assert_eq!(shell.workspace.active, Some(mac_chat_id));
                assert!(shell.error.is_none());
                assert!(shell.paseo_auto_connect_backoff.contains_key("srv-fail"));
                assert!(!shell.paseo_auto_connect_backoff.contains_key("srv-off"));
                assert!(!shell.paseo_auto_connect_backoff.contains_key("srv-disabled"));

                // demo-host-a auto-connected AND mirrored demo-project even though selection.added only had old-wt!
                let demo_a_ai = "remote://srv-demo-a/workspace/demo/code/demo-project";
                assert!(shell.workspace.projects.iter().any(|p| p == demo_a_ai));
                assert!(shell.host_is_ready_locally("srv-demo-a"));
                let chat_id = shell
                    .session_summaries
                    .values()
                    .find(|s| s.cwd == demo_a_ai && s.title == "Chat /omp · 自动拉取验证")
                    .map(|s| s.id)
                    .expect("mirrored devbox demo-project session loaded on startup auto-connect");
                assert!(shell.sidebar_session_ids(cx).contains(&chat_id));
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[gpui::test]
    fn discover_mirrored_remote_projects_imports_newly_active_same_repo_after_connect(
        cx: &mut gpui::TestAppContext,
    ) {
        const TOKEN: &str = "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF";
        let temp_dir = std::env::temp_dir().join(format!(
            "monocode-discover-mirror-test-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let has_repo_a = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let has_repo_a_srv = has_repo_a.clone();
        let demo_a_server = crate::paseo_host::tests::MockLoopbackHost::spawn(
            "srv-demo-a",
            TOKEN,
            vec!["sessions", "paseo.workspaces"],
            move |method, params| match method {
                "projects.list" => {
                    let mut list = vec![serde_json::json!({
                        "id": "paseo:/workspace/demo/code/repo-b",
                        "cwd": "/workspace/demo/code/repo-b",
                        "name": "repo-b",
                        "exists": true,
                        "active": true
                    })];
                    if has_repo_a_srv.load(std::sync::atomic::Ordering::Relaxed) {
                        list.insert(
                            0,
                            serde_json::json!({
                                "id": "paseo:/workspace/demo/code/repo-a",
                                "cwd": "/workspace/demo/code/repo-a",
                                "name": "repo-a",
                                "exists": true,
                                "active": true
                            }),
                        );
                    }
                    Ok(serde_json::Value::Array(list))
                }
                "sessions.list" => {
                    if params["projectId"].as_str() == Some("paseo:/workspace/demo/code/repo-a") {
                        Ok(serde_json::json!([{
                            "id": "demo_a-a-1",
                            "title": "Chat /agy · 首次出现 repo-a",
                            "harness": "claude",
                            "model": "claude:opus-4.6",
                            "status": "idle",
                            "updatedAt": 9500,
                            "paseoBucket": "attention",
                            "paseoWorkspaceAnchor": true
                        }]))
                    } else {
                        Ok(serde_json::json!([]))
                    }
                }
                _ => Err(format!("unexpected method {method}")),
            },
        );

        let (window, _, _) = crate::shell::tests::window(cx);
        let mac_a = window
            .update(cx, |shell, _, cx| {
                cx.set_reduce_motion(true);
                shell.remote_dir = temp_dir.clone();
                shell.remote = Arc::new(monocode_core::remote::Connections::new(&temp_dir));
                shell
                    .remote
                    .connect("Demo Host A".into(), demo_a_server.endpoint.clone(), TOKEN.into())
                    .unwrap();
                let (mac_a, demo_a_b) = {
                    let store = locked(&shell.store).unwrap();
                    let a = store
                        .remember_remote_project(
                            "srv-mac",
                            &serde_json::json!({"id": "p-mac-a", "cwd": "/Users/demo/work/repo-a"}),
                        )
                        .unwrap();
                    let b = store
                        .remember_remote_project(
                            "srv-demo-a",
                            &serde_json::json!({"id": "paseo:/workspace/demo/code/repo-b", "cwd": "/workspace/demo/code/repo-b"}),
                        )
                        .unwrap();
                    (a.key, b.key)
                };
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({"defaultNames": [], "added": [mac_a, demo_a_b]}),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(vec![
                        RemoteHostInfo {
                            registration_id: "local".into(),
                            server_id: Some("srv-mac".into()),
                            label: "Local Mac".into(),
                            enabled: true,
                            status: "online".into(),
                            target_description: String::new(),
                            ssh_target: None,
                            is_remote: false,
                            connected: true,
                            can_retry_direct: false,
                        },
                        RemoteHostInfo {
                            registration_id: "reg-demo-a".into(),
                            server_id: Some("srv-demo-a".into()),
                            label: "Devbox · 日常编排".into(),
                            enabled: true,
                            status: "online".into(),
                            target_description: "ssh://demo-host-a".into(),
                            ssh_target: None,
                            is_remote: true,
                            connected: true,
                            can_retry_direct: false,
                        },
                    ])
                    .unwrap(),
                );
                shell.paseo_imported_hosts.insert("srv-demo-a".into());
                shell.workspace.projects = vec![mac_a.clone(), demo_a_b];
                shell.workspace.project = mac_a.clone();
                cx.set_global(shell.workspace.preferences.clone());

                // First repo-a chat lands on already-connected Devbox!
                has_repo_a.store(true, std::sync::atomic::Ordering::Relaxed);
                shell.discover_mirrored_remote_projects(cx);
                mac_a
            })
            .unwrap();

        wait_for(cx, |cx| {
            window
                .update(cx, |shell, _, _| shell.paseo_mirror_discovering.is_empty())
                .unwrap()
        });

        window
            .update(cx, |shell, _, cx| {
                let demo_a_a = "remote://srv-demo-a/workspace/demo/code/repo-a";
                assert!(shell.workspace.projects.iter().any(|p| p == demo_a_a));
                assert_eq!(shell.workspace.project, mac_a);
                let chat_id = shell
                    .session_summaries
                    .values()
                    .find(|s| s.cwd == demo_a_a && s.title == "Chat /agy · 首次出现 repo-a")
                    .map(|s| s.id)
                    .expect("newly active devbox repo-a imported");
                assert!(shell.sidebar_session_ids(cx).contains(&chat_id));
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[gpui::test]
    fn auto_connect_retries_when_proxy_connected_but_initial_import_failed(
        cx: &mut gpui::TestAppContext,
    ) {
        const TOKEN: &str = "GGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGG";
        let temp_dir = std::env::temp_dir().join(format!(
            "monocode-retry-import-test-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();
        std::fs::write(temp_dir.join("paseo-host-token"), TOKEN).unwrap();
        let fail_projects = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let fail_projects_srv = fail_projects.clone();
        let demo_a_server = crate::paseo_host::tests::MockLoopbackHost::spawn(
            "srv-demo-a",
            TOKEN,
            vec!["sessions", "paseo.workspaces"],
            move |method, _params| match method {
                "projects.list" => {
                    if fail_projects_srv.load(std::sync::atomic::Ordering::Relaxed) {
                        Err("transient directory failure".into())
                    } else {
                        Ok(serde_json::json!([{
                            "id": "paseo:/workspace/demo/code/demo-project",
                            "cwd": "/workspace/demo/code/demo-project",
                            "name": "demo-project",
                            "exists": true,
                            "active": true
                        }]))
                    }
                }
                "sessions.list" => Ok(serde_json::json!([{
                    "id": "demo_a-after-retry",
                    "title": "Recovered Devbox Chat",
                    "harness": "codex",
                    "model": "codex:gpt-5.4",
                    "status": "idle",
                    "updatedAt": 9900,
                    "paseoBucket": "done",
                    "paseoWorkspaceAnchor": true
                }])),
                _ => Err(format!("unexpected demo_a method {method}")),
            },
        );
        let demo_a_endpoint = demo_a_server.endpoint.clone();
        let local_server = crate::paseo_host::tests::MockLoopbackHost::spawn(
            "srv-mac",
            TOKEN,
            vec!["sessions", "paseo.workspaces"],
            move |method, _params| match method {
                "paseo.hosts.connect" => Ok(serde_json::json!({
                    "serverId": "srv-demo-a",
                    "label": "Devbox · 日常编排",
                    "status": "online",
                    "endpoint": demo_a_endpoint,
                    "isRemote": true
                })),
                _ => Err(format!("unexpected local method {method}")),
            },
        );

        let (window, _, _) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                cx.set_reduce_motion(true);
                shell.remote_dir = temp_dir.clone();
                shell.remote = Arc::new(monocode_core::remote::Connections::new(&temp_dir));
                shell
                    .remote
                    .connect("Paseo".into(), local_server.endpoint.clone(), TOKEN.into())
                    .unwrap();
                let mac_ai = locked(&shell.store)
                    .unwrap()
                    .remember_remote_project(
                        "srv-mac",
                        &serde_json::json!({"id": "p-mac", "cwd": "/Users/demo/work/demo-project"}),
                    )
                    .unwrap()
                    .key;
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({"defaultNames": [], "added": [mac_ai]}),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(vec![
                        RemoteHostInfo {
                            registration_id: "local".into(),
                            server_id: Some("srv-mac".into()),
                            label: "Local Mac".into(),
                            enabled: true,
                            status: "online".into(),
                            target_description: String::new(),
                            ssh_target: None,
                            is_remote: false,
                            connected: true,
                            can_retry_direct: false,
                        },
                        RemoteHostInfo {
                            registration_id: "reg-demo-a".into(),
                            server_id: Some("srv-demo-a".into()),
                            label: "Devbox · 日常编排".into(),
                            enabled: true,
                            status: "online".into(),
                            target_description: "ssh://demo-host-a".into(),
                            ssh_target: None,
                            is_remote: true,
                            connected: false,
                            can_retry_direct: false,
                        },
                    ])
                    .unwrap(),
                );
                shell.workspace.projects = vec![mac_ai.clone()];
                shell.workspace.project = mac_ai;
                cx.set_global(shell.workspace.preferences.clone());
                shell.auto_connect_remote_paseo_hosts(cx);
            })
            .unwrap();

        wait_for(cx, |cx| {
            window
                .update(cx, |shell, _, _| shell.paseo_auto_connecting.is_empty())
                .unwrap()
        });

        // Proxy connected (Rust machine saved), but projects.list failed -> NOT imported yet!
        window
            .update(cx, |shell, _, cx| {
                assert!(shell.remote.machine_for_environment("srv-demo-a").is_ok());
                assert!(!shell.paseo_imported_hosts.contains("srv-demo-a"));
                // Simulate refresh_paseo_hosts now seeing sidecar `connected: true` after backoff expires.
                let mut hosts = shell.paseo_hosts();
                hosts[1].connected = true;
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(&hosts).unwrap(),
                );
                fail_projects.store(false, std::sync::atomic::Ordering::Relaxed);
                shell.paseo_auto_connect_backoff.clear();
                shell.auto_connect_remote_paseo_hosts(cx);
            })
            .unwrap();

        wait_for(cx, |cx| {
            window
                .update(cx, |shell, _, _| shell.paseo_auto_connecting.is_empty())
                .unwrap()
        });

        window
            .update(cx, |shell, _, _| {
                assert!(shell.paseo_imported_hosts.contains("srv-demo-a"));
                assert!(
                    shell
                        .session_summaries
                        .values()
                        .any(|s| s.title == "Recovered Devbox Chat")
                );
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[gpui::test]
    fn reconnect_preserves_unsent_devbox_draft_and_stale_bg_cannot_wipe_new_chat_and_folder_create_anchors_to_owner(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, _, _) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                cx.set_reduce_motion(true);
                let (mac_ai, demo_a_ai) = {
                    let store = locked(&shell.store).unwrap();
                    let mac = store
                        .remember_remote_project(
                            "srv-mac",
                            &serde_json::json!({"id": "p-mac", "cwd": "/Users/demo/work/demo-project"}),
                        )
                        .unwrap();
                    let demo_a = store
                        .remember_remote_project(
                            "srv-demo-a",
                            &serde_json::json!({"id": "p-demo_a", "cwd": "/workspace/demo/code/demo-project"}),
                        )
                        .unwrap();
                    (mac.key, demo_a.key)
                };
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({"defaultNames": [], "added": [mac_ai, demo_a_ai]}),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(sample_hosts()).unwrap(),
                );
                shell.workspace.projects = vec![mac_ai.clone(), demo_a_ai.clone()];
                shell.workspace.project = demo_a_ai.clone();
                cx.set_global(shell.workspace.preferences.clone());

                // Blocker #3: unsent draft on Devbox survives reconnect without being marked deleted.
                let draft = locked(&shell.store)
                    .unwrap()
                    .create("codex", &demo_a_ai)
                    .unwrap();
                let draft_id = draft.id;
                shell.add(draft, cx);
                let _ = shell.ensure_session(draft_id, cx);
                shell.workspace.open(draft_id);
                let reconnect_epoch = shell.next_remote_index_epoch();
                shell.apply_connected_remote_host(
                    ConnectedRemoteHost {
                        server_id: "srv-demo-a".into(),
                        label: "Devbox · 日常编排".into(),
                        projects: vec![demo_a_ai.clone()],
                        all_projects: vec![demo_a_ai.clone()],
                        labels: HashMap::new(),
                        icons: HashMap::new(),
                        summaries: vec![],
                        retained: HashSet::from([draft_id]),
                        presentation: HashMap::new(),
                        remote_folders: HashMap::new(),
                        started_by: HashMap::new(),
                        synced_project_epochs: HashMap::from([(demo_a_ai.clone(), reconnect_epoch)]),
                    },
                    cx,
                );
                assert!(shell.order.contains(&draft_id));
                assert!(shell.session_summaries.contains_key(&draft_id));
                assert!(shell.sessions[&draft_id].read(cx).remote_error().is_none());

                // Round 2 Blocker #1: a stale reconnect snapshot (older epoch than a newer
                // foreground refresh) must NOT delete or mark offline a newly discovered session.
                let stale_connect_epoch = shell.next_remote_index_epoch();
                let fg_session = {
                    let store = locked(&shell.store).unwrap();
                    let proj = store
                        .remote_projects()
                        .unwrap()
                        .into_values()
                        .find(|p| p.key == demo_a_ai)
                        .unwrap();
                    store
                        .register_remote_summary(
                            &proj,
                            &serde_json::json!({
                                "id": "ag-fresh-ai",
                                "title": "/ai fresh chat",
                                "provider": "codex",
                                "hasMessages": true,
                                "updatedAt": 2000,
                                "paseoBucket": "attention",
                            }),
                        )
                        .unwrap()
                };
                let fg_id = fg_session.id;
                shell.add(fg_session, cx);
                let _ = shell.ensure_session(fg_id, cx);
                let fg_epoch = shell.bump_remote_index_epoch(&demo_a_ai);
                assert!(fg_epoch > stale_connect_epoch);
                shell.apply_connected_remote_host(
                    ConnectedRemoteHost {
                        server_id: "srv-demo-a".into(),
                        label: "Devbox · 日常编排".into(),
                        projects: vec![demo_a_ai.clone()],
                        all_projects: vec![demo_a_ai.clone()],
                        labels: HashMap::new(),
                        icons: HashMap::new(),
                        summaries: vec![],
                        retained: HashSet::from([draft_id]),
                        presentation: HashMap::new(),
                        remote_folders: HashMap::new(),
                        started_by: HashMap::new(),
                        synced_project_epochs: HashMap::from([(
                            demo_a_ai.clone(),
                            stale_connect_epoch,
                        )]),
                    },
                    cx,
                );
                assert!(
                    shell.order.contains(&fg_id),
                    "stale reconnect snapshot must not remove newer foreground session"
                );
                assert!(shell.session_summaries.contains_key(&fg_id));
                assert!(shell.sessions[&fg_id].read(cx).remote_error().is_none());

                // Blocker #6 + Round 2 Blocker #4: creating a chat inside an aggregated folder
                // while viewing Devbox, then turning OFF aggregation before async creation
                // finishes, still saves the new chat into the local Mac owner's folder.
                shell.update_groups(cx, |groups| {
                    groups.folders.push(monocode_core::session_groups::Folder {
                        id: "agg-folder".into(),
                        name: "Shared Folder".into(),
                        collapsed: false,
                        session_ids: vec![],
                        color_index: None,
                        custom_color: None,
                    });
                });
                assert!(shell.groups.contains_key(&mac_ai));
                shell.create_in_folder("agg-folder".into(), cx);
                // Immediately toggle aggregation OFF before async creation completes.
                shell
                    .workspace
                    .preferences
                    .extra
                    .insert(PASEO_AGGREGATE_REPO_HOSTS.into(), serde_json::json!(false));
            })
            .unwrap();

        cx.run_until_parked();

        window
            .update(cx, |shell, _, _| {
                let mac_ai = "remote://srv-mac/Users/demo/work/demo-project";
                let folder = shell.groups[mac_ai]
                    .folder("agg-folder")
                    .expect("owner folder exists");
                assert_eq!(
                    folder.session_ids.len(),
                    1,
                    "new chat created from aggregated folder joins Mac owner folder even if aggregation toggles off mid-create"
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn archived_project_not_resurrected_by_default_host_new_chat_and_old_path_allows_new_repo_discovery(
        cx: &mut gpui::TestAppContext,
    ) {
        const TOKEN: &str = "HHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHHH";
        let dir = std::env::temp_dir().join(format!(
            "monocode-r2-b23-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("paseo-host-token"), TOKEN).unwrap();

        let demo_a_old = "remote://srv-demo-a/workspace/demo/old/demo-project";
        let demo_a_new = "remote://srv-demo-a/workspace/demo/new/demo-project";
        let demo_a_other = "remote://srv-demo-a/workspace/demo/other/repo-b";
        let mac_ai = "remote://srv-mac/Users/demo/work/demo-project";

        let demo_a_host = crate::paseo_host::tests::MockLoopbackHost::spawn(
            "srv-demo-a",
            TOKEN,
            vec!["sessions", "paseo.workspaces"],
            move |method, params| match method {
                "projects.list" => Ok(serde_json::json!([
                    {"id": "p-old", "cwd": "/workspace/demo/old/demo-project", "name": "demo-project", "exists": true, "active": true},
                    {"id": "p-new", "cwd": "/workspace/demo/new/demo-project", "name": "demo-project", "exists": true, "active": true},
                    {"id": "p-other", "cwd": "/workspace/demo/other/repo-b", "name": "repo-b", "exists": true, "active": true}
                ])),
                "sessions.list" => match params["projectId"].as_str() {
                    Some("p-new") => Ok(serde_json::json!([{
                        "id": "ag-new-path",
                        "title": "/ai in new checkout",
                        "harness": "codex",
                        "model": "codex:gpt-5.4",
                        "status": "idle",
                        "updatedAt": 3000,
                        "paseoBucket": "attention",
                        "paseoWorkspaceAnchor": true
                    }])),
                    _ => Ok(serde_json::json!([])),
                },
                other => Err(format!("unexpected demo_a rpc {other}")),
            },
        );
        let demo_a_endpoint = demo_a_host.endpoint.clone();
        let mac_host = crate::paseo_host::tests::MockLoopbackHost::spawn(
            "srv-mac",
            TOKEN,
            vec!["sessions", "paseo.workspaces"],
            move |method, _| match method {
                "paseo.hosts.connect" => Ok(serde_json::json!({
                    "serverId": "srv-demo-a",
                    "label": "Devbox · 日常编排",
                    "status": "online",
                    "endpoint": demo_a_endpoint,
                    "isRemote": true,
                })),
                other => Err(format!("unexpected mac rpc {other}")),
            },
        );

        let (window, _, _) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                cx.set_reduce_motion(true);
                shell.remote_dir = dir.clone();
                shell.remote = Arc::new(monocode_core::remote::Connections::new(&dir));
                shell
                    .remote
                    .connect("Paseo".into(), mac_host.endpoint.clone(), TOKEN.into())
                    .unwrap();
                shell
                    .remote
                    .connect(
                        "Devbox · 日常编排".into(),
                        demo_a_host.endpoint.clone(),
                        TOKEN.into(),
                    )
                    .unwrap();
                {
                    let store = locked(&shell.store).unwrap();
                    store
                        .remember_remote_project(
                            "srv-mac",
                            &serde_json::json!({"id": "p-mac", "cwd": "/Users/demo/work/demo-project"}),
                        )
                        .unwrap();
                    store
                        .remember_remote_project(
                            "srv-demo-a",
                            &serde_json::json!({"id": "p-other", "cwd": "/workspace/demo/other/repo-b"}),
                        )
                        .unwrap();
                }
                shell.workspace.projects = vec![mac_ai.into(), demo_a_other.into()];
                shell.workspace.project = mac_ai.into();
                shell.paseo_imported_hosts.insert("srv-demo-a".into());
                shell.workspace.preferences.default_new_chat_host = Some("srv-demo-a".into());
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({
                        "defaultNames": [],
                        "added": [mac_ai, demo_a_other],
                        "removed": [demo_a_old]
                    }),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_all_projects".into(),
                    serde_json::json!([mac_ai, demo_a_old, demo_a_other]),
                );
                let mut hosts = sample_hosts();
                hosts[1].server_id = Some("srv-demo-a".into());
                hosts[1].connected = true;
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(hosts).unwrap(),
                );
                cx.set_global(shell.workspace.preferences.clone());

                // Round 2 Blocker #2: `resolve_project_on_host` must skip archived `demo_a_old`
                // and pick non-removed `demo_a_other` instead of resurrecting `demo_a_old`.
                let resolved =
                    shell.resolve_project_on_host("srv-demo-a", Some(mac_ai), &[], &[]);
                assert_eq!(
                    resolved.as_deref(),
                    Some(demo_a_other),
                    "default host routing must not select or resurrect an archived project"
                );
                assert!(
                    !shell.workspace.projects.iter().any(|p| p == demo_a_old),
                    "archived old path remains out of workspace.projects"
                );

                // Round 2 Blocker #3: archiving `/workspace/demo/old/demo-project` must NOT block
                // discovering `/workspace/demo/new/demo-project` on the same connected Devbox.
                shell.discover_mirrored_remote_projects(cx);
            })
            .unwrap();

        wait_for(cx, |cx| {
            window
                .update(cx, |shell, _, _| shell.paseo_mirror_discovering.is_empty())
                .unwrap()
        });

        window
            .update(cx, |shell, window, cx| {
                assert!(
                    shell.workspace.projects.iter().any(|p| p == demo_a_new),
                    "newly active non-removed checkout `/workspace/demo/new/demo-project` must be discovered: {:?}",
                    shell.workspace.projects
                );
                assert!(
                    !shell.workspace.projects.iter().any(|p| p == demo_a_old),
                    "archived `/workspace/demo/old/demo-project` must remain archived"
                );
                assert!(
                    shell
                        .session_summaries
                        .values()
                        .any(|s| s.cwd == demo_a_new && s.title == "/ai in new checkout"),
                    "session in newly discovered checkout must be imported"
                );

                // Round 3 Blocker #2: archiving the target Devbox project while a default-host
                // `new_chat` creation is still in flight must NOT resurrect it into
                // `workspace.projects` or clear `archived_projects`.
                shell.new_chat(cx);
                shell.archive_project(demo_a_new, window, cx);
            })
            .unwrap();

        cx.run_until_parked();

        window
            .update(cx, |shell, _, cx| {
                assert!(
                    !shell.workspace.projects.iter().any(|p| p == demo_a_new),
                    "archived target project must not be re-added by in-flight create_session_in_project: {:?}",
                    shell.workspace.projects
                );
                assert!(
                    shell.workspace.archived_projects.iter().any(|p| p == demo_a_new),
                    "archived_projects entry must remain intact"
                );
                let sel = crate::paseo_host::ProjectSelection::read(
                    shell
                        .workspace
                        .preferences
                        .extra
                        .get(crate::paseo_host::PROJECT_SELECTION),
                );
                assert!(sel.is_removed(demo_a_new), "ProjectSelection.removed remains set");
                assert!(
                    !shell
                        .session_summaries
                        .values()
                        .any(|s| s.cwd == demo_a_new && !s.has_messages),
                    "orphaned blank draft for archived project must not be added to Shell"
                );

                // Round 4 Blocker: re-adding an archived Paseo project via `add_paseo_project`
                // ("Add Project" menu) must also clear `workspace.archived_projects` so subsequent
                // `new_chat` succeeds instead of discarding the new draft.
                shell.add_paseo_project(demo_a_new, cx);
                assert!(
                    !shell.workspace.archived_projects.iter().any(|p| p == demo_a_new),
                    "re-adding via add_paseo_project must clear archived_projects"
                );
                shell.workspace.project = demo_a_new.into();
                shell.new_chat(cx);
            })
            .unwrap();

        cx.run_until_parked();

        window
            .update(cx, |shell, window, cx| {
                assert!(
                    shell
                        .session_summaries
                        .values()
                        .any(|s| s.cwd == demo_a_new && !s.has_messages),
                    "new_chat must succeed after re-adding an archived Paseo project"
                );

                // Round 5 Blocker: archive `demo_a_new`, then jump back to it via history (so
                // `workspace.project == demo_a_new` while archived) with follow-current-project;
                // pressing `new_chat` explicitly inside it must succeed and restore both archive
                // stores consistently instead of dropping the new draft.
                shell.archive_project(demo_a_new, window, cx);
                shell.workspace.preferences.default_new_chat_host = None;
                shell.workspace.project = demo_a_new.into();
                shell.workspace.active = None;
                assert!(shell.project_is_archived_or_removed(demo_a_new));
                // Closing the last history tab of an archived project triggers
                // `ensure_project_session` (`only_if_empty = true`); it must NOT restore
                // the archived project.
                shell.ensure_project_session(window, cx);
                assert!(
                    shell.project_is_archived_or_removed(demo_a_new)
                        && !shell.workspace.projects.iter().any(|p| p == demo_a_new),
                    "ensure_project_session must not resurrect an archived project"
                );
                let before_blanks = shell
                    .session_summaries
                    .values()
                    .filter(|s| s.cwd == demo_a_new && !s.has_messages)
                    .count();
                shell.new_chat(cx);
                assert_eq!(
                    shell
                        .session_summaries
                        .values()
                        .filter(|s| s.cwd == demo_a_new && !s.has_messages)
                        .count(),
                    before_blanks
                );
            })
            .unwrap();

        cx.run_until_parked();

        window
            .update(cx, |shell, _, _| {
                assert!(
                    shell.workspace.projects.iter().any(|p| p == demo_a_new),
                    "explicit new_chat inside archived current project restores project"
                );
                assert!(
                    !shell.project_is_archived_or_removed(demo_a_new),
                    "explicit new_chat clears both archived_projects and ProjectSelection.removed"
                );
                assert!(
                    shell
                        .session_summaries
                        .values()
                        .filter(|s| s.cwd == demo_a_new && !s.has_messages)
                        .count()
                        >= 2,
                    "explicit new_chat inside archived current project creates the draft"
                );
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn non_aggregated_spaces_do_not_auto_mirror_or_resurrect_extra_remote_repo_workspaces(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, _, _) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, _, _| {
                let mac_canal = "remote://srv-mac/Users/demo/work/canal-mono".to_owned();
                let mac_ai = "remote://srv-mac/Users/demo/work/demo-project".to_owned();
                let demo_a_ai = "remote://srv-demo-a/remote/code/demo-project".to_owned();
                let ai_host_ai = "remote://srv-ai/remote/code/demo-project".to_owned();
                let ai_host_canal = "remote://srv-ai/remote/code/canal-mono".to_owned();

                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({
                        "defaultNames": [],
                        "added": [&mac_canal, &mac_ai, &demo_a_ai, &ai_host_ai]
                    }),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_environment".into(),
                    serde_json::json!("srv-mac"),
                );
                shell.workspace.preferences.extra.insert(
                    PASEO_AGGREGATE_REPO_HOSTS.into(),
                    serde_json::json!(false),
                );
                shell.workspace.preferences.extra.insert(
                    "paseo_all_projects".into(),
                    serde_json::json!([&mac_canal, &mac_ai, &demo_a_ai, &ai_host_ai, &ai_host_canal]),
                );
                shell.workspace.projects =
                    vec![mac_canal.clone(), mac_ai, demo_a_ai, ai_host_ai.clone()];
                shell.workspace.project = mac_canal.clone();

                assert!(
                    shell.paseo_remote_project_selection().mirror_repos.is_empty(),
                    "non-aggregated mode must not auto-mirror extra remote repos"
                );
                assert_eq!(
                    shell.resolve_project_on_host("srv-ai", Some(&mac_canal), &[], &[]),
                    Some(ai_host_ai),
                    "host resolution stays on visible space instead of pulling hidden same-repo checkout"
                );
            })
            .unwrap();
    }
}
