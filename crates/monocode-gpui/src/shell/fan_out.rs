use super::*;
use crate::{conversation::FanOutPrompt, i18n::t};
use monocode_core::{
    agent::{RemoteWorktreeSpec, Settings},
    git,
    remote::Connections,
    store::Store,
};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

pub(super) enum Checkout {
    Existing { path: Option<String>, workspace: Option<String> },
    LocalWorktree(PathBuf),
    PaseoWorktree,
}

impl Checkout {
    pub(super) fn independent(
        store: &Database,
        client: &Connections,
        source: i64,
        cwd: &str,
        source_worktree: Option<&str>,
    ) -> Result<Self, String> {
        let directory = || Self::Existing { path: None, workspace: None };
        if monocode_core::remote::parse_remote_path(cwd).is_some() {
            let remote = locked(store)?.remote_session(source)?.ok_or("Remote session no longer exists")?;
            let machine = remote.machine(client)?;
            let info = client.request(&machine.id, "paseo.worktrees", serde_json::json!({
                "projectId": remote.project.project_id,
            }))?;
            return match info["isGitRepo"].as_bool() {
                Some(true) => Ok(Self::PaseoWorktree),
                Some(false) => Ok(directory()),
                None => Err(t("Could not determine whether the project supports worktrees")),
            };
        }
        let path = PathBuf::from(source_worktree.unwrap_or(cwd));
        match git::worktrees(&path) {
            Ok(_) => Ok(Self::LocalWorktree(path)),
            Err(error) if error.contains("not a git repository") => Ok(directory()),
            Err(error) => Err(error),
        }
    }

    pub(super) fn create_session(
        &self,
        store: &Database,
        defaults: session_loading::NewSessionDefaults,
        cwd: &str,
        attachments: &[PathBuf],
        copy_attachments: bool,
    ) -> Result<(Session, Settings, Vec<PathBuf>), String> {
        let path = match self {
            Self::Existing { path, .. } => path.clone(),
            _ => None,
        };
        let (summary, mut settings) = defaults.create(&*locked(store)?, cwd, path)?;
        let id = summary.id;
        let configure = || -> Result<_, String> {
            let attachments = if copy_attachments {
                copy_session_attachments(store, id, attachments)?
            } else {
                attachments.to_vec()
            };
            match self {
                Self::Existing { workspace: None, .. } => return Ok((settings, attachments)),
                Self::Existing { workspace, .. } => settings.remote_workspace_id = workspace.clone(),
                Self::LocalWorktree(path) => {
                    let path = git::create_worktree(path, "HEAD", id)?;
                    settings.worktree_cwd = Some(path.to_string_lossy().into_owned());
                }
                Self::PaseoWorktree => {
                    settings.remote_worktree = Some(RemoteWorktreeSpec {
                        action: "branch-off".into(),
                        branch_name: Some(format!("mc/native-{}", monocode_core::mono::new_id())),
                        ..Default::default()
                    });
                }
            }
            locked(store)?.save_agent_settings(id, &settings)?;
            Ok((settings, attachments))
        };
        match configure() {
            Ok((settings, attachments)) => Ok((summary, settings, attachments)),
            Err(error) => {
                if let Err(cleanup) = Store::delete_shared(store, id) {
                    return Err(format!("{error}\n{cleanup}"));
                }
                Err(error)
            }
        }
    }
}

pub(super) fn copy_session_attachments(
    store: &Database,
    id: i64,
    attachments: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    let remote_source = |path: &PathBuf| {
        monocode_core::remote::attachments::is_attachment_source(&path.to_string_lossy())
    };
    if attachments.iter().all(remote_source) {
        return Ok(attachments.to_vec());
    }
    let dir = locked(store)?.thread_attachments_dir(id)?
        .ok_or("Model comparison attachment storage is unavailable")?;
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    attachments.iter().enumerate().map(|(index, path)| {
        if remote_source(path) {
            return Ok(path.clone());
        }
        let name = path.file_name().ok_or("Invalid model comparison attachment path")?;
        let mut dest = dir.join(name);
        if dest.exists() {
            // Keep the original name even when files from different directories share it.
            let folder = dir.join(format!("attachment-{index}"));
            std::fs::create_dir(&folder).map_err(|error| error.to_string())?;
            dest = folder.join(name);
        }
        std::fs::copy(path, &dest).map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(dest)
    }).collect()
}

impl Shell {
    pub(super) fn fan_out_prompt(&mut self, req: FanOutPrompt, cx: &mut Context<Self>) {
        let FanOutPrompt {
            source_session_id, cwd, source_workspace_id, source_worktree_cwd, replace_source_with_first,
            prompt, attachments, targets, per_model_worktree, fork_context,
        } = req;
        if targets.is_empty() {
            return;
        }
        let restore_targets = targets.clone();
        let restore_attachments = attachments.clone();
        let defaults: Vec<_> = targets.into_iter().map(|target| {
            let name = target.model.clone().unwrap_or_else(|| target.kind.label().into());
            (name, self.event_session_defaults(target.kind, target.model, &cwd, cx))
        }).collect();
        let source_worktree = source_worktree_cwd.or_else(|| self.event_source_worktree(source_session_id, cx));
        let is_remote = monocode_core::remote::parse_remote_path(&cwd).is_some();
        let store = self.store.clone();
        let client = self.remote.clone();
        *self.fan_out_sources.entry(source_session_id).or_insert(0) += 1;
        self.navigation_revision += 1;
        let revision = self.navigation_revision;
        let work = cx.background_executor().spawn(async move {
            let checkout = if per_model_worktree || replace_source_with_first {
                Checkout::independent(&store, &client, source_session_id, &cwd, source_worktree.as_deref())?
            } else {
                Checkout::Existing { path: source_worktree, workspace: source_workspace_id.filter(|_| is_remote) }
            };
            Ok::<_, String>(defaults.into_iter().map(|(name, defaults)| {
                defaults.and_then(|defaults| {
                    // The source draft's thread directory is deleted on replacement.
                    checkout.create_session(&store, defaults, &cwd, &attachments, !is_remote || replace_source_with_first)
                }).map_err(|error| format!("{name}: {error}"))
            }).collect::<Vec<_>>())
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(count) = this.fan_out_sources.get_mut(&source_session_id) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        this.fan_out_sources.remove(&source_session_id);
                    }
                }
                let errors = Rc::new(RefCell::new(Vec::new()));
                let results = result.unwrap_or_else(|error| {
                    errors.borrow_mut().push(error);
                    Vec::new()
                });
                let active = this.workspace.active;
                let can_focus = this.navigation_revision == revision && active == Some(source_session_id);
                let mut focus = None;
                let mut replaced = None;
                for (index, result) in results.into_iter().enumerate() {
                    let (summary, settings, attachments) = match result {
                        Ok(created) => created,
                        Err(error) => {
                            errors.borrow_mut().push(error);
                            continue;
                        }
                    };
                    let id = summary.id;
                    let remote = monocode_core::remote::parse_remote_path(&summary.cwd).is_some();
                    let view = this.register_event_session(summary, settings, cx);
                    if remote {
                        this.watch_fan_out_creation(&view, errors.clone(), cx);
                    }
                    let source_tab = this.workspace.tab_of(source_session_id);
                    if replace_source_with_first && index == 0
                        && let Some(tab) = source_tab
                        && this.can_replace_fan_out_draft(source_session_id, cx)
                    {
                        this.workspace.swap_session(source_session_id, id);
                        if let Some(next) = this.workspace.tab_of(id) {
                            this.replace_title_tab_key(tab, next);
                        }
                        replaced = Some(id);
                    } else if (replace_source_with_first && index == 1 && replaced.is_some())
                        || (!replace_source_with_first && index == 0 && can_focus
                            && !this.app_view_open() && this.settings.is_none() && source_tab.is_some())
                    {
                        let before = this.active_leaves();
                        this.workspace.place(id, replaced.unwrap_or(source_session_id), Edge::Right);
                        if can_focus {
                            this.begin_pane_motion(before, cx);
                            this.fit_sidebar(cx);
                        }
                    } else {
                        this.workspace.open(id);
                        let scope = this.worktree_focus.get(&view.read(cx).summary.cwd)
                            .map_or_else(|| view.read(cx).summary.cwd.clone(), |f| f.path.clone());
                        this.workspace.tab_workspaces.insert(id, scope);
                    }
                    focus.get_or_insert(id);
                    let prompt = prompt.clone();
                    let fork_context = fork_context.clone();
                    view.update(cx, |view, cx| {
                        view.defer_history_action(move |view, cx| {
                            if let Some(seed) = fork_context {
                                view.apply_fork_context(seed, cx);
                            }
                            view.submit_fan_out_prompt(prompt, attachments, cx);
                        }, cx);
                    });
                }
                if let Some(focus) = focus.filter(|_| can_focus) {
                    this.activate_session(focus, window, cx);
                } else {
                    this.workspace.active = active;
                    this.persist(cx);
                }
                if replaced.is_some() {
                    this.discard_draft_session(source_session_id, cx);
                } else if replace_source_with_first && !errors.borrow().is_empty() {
                    if let Some(view) = this.sessions.get(&source_session_id).cloned() {
                        view.update(cx, |view, cx| {
                            view.restore_fan_out_draft(
                                prompt.clone(),
                                restore_attachments,
                                restore_targets,
                                fork_context.clone(),
                                cx,
                            );
                        });
                    }
                }
                this.report_fan_out_errors(&errors.borrow());
                this.invalidate_chrome(cx);
                cx.notify();
            });
        }).detach();
    }

    fn can_replace_fan_out_draft(&self, id: i64, cx: &App) -> bool {
        self.session_summaries.contains_key(&id) && !self.deleting.contains(&id) && {
            let metadata = self.session_metadata(id, cx);
            !metadata.summary.has_messages && !metadata.busy && !metadata.has_saved_draft()
                && self.sessions.get(&id).is_none_or(|view| view.read(cx).input.read(cx).content.is_empty())
        }
    }

    pub(super) fn discard_draft_session(&mut self, id: i64, cx: &mut Context<Self>) {
        self.deleting.insert(id);
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move { Store::delete_shared(&store, id) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.deleting.remove(&id);
                match result {
                    Ok(()) => this.forget_session(id, cx),
                    Err(error) => this.error = Some(error),
                }
                this.invalidate_chrome(cx);
                cx.notify();
            });
        }).detach();
    }

    fn report_fan_out_errors(&mut self, errors: &[String]) {
        if !errors.is_empty() {
            let heading = t("Could not start all model comparisons");
            self.error = Some(format!("{heading}\n{}", errors.join("\n")));
        }
    }

    fn watch_fan_out_creation(
        &mut self,
        view: &Entity<Conversation>,
        errors: Rc<RefCell<Vec<String>>>,
        cx: &mut Context<Self>,
    ) {
        // Paseo creates the agent (and any worktree) on first send. A failed
        // first turn with a bound agent is a turn failure, not a create failure.
        let mut started = false;
        let mut errors = Some(errors);
        self.observations.push(cx.subscribe(view, move |this, view, _: &SessionChanged, cx| {
            let chat = view.read(cx);
            if chat.busy {
                started = true;
                return;
            }
            if !started {
                return;
            }
            let Some(errors) = errors.take() else { return };
            let (ready, outcome) = chat.external_outcome(cx);
            if ready {
                return;
            }
            let id = chat.summary.id;
            let model = chat.settings.model.clone().unwrap_or_else(|| chat.summary.provider.clone());
            let store = this.store.clone();
            let work = cx.background_executor().spawn(async move {
                let binding = locked(&store)?.remote_session(id)?;
                Ok::<_, String>(binding.is_some_and(|binding| binding.session_id.is_none()))
            });
            cx.spawn(async move |this, cx| {
                if let Ok(true) = work.await && let Some(status) = outcome.lines().next() {
                    errors.borrow_mut().push(format!("{model}: {status}"));
                    let _ = this.update(cx, |this, cx| {
                        this.report_fan_out_errors(&errors.borrow());
                        cx.notify();
                    });
                }
            }).detach();
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pickers::FanOutTarget;
    use gpui::TestAppContext;

    struct GitFixture(PathBuf);

    impl GitFixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(monocode_core::mono::new_id());
            let repo = root.join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            for args in [
                &["init"][..],
                &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-m", "Fixture"],
            ] {
                let output = std::process::Command::new("git").args(args).current_dir(&repo).output().unwrap();
                assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            }
            Self(root)
        }
    }

    impl Drop for GitFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[gpui::test]
    fn replacing_a_draft_fans_out_all_models_with_separate_worktrees_and_fork_context(cx: &mut TestAppContext) {
        use crate::conversation::ForkContextSeed;
        use gpui::VisualTestContext;

        let fixture = GitFixture::new();
        let repo = fixture.0.join("repo");
        let cwd = repo.to_string_lossy().into_owned();
        let (window, _, _) = super::super::tests::window(cx);
        let (source, tab_index) = window.update(cx, |shell, w, cx| {
            let summary = locked(&shell.store).unwrap().create("codex", &cwd).unwrap();
            let source = summary.id;
            shell.add(summary, cx);
            shell.open(source, w, cx);
            let tab_index = shell.workspace.tabs.iter().position(|&id| id == source).unwrap();
            shell.fan_out_prompt(FanOutPrompt {
                source_session_id: source,
                cwd: cwd.clone(),
                source_workspace_id: None,
                source_worktree_cwd: None,
                replace_source_with_first: true,
                prompt: "/compact".into(),
                attachments: Vec::new(),
                targets: ["first", "second", "third"].map(|model| FanOutTarget {
                    kind: Kind::Codex, model: Some(model.into()),
                }).to_vec(),
                per_model_worktree: true,
                fork_context: Some(ForkContextSeed {
                    title: Some("Source".into()),
                    text: "Context through the selected turn".into(),
                    item_count: 2,
                    source_provider: "codex".into(),
                    is_remote_paseo: false,
                }),
            }, cx);
            (source, tab_index)
        }).unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        let ids = window.update(visual, |shell, _, cx| {
            let ids = ["first", "second", "third"].map(|model| {
                *shell.sessions.iter().find(|(_, chat)| chat.read(cx).settings.model.as_deref() == Some(model)).unwrap().0
            });
            assert_eq!(shell.workspace.tabs[tab_index], ids[0]);
            let panes = shell.workspace.layout(ids[0]).leaves();
            assert_eq!(panes.iter().map(|pane| pane.id).collect::<Vec<_>>(), ids[..2]);
            assert!(panes[0].rect.x < panes[1].rect.x);
            assert_eq!(shell.workspace.tab_of(ids[2]), Some(ids[2]));
            assert!(!shell.session_summaries.contains_key(&source));
            let store = locked(&shell.store).unwrap();
            assert!(!store.sessions().unwrap().iter().any(|s| s.id == source));
            let worktrees: HashSet<_> = ids.iter().map(|id| {
                let chat = shell.sessions[id].read(cx);
                let path = chat.settings.worktree_cwd.clone().unwrap();
                assert_ne!(PathBuf::from(&path), repo);
                assert!(PathBuf::from(&path).is_dir());
                path
            }).collect();
            assert_eq!(worktrees.len(), 3);
            ids
        }).unwrap();
        for id in ids {
            window.update(visual, |shell, w, cx| {
                shell.open(id, w, cx);
            }).unwrap();
            visual.run_until_parked();
            assert!(visual.debug_bounds("fork-context-chip").is_some());
        }
        let status = std::process::Command::new("git").args(["status", "--porcelain"])
            .current_dir(&repo).output().unwrap();
        assert!(status.status.success() && status.stdout.is_empty());
    }

    #[gpui::test]
    fn shared_fan_out_inherits_the_local_worktree_and_paseo_workspace(cx: &mut TestAppContext) {
        use serde_json::json;

        let (window, _, source) = super::super::tests::window(cx);
        window.update(cx, |shell, _, cx| {
            let project = locked(&shell.store).unwrap().remember_remote_project(
                "fan-out-host", &json!({"id":"p","cwd":"/repo"}),
            ).unwrap();
            let summary = locked(&shell.store).unwrap().create("codex", &project.key).unwrap();
            let remote_source = summary.id;
            shell.add(summary, cx);
            for (id, cwd, workspace, worktree, model) in [
                (source, "/work/monocode", None, Some("/work/linked-tree"), "local-child"),
                (remote_source, project.key.as_str(), Some("original-workspace"), None, "remote-child"),
            ] {
                shell.fan_out_prompt(FanOutPrompt {
                    source_session_id: id,
                    cwd: cwd.into(),
                    source_workspace_id: workspace.map(str::to_owned),
                    source_worktree_cwd: worktree.map(str::to_owned),
                    replace_source_with_first: false,
                    prompt: "/compact".into(),
                    attachments: Vec::new(),
                    targets: vec![FanOutTarget { kind: Kind::Codex, model: Some(model.into()) }],
                    per_model_worktree: false,
                    fork_context: None,
                }, cx);
            }
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |shell, _, cx| {
            let store = locked(&shell.store).unwrap();
            for (model, workspace, worktree) in [
                ("local-child", None, Some("/work/linked-tree")),
                ("remote-child", Some("original-workspace"), None),
            ] {
                let (&id, _) = shell.sessions.iter().find(|(_, chat)| {
                    chat.read(cx).settings.model.as_deref() == Some(model)
                }).unwrap();
                let settings = store.agent_settings(id).unwrap().unwrap();
                assert_eq!(settings.worktree_cwd.as_deref(), worktree);
                assert_eq!(settings.remote_workspace_id.as_deref(), workspace);
                assert!(settings.remote_worktree.is_none());
            }
        }).unwrap();
    }

    #[test]
    fn local_fan_out_copies_attachments_into_each_child_before_deleting_source() {
        let fixture = GitFixture::new();
        let store = Arc::new(Mutex::new(Store::open(&fixture.0.join("store.sqlite")).unwrap()));
        let (source, source_file, children) = {
            let store = locked(&store).unwrap();
            let source = store.create("codex", "/repo").unwrap().id;
            let dir = store.thread_attachments_dir(source).unwrap().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            let source_file = dir.join("notes.txt");
            std::fs::write(&source_file, "The original message attachment").unwrap();
            let children = [0, 1].map(|_| store.create("codex", "/repo").unwrap().id);
            (source, source_file, children)
        };
        let copies = children.map(|id| {
            copy_session_attachments(&store, id, std::slice::from_ref(&source_file)).unwrap()[0].clone()
        });
        Store::delete_shared(&store, source).unwrap();
        assert!(!source_file.exists());
        for (id, copy) in children.into_iter().zip(&copies) {
            let dir = locked(&store).unwrap().thread_attachments_dir(id).unwrap().unwrap();
            assert_eq!(copy, &dir.join("notes.txt"));
            assert_eq!(std::fs::read_to_string(copy).unwrap(), "The original message attachment");
        }
        assert_ne!(copies[0], copies[1]);
    }

    #[gpui::test]
    fn fan_out_splits_right_and_opens_a_tab_despite_one_model_failure(cx: &mut TestAppContext) {
        let fixture = GitFixture::new();
        let cwd = fixture.0.join("repo").to_string_lossy().into_owned();
        let (window, _, _) = super::super::tests::window(cx);
        let source = window.update(cx, |shell, w, cx| {
            let summary = locked(&shell.store).unwrap().create("codex", &cwd).unwrap();
            let source = summary.id;
            shell.add(summary, cx);
            shell.open(source, w, cx);
            shell.workspace.preferences.default_agent_preset = Some("invalid".into());
            shell.workspace.preferences.agent_presets.push(crate::settings::AgentPreset {
                id: "invalid".into(),
                name: "Invalid preset".into(),
                provider: "codex".into(),
                model: "invalid-model".into(),
                mode_id: "invalid-mode".into(),
                thinking_option_id: None,
                feature_values: HashMap::new(),
                notes: String::new(),
                extra: HashMap::new(),
            });
            shell.sessions[&source].update(cx, |_, cx| cx.emit(FanOutPrompt {
                source_session_id: source,
                cwd: cwd.clone(),
                source_workspace_id: None,
                source_worktree_cwd: None,
                replace_source_with_first: false,
                fork_context: None,
                prompt: "/compact".into(),
                attachments: Vec::new(),
                targets: [(Kind::Claude, "second"), (Kind::Codex, "invalid-model"), (Kind::Codex, "fourth")]
                    .into_iter().map(|(kind, model)| FanOutTarget { kind, model: Some(model.into()) }).collect(),
                per_model_worktree: true,
            }));
            source
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |shell, _, cx| {
            let split = shell.workspace.active.unwrap();
            let panes = shell.workspace.layout(shell.workspace.tab_of(source).unwrap()).leaves();
            assert_eq!(panes.iter().map(|pane| pane.id).collect::<Vec<_>>(), [source, split]);
            assert!(panes[0].rect.x < panes[1].rect.x);
            let fourth = shell.workspace.tabs.iter().copied().find(|id| {
                shell.sessions.get(id).is_some_and(|chat| chat.read(cx).settings.model.as_deref() == Some("fourth"))
            }).unwrap();
            assert_ne!(shell.workspace.tab_of(fourth), shell.workspace.tab_of(source));
            let chat = shell.sessions[&split].read(cx);
            assert_eq!(chat.summary.provider, "claude");
            assert_eq!(chat.settings.model.as_deref(), Some("second"));
            let worktrees = [split, fourth].map(|id| {
                let chat = shell.sessions[&id].read(cx);
                assert_eq!(chat.input.read(cx).content, "/compact");
                let path = chat.settings.worktree_cwd.clone().unwrap();
                assert!(PathBuf::from(&path).is_dir());
                path
            });
            assert_ne!(worktrees[0], worktrees[1]);
            assert!(shell.error.as_deref().unwrap().contains("invalid-model: Unsupported preset"));
            assert_eq!(locked(&shell.store).unwrap().sessions().unwrap().iter().filter(|row| row.cwd == cwd).count(), 3);
        }).unwrap();
    }
}
