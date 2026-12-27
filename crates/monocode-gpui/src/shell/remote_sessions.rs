//! Project indexes are fetched on workers; opening a row materializes the chat.
use super::*;

pub(super) fn session_summary_changed(a: &Session, b: &Session) -> bool {
    a.id != b.id
        || a.title != b.title
        || a.provider != b.provider
        || a.cwd != b.cwd
        || a.provider_id != b.provider_id
        || a.has_messages != b.has_messages
        || a.updated_at != b.updated_at
        || a.archived != b.archived
        || a.pinned != b.pinned
        || a.work_item != b.work_item
}

impl Shell {
    /// Host-reported running/waiting state drives the marks without a live view.
    pub(super) fn apply_remote_mark(
        &mut self,
        id: i64,
        running: bool,
        waiting: bool,
        cx: &mut Context<Self>,
    ) {
        let previous = self.remote_marks.insert(id, (running, waiting));
        let started = running && !previous.is_some_and(|state| state.0);
        if previous != Some((running, waiting)) || self.busy_sessions.contains(&id) {
            self.refresh_session_mark(id, cx);
        }
        if started && let Some(view) = self.sessions.get(&id).cloned() {
            view.update(cx, |view, cx| view.nudge_remote_observation(cx));
        }
    }
    /// Paseo only: the host's state bucket restores the marks the RAM-only
    /// `busy_sessions`/`unseen_finished` lose on restart. Attention and failure
    /// both show as Done; they enter `unseen_finished` only on a bucket change
    /// (or first sighting), so a later poll cannot undo the user clearing them.
    /// Returns whether `unseen_finished` changed.
    fn apply_remote_bucket(&mut self, id: i64, previous: Option<&str>, cx: &App) -> bool {
        let Some(bucket) = self
            .remote_details
            .get(&id)
            .and_then(|details| details["bucket"].as_str())
        else {
            return false;
        };
        if previous == Some(bucket) {
            return false;
        }
        match bucket {
            "attention" | "failed" => {
                if !self.session_summaries.contains_key(&id) {
                    return false;
                }
                let focused = !self.app_view_open()
                    && self.workspace.active == Some(self.workspace.session_for_pane(id));
                let archived = self.session_metadata(id, cx).summary.archived;
                // A live busy view is authoritative over a stale index.
                let live_busy = self
                    .sessions
                    .get(&id)
                    .is_some_and(|view| view.read(cx).busy);
                !focused && !archived && !live_busy && self.unseen_finished.insert(id)
            }
            "done" if matches!(previous, Some("attention" | "failed")) => {
                self.unseen_finished.remove(&id)
            }
            _ => false,
        }
    }
    /// One polled row: bucket transitions first so the mark refresh sees them.
    pub(super) fn apply_remote_row(
        &mut self,
        id: i64,
        previous: Option<&str>,
        running: bool,
        waiting: bool,
        cx: &mut Context<Self>,
    ) {
        let unseen = self.apply_remote_bucket(id, previous, cx);
        self.apply_remote_mark(id, running, waiting, cx);
        if unseen {
            self.refresh_session_mark(id, cx);
        }
    }
    /// A focused Paseo attention row has been seen: acknowledge it on the host
    /// and clear it locally, so a turn finishing under the user's eyes never
    /// lands in Attention. The next poll replaces the optimistic bucket.
    pub(super) fn remote_row_focused(&mut self, id: i64, cx: &mut Context<Self>) {
        let id = self.workspace.session_for_pane(id);
        if self.app_view_open()
            || self.workspace.active != Some(id)
            || self
                .remote_details
                .get(&id)
                .and_then(|d| d["bucket"].as_str())
                != Some("attention")
        {
            return;
        }
        let Some(view) = self.sessions.get(&id).cloned() else {
            return;
        };
        if !view.update(cx, |view, cx| view.mark_remote_viewed(cx)) {
            return;
        }
        if let Some(details) = self.remote_details.get_mut(&id) {
            details["bucket"] = "done".into();
        }
        self.unseen_finished.remove(&id);
        self.refresh_session_mark(id, cx);
        self.invalidate_chrome(cx);
        cx.notify();
    }
    pub(super) fn apply_refreshed_remote_index(
        &mut self,
        index: crate::runtime::remote::ProjectIndex,
        cx: &mut Context<Self>,
    ) {
        let previous: HashMap<i64, Option<String>> = index
            .presentation
            .keys()
            .map(|id| {
                let bucket = self.remote_details.get(id);
                (
                    *id,
                    bucket.and_then(|d| d["bucket"].as_str()).map(str::to_owned),
                )
            })
            .collect();
        self.remote_details.extend(index.presentation);
        let project = index.project;
        if let Some(revision) = index.revision {
            self.remote_revisions.insert(project.clone(), revision);
        } else {
            self.remote_revisions.remove(&project);
        }
        let summaries = index.summaries;
        let retained = index.retained;
        let removed: Vec<_> = self
            .order
            .iter()
            .copied()
            .filter(|id| {
                self.session_summaries
                    .get(id)
                    .is_some_and(|s| s.cwd == project && !retained.contains(id))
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
            // Open tabs retain an explanatory placeholder. A stale
            // tab must not be rebound to a new host conversation.
            if self.workspace.tab_of(id).is_none() {
                self.session_summaries.remove(&id);
                self.sessions.remove(&id);
            }
        }
        for (summary, running, waiting, draft) in summaries {
            let id = summary.id;
            self.started_by.remove(&id);
            if let Some(parent) = index.started_by.get(&id) {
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
                        if session_summary_changed(&view.summary, &summary) {
                            view.summary = summary.clone();
                            cx.notify();
                        }
                    } else if view.summary.title != summary.title {
                        // A running turn owns the rest; a host title is metadata.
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
        self.reconcile_remote_folders_for_project(&project, index.remote_folders, cx);
        if let Some(active) = self.workspace.active {
            self.remote_row_focused(active, cx);
        }
        self.invalidate_chrome(cx);
        if self.project_in_sidebar_scope(&self.workspace.project, &project) {
            self.refresh_sidebar_structure(cx);
        }
    }

    pub(super) fn refresh_remote_projects(&mut self, cx: &mut Context<Self>) {
        if self.remote_refreshing || !self.workspace.project.starts_with("remote://") {
            return;
        }
        self.remote_refreshing = true;
        let project_key = self.workspace.project.clone();
        let store = self.store.clone();
        let client = self.remote.clone();
        let revision = self.remote_revisions.get(&project_key).cloned();
        let conditional = crate::paseo_host::active();
        let work = cx.background_executor().spawn(async move {
            crate::runtime::remote::refresh_project_index(
                &store,
                &client,
                &project_key,
                revision.as_deref(),
                conditional,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.remote_refreshing = false;
                match result {
                    Ok(Some(index)) => {
                        let applied = this
                            .remote_project_applied_epoch
                            .get(&index.project)
                            .copied()
                            .unwrap_or(0);
                        if applied >= index.fetch_epoch {
                            return;
                        }
                        this.remote_project_applied_epoch
                            .insert(index.project.clone(), index.fetch_epoch);
                        this.apply_refreshed_remote_index(index, cx);
                    }
                    Ok(None) => return,
                    Err(error) => {
                        // A transient disconnect retains the last host index.
                        // The active conversation exposes the error and Retry.
                        if let Some(id) = this.workspace.active
                            && let Some(view) =
                                this.sessions.get(&this.workspace.session_for_pane(id))
                        {
                            view.update(cx, |view, cx| view.remote_connection_error(&error, cx));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Incrementally polls other connected visible `remote://` projects (e.g. Devbox
    /// `demo-project` while viewing Mac) so new remote `/ai` chats and status updates appear
    /// live in Global Agents, Cmd+K, and aggregated sidebars without blocking the active
    /// project's refresh or injecting errors into the active conversation.
    pub(super) fn refresh_background_remote_projects(&mut self, cx: &mut Context<Self>) {
        if self.background_remote_refreshing {
            return;
        }
        let candidates: Vec<String> = self
            .workspace
            .projects
            .iter()
            .filter(|p| {
                *p != &self.workspace.project
                    && p.starts_with("remote://")
                    && monocode_core::remote::parse_remote_path(p)
                        .is_some_and(|parsed| self.host_is_ready_locally(&parsed.environment_id))
            })
            .cloned()
            .collect();
        if candidates.is_empty() {
            return;
        }
        const MAX_PER_CYCLE: usize = 4;
        let len = candidates.len();
        let start = self.background_remote_cursor % len;
        let take = len.min(MAX_PER_CYCLE);
        let targets: Vec<(String, Option<String>)> = (0..take)
            .map(|offset| {
                let key = candidates[(start + offset) % len].clone();
                let rev = self.remote_revisions.get(&key).cloned();
                (key, rev)
            })
            .collect();
        self.background_remote_cursor = (start + take) % len;
        self.background_remote_refreshing = true;

        let store = self.store.clone();
        let client = self.remote.clone();
        let conditional = crate::paseo_host::active();
        let work = cx.background_executor().spawn(async move {
            let mut updates = Vec::new();
            for (project_key, revision) in targets {
                match crate::runtime::remote::refresh_project_index(
                    &store,
                    &client,
                    &project_key,
                    revision.as_deref(),
                    conditional,
                ) {
                    Ok(Some(index)) => updates.push(index),
                    Ok(None) => {}
                    Err(err) => log::warn!(
                        "background remote refresh skipped {project_key}: {err}"
                    ),
                }
            }
            updates
        });
        cx.spawn(async move |this, cx| {
            let updates = work.await;
            let _ = this.update(cx, |this, cx| {
                this.background_remote_refreshing = false;
                if updates.is_empty() {
                    return;
                }
                let mut changed = false;
                for index in updates {
                    // Foreground owns the active project; never let an older background
                    // snapshot overwrite a newer foreground refresh, connect, or session create.
                    if this.workspace.project == index.project {
                        continue;
                    }
                    let applied = this
                        .remote_project_applied_epoch
                        .get(&index.project)
                        .copied()
                        .unwrap_or(0);
                    if applied >= index.fetch_epoch {
                        continue;
                    }
                    let visible = this.workspace.projects.iter().any(|p| p == &index.project);
                    let host_ok = monocode_core::remote::parse_remote_path(&index.project)
                        .is_none_or(|parsed| this.host_is_ready_locally(&parsed.environment_id));
                    if !visible || !host_ok {
                        continue;
                    }
                    this.remote_project_applied_epoch
                        .insert(index.project.clone(), index.fetch_epoch);
                    this.apply_refreshed_remote_index(index, cx);
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
#[path = "remote_title_tests.rs"]
mod remote_title_tests;
