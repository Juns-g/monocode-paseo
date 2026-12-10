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
    ) -> Result<(Session, Settings), String> {
        let path = match self {
            Self::Existing { path, .. } => path.clone(),
            _ => None,
        };
        let (summary, mut settings) = defaults.create(&*locked(store)?, cwd, path)?;
        let id = summary.id;
        let configure = || -> Result<_, String> {
            match self {
                Self::Existing { workspace: None, .. } => return Ok(settings),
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
            Ok(settings)
        };
        match configure() {
            Ok(settings) => Ok((summary, settings)),
            Err(error) => {
                if let Err(cleanup) = Store::delete_shared(store, id) {
                    return Err(format!("{error}\n{cleanup}"));
                }
                Err(error)
            }
        }
    }
}

impl Shell {
    pub(super) fn fan_out_prompt(&mut self, req: FanOutPrompt, cx: &mut Context<Self>) {
        let FanOutPrompt { source_session_id, cwd, prompt, attachments, targets, per_model_worktree, .. } = req;
        if targets.is_empty() {
            return;
        }
        let defaults: Vec<_> = targets.into_iter().map(|target| {
            let name = target.model.clone().unwrap_or_else(|| target.kind.label().into());
            (name, self.event_session_defaults(target.kind, target.model, &cwd, cx))
        }).collect();
        let source_worktree = self.event_source_worktree(source_session_id, cx);
        let store = self.store.clone();
        let client = self.remote.clone();
        let revision = self.navigation_revision;
        let work = cx.background_executor().spawn(async move {
            let checkout = if per_model_worktree {
                Checkout::independent(&store, &client, source_session_id, &cwd, source_worktree.as_deref())?
            } else {
                Checkout::Existing { path: source_worktree, workspace: None }
            };
            Ok::<_, String>(defaults.into_iter().map(|(name, defaults)| {
                defaults.and_then(|defaults| checkout.create_session(&store, defaults, &cwd))
                    .map_err(|error| format!("{name}: {error}"))
            }).collect::<Vec<_>>())
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let errors = Rc::new(RefCell::new(Vec::new()));
                let results = result.unwrap_or_else(|error| {
                    errors.borrow_mut().push(error);
                    Vec::new()
                });
                let active = this.workspace.active;
                let can_focus = this.navigation_revision == revision && active == Some(source_session_id);
                let mut focus = None;
                for (index, result) in results.into_iter().enumerate() {
                    let (summary, settings) = match result {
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
                    if index == 0 && can_focus && !this.app_view_open() && this.settings.is_none()
                        && this.workspace.tab_of(source_session_id).is_some()
                    {
                        let before = this.active_leaves();
                        this.workspace.split(id, SplitDir::Right);
                        this.begin_pane_motion(before, cx);
                        this.fit_sidebar(cx);
                    } else {
                        this.workspace.open(id);
                        let scope = this.worktree_focus.get(&view.read(cx).summary.cwd)
                            .map_or_else(|| view.read(cx).summary.cwd.clone(), |f| f.path.clone());
                        this.workspace.tab_workspaces.insert(id, scope);
                    }
                    focus.get_or_insert(id);
                    let prompt = prompt.clone();
                    let attachments = attachments.clone();
                    view.update(cx, |view, cx| {
                        view.defer_history_action(move |view, cx| {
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
                this.report_fan_out_errors(&errors.borrow());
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
