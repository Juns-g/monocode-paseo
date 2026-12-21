//! RemoteSession.tsx's host observation and composer restrictions.
use super::*;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub(super) struct PendingRewind {
    pub(super) message_id: String,
    pub(super) text: String,
    /// False when the original prompt has image attachments or was truncated at 32 KB;
    /// destructive modes ("conversation" / "both") are disabled to prevent content loss.
    pub(super) can_restore_prompt: bool,
    pub(super) focus: gpui::FocusHandle,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) client: Option<Arc<monocode_core::remote::Connections>>,
    clock: Option<gpui::Task<()>>,
    pub(super) refreshing: bool,
    refresh_seq: u64,
    /// A `view` acknowledgement is in flight; `viewed_at` throttles repeats.
    viewing: bool,
    viewed_at: Option<std::time::Instant>,
    pub(super) first_content_trace: Option<std::time::Instant>,
    pub(super) pending: bool,
    pub(super) online: bool,
    pub(super) provider_subagent: bool,
    /// A send rejected only because a turn is running; not a remote command.
    send_blocked_notice: bool,
    pub(super) unbound: bool,
    pub(super) workspace_choices: Vec<Value>,
    pub(super) worktree_info: Option<Value>,
    pub(super) worktree_info_at: Option<std::time::Instant>,
    pub(super) worktree_info_loading: bool,
    pub(super) worktree_form: std::cell::RefCell<Option<gpui::WeakEntity<PaseoWorktreeForm>>>,
    error: Option<String>,
    send_error: Option<String>,
    rejected: Option<Value>,
    snapshot: Option<Value>,
    pub(super) capabilities: std::collections::HashSet<String>,
    pub(super) side_question_target: Option<(String, String)>,
    pub(super) paseo_target: Option<(Arc<monocode_core::remote::Connections>, String, String)>,
    pub(super) background_work: background_work::State,
    pub(super) workspace_id: Option<String>,
    pub(super) session_metrics: Vec<monocode_core::agent::PaseoMetric>,
    pub(super) rewind_modes: Vec<String>,
    pub(super) rewinding: bool,
    pub(super) rewind_confirm: Option<PendingRewind>,
    pub(super) next_input: next_input::State,
    pub(super) descendants: paseo_descendants::State,
    resync_after_refresh: bool,
}

pub(super) enum PaseoWorktreeEvent {
    Confirmed(monocode_core::agent::RemoteWorktreeSpec),
}

pub(super) struct PaseoWorktreeForm {
    pub(super) branch_input: Entity<input::Input>,
    pub(super) branches: Vec<String>,
    pub(super) base_branch: Option<String>,
    pub(super) error: Option<String>,
    _submitted: Subscription,
    _changed: Subscription,
}

impl EventEmitter<PaseoWorktreeEvent> for PaseoWorktreeForm {}

impl PaseoWorktreeForm {
    pub(super) fn new(
        worktree_info: Option<&Value>,
        current: Option<&monocode_core::agent::RemoteWorktreeSpec>,
        cx: &mut Context<Self>,
    ) -> Self {
        let branch_input = cx.new(|cx| {
            let mut field = input::Input::field(
                "New Paseo worktree branch",
                crate::i18n::t("留空由 Paseo 自动命名，如 feat/login"),
                content(0.4),
                cx,
            );
            if let Some(existing) = current.and_then(|s| s.branch_name.as_deref()) {
                field.set_text(existing.to_owned(), cx);
            }
            field
        });
        let submitted = cx.subscribe(&branch_input, |this, _, _: &input::Submitted, cx| {
            this.confirm(cx);
        });
        let changed = cx.subscribe(&branch_input, |this, _, _: &input::Changed, cx| {
            if this.error.take().is_some() {
                cx.notify();
            }
        });
        let (branches, default_base) = Self::extract_branches(worktree_info);
        let base_branch = current
            .and_then(|s| s.base_branch.clone())
            .filter(|b| !b.trim().is_empty())
            .or(default_base);
        Self {
            branch_input,
            branches,
            base_branch,
            error: None,
            _submitted: submitted,
            _changed: changed,
        }
    }

    fn extract_branches(worktree_info: Option<&Value>) -> (Vec<String>, Option<String>) {
        let current_branch = worktree_info
            .and_then(|info| info["currentBranch"].as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let mut branches: Vec<String> = worktree_info
            .and_then(|info| info["branches"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| {
                v.as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
            })
            .collect();
        if let Some(curr) = &current_branch
            && !branches.contains(curr)
        {
            branches.insert(0, curr.clone());
        }
        let default_base = current_branch.or_else(|| branches.first().cloned());
        (branches, default_base)
    }

    pub(super) fn set_worktree_info(&mut self, info: &Value, cx: &mut Context<Self>) {
        let (branches, default_base) = Self::extract_branches(Some(info));
        self.branches = branches;
        if self.base_branch.is_none() {
            self.base_branch = default_base;
        }
        cx.notify();
    }

    pub(super) fn focus(&self, cx: &gpui::App) -> gpui::FocusHandle {
        self.branch_input.focus_handle(cx)
    }

    pub(super) fn valid_branch_name(name: &str) -> bool {
        !name.is_empty()
            && name.len() <= 128
            && !name.starts_with('/')
            && !name.ends_with('/')
            && !name.ends_with(".lock")
            && !name.contains("..")
            && !name
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
    }

    pub(super) fn confirm(&mut self, cx: &mut Context<Self>) -> bool {
        let raw_branch = self.branch_input.read(cx).content.trim().to_owned();
        if !raw_branch.is_empty() && !Self::valid_branch_name(&raw_branch) {
            self.error = Some("分支名称格式无效，请检查后重试。".into());
            cx.notify();
            return false;
        }
        let branch_name = (!raw_branch.is_empty()).then_some(raw_branch);
        let base_branch = self
            .base_branch
            .clone()
            .filter(|b| !b.trim().is_empty() && Self::valid_branch_name(b));
        cx.emit(PaseoWorktreeEvent::Confirmed(
            monocode_core::agent::RemoteWorktreeSpec {
                action: "branch-off".into(),
                branch_name,
                base_branch: base_branch.clone(),
                ref_name: base_branch,
            },
        ));
        true
    }
}

impl Render for PaseoWorktreeForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected_base = self.base_branch.clone();
        div()
            .id("paseo-worktree-form")
            .debug_selector(|| "paseo-worktree-form".into())
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(content(0.9))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(content(0.5))
                    .child(crate::i18n::t("新建 Paseo Git Worktree")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.65))
                            .child(crate::i18n::t("新分支名称（可选）")),
                    )
                    .child(
                        div()
                            .id("paseo-worktree-branch-input")
                            .debug_selector(|| "paseo-worktree-branch-input".into())
                            .px(px(8.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(content(0.15))
                            .bg(content(0.04))
                            .child(self.branch_input.clone()),
                    ),
            )
            .when(!self.branches.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.65))
                                .child(crate::i18n::t("基线分支")),
                        )
                        .child(
                            div()
                                .id("paseo-worktree-base-list")
                                .max_h(px(140.))
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .children(self.branches.iter().enumerate().map(|(ix, branch)| {
                                    let branch_name = branch.clone();
                                    let branch_for_click = branch.clone();
                                    let branch_for_selector = branch.clone();
                                    let is_selected =
                                        selected_base.as_deref() == Some(branch.as_str());
                                    div()
                                        .id(("paseo-base-branch", ix))
                                        .debug_selector(move || {
                                            format!("paseo-base-branch-{branch_for_selector}")
                                        })
                                        .px(px(8.))
                                        .py(px(4.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .when(is_selected, |row| row.bg(content(0.08)))
                                        .hover(|row| row.bg(content(0.06)))
                                        .child(icon("git-branch", 12.).text_color(content(0.6)))
                                        .child(div().flex_1().truncate().child(branch_name))
                                        .when(is_selected, |row| {
                                            row.child(icon("check", 12.).text_color(content(0.9)))
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.base_branch = Some(branch_for_click.clone());
                                            cx.notify();
                                        }))
                                })),
                        ),
                )
            })
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .debug_selector(|| "paseo-worktree-error".into())
                        .text_size(px(11.))
                        .text_color(tint(AMBER_400, 0.95))
                        .child(err),
                )
            })
            .child(
                div().flex().justify_end().pt(px(2.)).child(
                    crate::settings::widgets::secondary_button(
                        "paseo-worktree-confirm",
                        crate::i18n::t("确定"),
                        true,
                        false,
                    )
                    .debug_selector(|| "paseo-worktree-confirm".into())
                    .child(crate::i18n::t("确定"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm(cx);
                    })),
                ),
            )
    }
}
impl State {
    fn legacy_recovery_error(&self) -> Option<&str> {
        self.rejected.as_ref().filter(|rejected| rejected["legacyRecovery"] == true)
            .map(|rejected| rejected["error"].as_str().unwrap_or("Older pending requests could not be linked to one conversation. Open the original desktop to recover them."))
    }
}

/// Shared by the initial Conversation worker and the read-only switch probe.
/// No view/clearAttention, model or filesystem command is dispatched here.
pub(crate) struct OpenHistory {
    remote: monocode_core::store::RemoteSession,
    settings: monocode_core::agent::Settings,
    follow_ups: Option<monocode_core::follow_up::State>,
    snapshot: Option<Value>,
    history: Option<(
        crate::transcript::PreparedHistory,
        HashMap<usize, monocode_core::agent::TurnInfo>,
        Vec<Option<crate::transcript::PaseoForkRow>>,
    )>,
    /// A `paseo.history-pages` host's window: its blocks' rows and older cursor.
    window: Option<PagedWindow>,
    descriptor: Option<Value>,
    workspace_choices: Option<Vec<Value>>,
    pub(crate) timings: Value,
    machine_id: String,
    pending_registration: bool,
}
pub(crate) struct PagedWindow {
    pub(crate) layout: crate::transcript::WindowLayout,
    pub(crate) before: Option<i64>,
    pub(crate) pager: Option<crate::transcript::PaseoHistoryPager>,
}

pub(crate) fn paseo_fork_rows(
    snapshot: &Value,
    layout: &crate::transcript::WindowLayout,
) -> Vec<Option<crate::transcript::PaseoForkRow>> {
    let mut rows = Vec::new();
    for (block, (id, len)) in snapshot["session"]["blocks"].as_array().into_iter().flatten().zip(layout) {
        if *len == 0 {
            continue;
        }
        let cursor = block.get("paseoCursor").and_then(|cursor| {
            Some((cursor["epoch"].as_str()?.to_owned(), cursor["seq"].as_u64()?))
        });
        let assistant_id = (block["role"] == "assistant")
            .then(|| block["paseoMessageId"].as_str().filter(|id| !id.trim().is_empty()).map(str::to_owned))
            .flatten();
        let start = id.rsplit_once(':').and_then(|(_, seq)| seq.parse().ok());
        rows.resize_with(rows.len() + len - 1, || None);
        rows.push(Some(crate::transcript::PaseoForkRow { cursor, assistant_id, start }));
    }
    rows
}

impl PagedWindow {
    pub(crate) fn from_snapshot(
        snapshot: &Value,
        client: &Arc<monocode_core::remote::Connections>,
        machine: &str,
        environment: &str,
        session: &str,
    ) -> Result<Self, String> {
        let host = &snapshot["session"]["historyWindow"];
        Ok(Self {
            layout: monocode_core::store::Store::remote_window_layout(snapshot)?,
            before: host["before"].as_i64(),
            pager: host["epoch"].as_str().map(|epoch| {
                history_pager(
                    client.clone(),
                    machine.into(),
                    environment.into(),
                    session.into(),
                    epoch.into(),
                )
            }),
        })
    }
}
/// Reads the pages above a paged Paseo window. Pages belong to one `epoch`;
/// the host rejects a stale one, which surfaces as the pager's error.
fn history_pager(
    client: Arc<monocode_core::remote::Connections>,
    machine: String,
    environment: String,
    session: String,
    epoch: String,
) -> crate::transcript::PaseoHistoryPager {
    (epoch.clone(), Arc::new(move |before| {
        let page = client.request(
            &machine,
            "sessions.historyBefore",
            json!({"sessionId":session,"epoch":epoch,"before":before,"limit":100}),
        )?;
        if page["epoch"].as_str().is_some_and(|reply| reply != epoch) {
            return Err("Paseo history changed; reopen this conversation".into());
        }
        let mut wrapper = json!({"session":{"blocks":page["blocks"]}});
        monocode_core::remote::attachments::qualify_snapshot(&mut wrapper, &environment, &session);
        let (history, turns) = monocode_core::store::Store::project_remote_history(&wrapper)?;
        let layout = monocode_core::store::Store::remote_window_layout(&wrapper)?;
        let boundaries = paseo_fork_rows(&wrapper, &layout);
        Ok((monocode_core::store::HistoryPage {
            rows: history.rows,
            turns,
            before: page["before"].as_i64(),
        }, boundaries))
    }))
}
struct OpenTimings {
    started: std::time::Instant,
    phase: std::time::Instant,
    values: serde_json::Map<String, Value>,
}
impl OpenTimings {
    fn new() -> Self {
        let now = std::time::Instant::now();
        Self {
            started: now,
            phase: now,
            values: Default::default(),
        }
    }
    fn mark(&mut self, key: &str) {
        self.values.insert(
            key.into(),
            json!(self.phase.elapsed().as_secs_f64() * 1000.),
        );
        self.phase = std::time::Instant::now();
    }
    fn finish(mut self) -> Value {
        self.values.insert(
            "backgroundMs".into(),
            json!(self.started.elapsed().as_secs_f64() * 1000.),
        );
        Value::Object(self.values)
    }
}
/// The message a rejected outbox can put back in the composer; settings-only rejections have none.
fn rejected_message(rejected: &Value) -> Option<&Value> {
    rejected["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|command| matches!(command["type"].as_str(), Some("send" | "draft" | "compact")))
}
/// Best-effort `view` acknowledgement: the host clears the conversation's attention.
fn dispatch_remote_view(
    client: &monocode_core::remote::Connections,
    machine: &str,
    session: &str,
    id: i64,
) {
    let begin = std::time::Instant::now();
    let result = client.request(
        machine,
        "commands.dispatch",
        json!({"type":"view", "sessionId":session, "commandId":monocode_core::mono::new_id()}),
    );
    if std::env::var_os("MONOCODE_NATIVE_TRACE").is_some() {
        eprintln!(
            "native remote-view {}",
            json!({"session":id,"elapsedMs":begin.elapsed().as_secs_f64()*1000.,"ok":result.is_ok()})
        );
    }
}
pub(crate) fn prepare_remote_open(
    store: &Database,
    id: i64,
    known: Option<Value>,
    client: Option<Arc<monocode_core::remote::Connections>>,
    initial: bool,
) -> Result<OpenHistory, String> {
    prepare_remote_open_with(store, id, known, client, initial, initial, false, true)
}
/// `paged`: the host is already known to advertise `paseo.history-pages`; an
/// initial open reads that from its own descriptor instead.
/// `register_summary`: when `false`, callers fence registration on their own
/// refresh generation before mutating the Store.
pub(crate) fn prepare_remote_open_with(
    store: &Database,
    id: i64,
    known: Option<Value>,
    client: Option<Arc<monocode_core::remote::Connections>>,
    initial: bool,
    describe: bool,
    paged: bool,
    register_summary: bool,
) -> Result<OpenHistory, String> {
    let mut timings = OpenTimings::new();
    let (mut remote, mut settings, follow_ups) = {
        let store = locked(store)?;
        timings.mark("storeLockWaitMs");
        (
            store
                .remote_session(id)?
                .ok_or("Remote session no longer exists")?,
            store.agent_settings(id)?.unwrap_or_default(),
            if initial {
                Some(store.follow_ups(id)?)
            } else {
                None
            },
        )
    };
    timings.mark("storeReadMs");
    let client = client.ok_or("Remote connections are unavailable")?;
    let machine = remote.machine(&client)?;
    timings.mark("machineMs");
    let descriptor = if describe {
        Some(client.request(&machine.id, "environment.describe", json!({}))?)
    } else {
        None
    };
    timings.mark("describeMs");
    let paged = match &descriptor {
        Some(descriptor) => descriptor["capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|c| c == "paseo.history-pages")),
        None => paged,
    };
    let workspace_choices = if remote.session_id.is_none()
        && descriptor.as_ref().is_some_and(|d| {
            d["capabilities"]
                .as_array()
                .is_some_and(|caps| caps.iter().any(|c| c == "paseo.workspaces"))
        }) {
        Some(
            client
                .request(
                    &machine.id,
                    "paseo.workspaces",
                    json!({"projectId":remote.project.project_id}),
                )?
                .as_array()
                .ok_or("Invalid Paseo workspace choices")?
                .clone(),
        )
    } else {
        None
    };
    timings.mark("workspaceChoicesMs");
    let snapshot = remote
        .session_id
        .as_deref()
        .map(|session| client.load_session(&machine.id, session, known.as_ref()))
        .transpose()?;
    timings.mark("syncMs");
    let changed = initial
        || known.as_ref().map(|s| &s["revision"]) != snapshot.as_ref().map(|s| &s["revision"]);
    let mut pending_registration = false;
    if let Some(snapshot) = snapshot.as_ref().filter(|_| changed) {
        if register_summary {
            let store = locked(store)?;
            timings.mark("registerLockWaitMs");
            let summary = store.register_remote_summary(&remote.project, snapshot)?;
            remote = store
                .remote_session(summary.id)?
                .ok_or("Remote session identity is missing")?;
            settings = store.agent_settings(summary.id)?.unwrap_or_default();
        } else {
            pending_registration = true;
        }
    }
    timings.mark("registerMs");
    let mut window = None;
    let history = if changed {
        let qualified = snapshot.as_ref().map(|snapshot| {
            let mut snapshot = snapshot.clone();
            if let Some(id) = remote.session_id.as_deref() {
                monocode_core::remote::attachments::qualify_snapshot(
                    &mut snapshot,
                    &remote.project.environment_id,
                    id,
                );
            }
            snapshot
        });
        let (history, turns) = qualified
            .as_ref()
            .map(monocode_core::store::Store::project_remote_history)
            .transpose()?
            .unwrap_or_default();
        timings.mark("projectionMs");
        if paged && let (Some(snapshot), Some(id)) = (&qualified, &remote.session_id) {
            window = Some(PagedWindow::from_snapshot(
                snapshot,
                &client,
                &machine.id,
                &remote.project.environment_id,
                id,
            )?);
        }
        let boundaries = if let Some(snapshot) = &qualified {
            if let Some(window) = &window {
                paseo_fork_rows(snapshot, &window.layout)
            } else {
                paseo_fork_rows(snapshot, &monocode_core::store::Store::remote_window_layout(snapshot)?)
            }
        } else {
            Vec::new()
        };
        let prepared = crate::transcript::PreparedHistory::new(history.rows, false);
        timings.mark("prepareMs");
        Some((prepared, turns, boundaries))
    } else {
        None
    };
    let rows = history.as_ref().map_or(0, |(h, _, _)| h.row_count());
    let mut timings = timings.finish();
    timings["rows"] = json!(rows);
    Ok(OpenHistory {
        remote,
        settings,
        follow_ups,
        snapshot,
        history,
        window,
        descriptor,
        workspace_choices,
        timings,
        machine_id: machine.id,
        pending_registration,
    })
}

const LOCAL_COMPOSER_COMMANDS: &[&str] = &[
    "plan",
    "draft",
    "compact",
    "operator",
    "orchestrator",
    "orchestrate",
    "mcp",
    "stage",
    "commit",
    "visualize",
    "add-to-folder",
];

fn is_local_composer_command(text: &str) -> bool {
    LOCAL_COMPOSER_COMMANDS
        .iter()
        .any(|command| monocode_core::composer::consume_command(text, command).is_some())
}

impl Conversation {
    pub(super) fn paseo_controls(&self) -> bool {
        self.is_remote()
            && (crate::paseo_host::active()
                || self.remote_state.capabilities.contains("paseo.configure"))
    }
    /// A Paseo conversation still waiting for its first snapshot (the daemon may
    /// be resuming the agent). Same prototype gate as the failed-load retry.
    pub(super) fn paseo_cold_open(&self, cx: &gpui::App) -> bool {
        self.is_remote()
            && self.loading
            && (!self.loaded || self.history_unloaded)
            && self.remote_state.error.is_none()
            && cx
                .try_global::<crate::settings::Preferences>()
                .is_some_and(crate::paseo_host::project_ui)
    }
    pub(super) fn paseo_follow_ups(&self) -> bool {
        self.paseo_controls() && self.remote_state.capabilities.contains("paseo.steer")
    }
    pub(super) fn paseo_workspace_draft(&self) -> bool {
        self.paseo_controls()
            && self.remote_state.unbound
            && !self.summary.has_messages
            && self.remote_state.capabilities.contains("paseo.workspaces")
    }
    pub(super) fn paseo_host_draft(&self, cx: &gpui::App) -> bool {
        self.is_remote()
            && self.remote_state.unbound
            && !self.summary.has_messages
            && cx
                .try_global::<crate::settings::Preferences>()
                .is_some_and(crate::paseo_host::project_ui)
    }
    pub(super) fn is_remote(&self) -> bool {
        self.summary.cwd.starts_with("remote://")
    }
    #[cfg(test)]
    pub(crate) fn set_remote_client(&mut self, client: Arc<monocode_core::remote::Connections>) {
        self.remote_state.client = Some(client);
    }
    #[cfg(test)]
    pub(crate) fn remote_error(&self) -> Option<&str> {
        self.remote_state.error.as_deref()
    }
    pub(crate) fn remote_connection_error(&mut self, error: &str, cx: &mut Context<Self>) {
        if self.is_remote() && !self.busy {
            self.remote_state.online = false;
            self.remote_state.background_work.disconnect();
            self.remote_state.error = Some(error.into());
            self.status = error.into();
            let can_rewind = self.can_paseo_rewind();
            self.transcript
                .update(cx, |v, cx| v.set_paseo_rewind_enabled(can_rewind, cx));
            self.sync_transcript_actions(cx);
            cx.notify();
        }
    }
    pub(super) fn load_remote(&mut self, cx: &mut Context<Self>) {
        if self.remote_state.clock.is_none() && !cfg!(test) {
            self.remote_state.clock = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(3))
                        .await;
                    if this
                        .update(cx, |this, cx| {
                            // Live turns have their own 750 ms sync and control loop.
                            if !this.busy
                                && !this.stopping
                                && !this.remote_state.rewinding
                                && !this.history_unloaded
                            {
                                this.refresh_remote_snapshot(cx);
                            }
                            if !this.history_unloaded && !this.remote_state.unbound {
                                this.refresh_paseo_descendants(false, cx);
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        // Failed Paseo loads retry via the clock/button, not SessionChanged/paint.
        let failed = self.remote_state.error.is_some()
            && cx
                .try_global::<crate::settings::Preferences>()
                .is_some_and(crate::paseo_host::project_ui);
        if (!self.loaded || self.history_unloaded) && !failed {
            self.refresh_remote_snapshot(cx);
        }
    }
    /// A loaded Paseo view the user is looking at acknowledges its host attention.
    /// The initial open already does this; here at most one request is in flight
    /// and a stale index cannot repeat it within `RETRY`. Returns whether it was sent.
    pub(crate) fn mark_remote_viewed(&mut self, cx: &mut Context<Self>) -> bool {
        const RETRY: std::time::Duration = std::time::Duration::from_secs(5);
        if !self.paseo_controls()
            || !self.history_loaded()
            || self.remote_state.viewing
            || self
                .remote_state
                .viewed_at
                .is_some_and(|at| at.elapsed() < RETRY)
        {
            return false;
        }
        let Some(client) = self.remote_state.client.clone() else {
            return false;
        };
        self.remote_state.viewing = true;
        self.remote_state.viewed_at = Some(std::time::Instant::now());
        let store = self.store.clone();
        let id = self.summary.id;
        let work = cx.background_executor().spawn(async move {
            let remote = locked(&store)?
                .remote_session(id)?
                .ok_or("Remote session no longer exists")?;
            let session = remote.session_id.clone().ok_or("Unbound remote draft")?;
            let machine = remote.machine(&client)?;
            dispatch_remote_view(&client, &machine.id, &session, id);
            Ok::<(), String>(())
        });
        cx.spawn(async move |this, cx| {
            let _ = work.await;
            let _ = this.update(cx, |this, _| this.remote_state.viewing = false);
        })
        .detach();
        true
    }
    /// Shell tests: a loaded Paseo view whose acknowledgement cannot reach any host.
    #[cfg(test)]
    pub(crate) fn mark_paseo_loaded_for_test(&mut self) {
        self.summary.cwd = "remote://shell-test/project".into();
        self.loaded = true;
        self.remote_state
            .capabilities
            .insert("paseo.configure".into());
        self.remote_state.client = Some(Arc::new(monocode_core::remote::Connections::new(
            "/nonexistent/monocode-shell-test",
        )));
    }
    /// Re-syncs an open idle view now so a host-started turn attaches without waiting for the 3 s clock.
    pub(crate) fn nudge_remote_observation(&mut self, cx: &mut Context<Self>) {
        if self.is_remote()
            && self.history_loaded()
            && !self.busy
            && !self.stopping
            && !self.remote_state.refreshing
        {
            self.refresh_remote_snapshot(cx);
        }
    }
    pub(super) fn refresh_remote_snapshot(&mut self, cx: &mut Context<Self>) {
        if self.remote_state.refreshing || self.busy || self.stopping {
            return;
        }
        self.remote_state.refreshing = true;
        self.remote_state.refresh_seq = self.remote_state.refresh_seq.wrapping_add(1);
        let refresh_seq = self.remote_state.refresh_seq;
        let initial = !self.loaded || self.history_unloaded;
        let generation = self.submission_generation;
        self.loading = initial;
        let store = self.store.clone();
        let id = self.summary.id;
        let reconnecting = !self.remote_state.online;
        let known = if reconnecting { None } else { self.remote_state.snapshot.clone() };
        if self.remote_state.client.is_none() {
            self.remote_state.client = monocode_core::remote::default_connections().ok();
        }
        let client = self.remote_state.client.clone();
        let view_client = client.clone();
        let started = std::time::Instant::now();
        let paged = self
            .remote_state
            .capabilities
            .contains("paseo.history-pages");
        let work = cx.background_executor().spawn(async move {
            prepare_remote_open_with(&store, id, known, client, initial, initial || reconnecting, paged, false)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let notification = result.as_ref().ok().and_then(|loaded| {
                let paseo = crate::paseo_host::active()
                    || loaded.descriptor.as_ref().is_some_and(|d| {
                        d["capabilities"].as_array().is_some_and(|caps| {
                            caps.iter().any(|c| c == "paseo.configure")
                        })
                    });
                if !initial || !paseo {
                    return None;
                }
                Some((
                    view_client.clone()?,
                    loaded.machine_id.clone(),
                    loaded.remote.session_id.clone()?,
                ))
            });
            let notified = notification.is_some();
            let installed = this.update(cx, |this, cx| {
                let current_refresh = this.remote_state.refresh_seq == refresh_seq;
                if current_refresh {
                    this.remote_state.refreshing = false;
                    this.loading = false;
                }
                if !current_refresh
                    || this.busy
                    || this.stopping
                    || this.submission_generation != generation
                {
                    return false;
                }
                if notified {
                    this.remote_state.viewed_at = Some(std::time::Instant::now());
                }
                match result {
                    Ok(OpenHistory {
                        mut remote,
                        mut settings,
                        follow_ups,
                        snapshot,
                        history,
                        window,
                        descriptor,
                        workspace_choices,
                        timings,
                        machine_id,
                        pending_registration,
                    }) => {
                        if pending_registration && let Some(snap) = snapshot.as_ref() {
                            match locked(&this.store).and_then(|store| {
                                let summary = store.register_remote_summary(&remote.project, snap)?;
                                let updated_remote = store
                                    .remote_session(summary.id)?
                                    .ok_or("Remote session identity is missing")?;
                                let updated_settings =
                                    store.agent_settings(summary.id)?.unwrap_or_default();
                                Ok((updated_remote, updated_settings))
                            }) {
                                Ok((updated_remote, updated_settings)) => {
                                    remote = updated_remote;
                                    settings = updated_settings;
                                }
                                Err(error) => {
                                    this.remote_connection_error(&error, cx);
                                    cx.emit(SessionChanged);
                                    cx.notify();
                                    return false;
                                }
                            }
                        }
                        let install_started = std::time::Instant::now();
                        if initial && std::env::var_os("MONOCODE_NATIVE_TRACE").is_some() {
                            this.remote_state.first_content_trace = Some(started);
                        }
                        if let Some(mut state) = follow_ups
                            && (state.revision > this.follow_ups.state.revision
                                || (initial
                                    && this.follow_ups.persisted == 0
                                    && state.revision >= this.follow_ups.state.revision))
                        {
                            if state.messages.is_empty() {
                                state.paused = false;
                            }
                            this.follow_ups.persisted = state.revision;
                            this.follow_ups.state = state;
                        }
                        this.remote_state.unbound = remote.session_id.is_none();
                        this.remote_state.provider_subagent = remote
                            .session_id
                            .as_deref()
                            .is_some_and(|id| id.starts_with("paseo-subagent:"))
                            || snapshot
                                .as_ref()
                                .is_some_and(|s| s["session"]["paseoProviderSubagent"] == true);
                        if let Some(choices) = workspace_choices {
                            this.remote_state.workspace_choices = choices;
                        }
                        this.remote_state.online = true;
                        this.remote_state.error = remote
                            .rejected
                            .as_ref()
                            .and_then(|rejected| rejected["error"].as_str().map(str::to_owned))
                            .or_else(|| this.remote_state.send_error.clone());
                        this.remote_state.rejected = remote.rejected;
                        this.remote_state.pending = !remote.outbox.is_empty()
                            || this.remote_state.legacy_recovery_error().is_some();
                        this.summary = remote.summary;
                        if let Some(descriptor) = descriptor {
                            this.remote_state.capabilities = descriptor["capabilities"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|v| v.as_str().map(str::to_owned))
                                .collect();
                        }
                        let target = remote.session_id.as_ref()
                            .filter(|_| this.remote_state.capabilities.contains("paseo.commands"))
                            .map(|session| (machine_id.clone(), session.clone()));
                        this.completion.update(cx, |completion, cx| {
                            completion.bind_paseo_commands(this.remote_state.client.clone(), target, cx);
                        });
                        if settings.revision > this.settings.revision
                            || (initial && settings.revision >= this.settings.revision)
                        {
                            this.settings = settings;
                            this.model = this.settings.model.clone();
                        }
                        if let Some((history, turns, boundaries)) = history {
                            let preserve = this
                                .remote_state
                                .capabilities
                                .contains("paseo.preserve-prose");
                            this.settings.turns = turns.clone();
                            this.transcript.update(cx, |view, cx| {
                                if preserve {
                                    view.paseo_mode();
                                }
                                match window {
                                    Some(window) => {
                                        view.install_remote_window(history, window.layout, window.before, cx);
                                        view.set_paseo_history_pager(window.pager);
                                        // The window's base is only known once it is installed.
                                        view.set_turns(turns);
                                    }
                                    None => {
                                        view.set_turns(turns);
                                        view.install_prepared_history(history, cx);
                                    }
                                }
                                view.set_paseo_fork_rows(boundaries);
                            });
                        }
                        if std::env::var_os("MONOCODE_NATIVE_TRACE").is_some() {
                            eprintln!("native remote-open {}", json!({"session":id,"initial":initial,"phases":timings,
                                "mainInstallMs":install_started.elapsed().as_secs_f64()*1000.,"contentInstalledMs":started.elapsed().as_secs_f64()*1000.}));
                        }
                        this.loaded = true;
                        this.history_unloaded = false;
                        this.status = this.remote_state.error.clone().unwrap_or_else(|| "Ready".into());
                        let running = snapshot.as_ref().is_some_and(|s| s["status"] == "running");
                        if let Some(snapshot) = &snapshot {
                            this.remote_state.session_metrics = snapshot["session"].get("paseoSessionMetrics")
                                .and_then(|metrics| serde_json::from_value(metrics.clone()).ok())
                                .unwrap_or_default();
                            this.context = snapshot["session"]
                                .get("context")
                                .cloned()
                                .and_then(|context| serde_json::from_value(context).ok());
                            if let Some(title) = snapshot["session"]["title"].as_str() {
                                this.summary.title = title.into();
                            }
                            this.summary.provider_id = snapshot["session"]["providerSessionId"]
                                .as_str()
                                .map(str::to_owned);
                            this.summary.has_messages = snapshot["session"]["blocks"]
                                .as_array()
                                .is_some_and(|b| !b.is_empty());
                            if let Some(modes) = snapshot["session"]["paseoRewindModes"].as_array() {
                                this.remote_state.rewind_modes = modes
                                    .iter()
                                    .filter_map(|v| v.as_str().map(str::to_owned))
                                    .collect();
                            } else if snapshot["session"].is_object() {
                                this.remote_state.rewind_modes.clear();
                            }
                            this.install_remote_draft(snapshot, cx);
                            this.install_remote_plans(snapshot, cx);
                            if snapshot["session"].is_object() {
                                this.remote_state.next_input.sync(
                                    snapshot["session"]["paseoNextInput"]["token"]
                                        .as_str()
                                        .map(str::to_owned),
                                );
                            }
                        }
                        if let Some((snapshot, session_id)) = snapshot.as_ref().zip(remote.session_id.as_deref()) {
                            this.sync_paseo_session(&machine_id, session_id, &snapshot["session"], cx);
                            if let Some(workspace) = snapshot["paseoWorkspaceId"].as_str() {
                                this.remote_state.workspace_id = Some(workspace.into());
                            }
                        }
                        this.remote_state.snapshot = snapshot;
                        this.sync_transcript_actions(cx);
                        let can_rewind = this.can_paseo_rewind();
                        this.transcript.update(cx, |view, cx| {
                            view.set_paseo_rewind_enabled(can_rewind, cx);
                        });
                        if initial {
                            this.refresh_catalog(cx);
                            this.refresh_git(cx);
                            this.refresh_paseo_descendants(true, cx);
                        }
                        if initial && std::env::var_os("MONOCODE_NATIVE_TRACE").is_some() {
                            eprintln!("native remote-open-main {}", json!({"session":id,
                                "mainCompleteMs":install_started.elapsed().as_secs_f64()*1000.,
                                "loadToNotifyMs":started.elapsed().as_secs_f64()*1000.}));
                        }
                        if let Some((row, query)) = this.pending_search.take() {
                            this.reveal_search(row, query, cx);
                        }
                        if running && !this.busy && !this.stopping {
                            this.settings.remote_action = Some(json!({"type":"attach"}));
                            this.launch_prompt(String::new(), cx);
                        } else {
                            this.run_history_actions(cx);
                            this.flush_fan_out_send(cx);
                        }
                        if this.remote_state.resync_after_refresh {
                            this.remote_state.resync_after_refresh = false;
                            this.remote_state.snapshot = None;
                            this.refresh_remote_snapshot(cx);
                        }
                    }
                    Err(error) => this.remote_connection_error(&error, cx),
                }
                cx.emit(SessionChanged);
                cx.notify();
                true
            });
            if installed.is_ok_and(|ok| ok) && let Some((client, machine, session)) = notification {
                cx.background_executor().spawn(async move {
                    dispatch_remote_view(&client, &machine, &session, id);
                }).detach();
            }
        })
        .detach();
    }
    pub(super) fn sync_paseo_session(
        &mut self,
        machine: &str,
        session_id: &str,
        session: &Value,
        cx: &mut Context<Self>,
    ) {
        self.remote_state.paseo_target = self.remote_state.client.clone()
            .map(|client| (client, machine.into(), session_id.into()));
        self.remote_state.side_question_target = (session["paseoSideQuestions"] == true)
            .then(|| (machine.into(), session_id.into()));
        self.remote_state.workspace_id = session["paseoWorkspaceId"].as_str().map(str::to_owned);
        self.remote_state.background_work.sync(session);
        self.refresh_background_work(false, cx);
    }

    pub(super) fn remote_send_accepted(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.submission_generation != generation {
            return;
        }
        self.pending_fork_context = None;
        self.remote_state.send_error = None;
        if matches!(self.pending_post_send_nav.as_ref(), Some((PostSendNavigation::Turn(sent), _)) if *sent == generation)
            && let Some((_, nav)) = self.pending_post_send_nav.take()
            && !self.stopping
        {
            cx.emit(nav);
        }
    }

    pub(super) fn remote_send_finished(&mut self) {
        let had_navigation = matches!(self.pending_post_send_nav, Some((PostSendNavigation::Turn(_), _)));
        if had_navigation {
            self.pending_post_send_nav = None;
        }
        if (had_navigation || self.pending_fork_context.is_some()) && self.status != "Ready" {
            self.remote_state.send_error = Some(self.status.clone());
            self.remote_state.error = Some(self.status.clone());
        }
    }

    pub(super) fn settle_follow_up_navigation(&mut self, id: &str, accepted: bool, cx: &mut Context<Self>) {
        if matches!(self.pending_post_send_nav.as_ref(), Some((PostSendNavigation::FollowUp(sent), _)) if sent == id)
            && let Some((_, nav)) = self.pending_post_send_nav.take()
            && accepted && !self.stopping
        {
            cx.emit(nav);
        }
    }

    fn install_remote_draft(&mut self, snapshot: &Value, cx: &mut Context<Self>) {
        let draft = snapshot["session"]["blocks"]
            .as_array()
            .and_then(|blocks| blocks.iter().find(|b| b["draft"] == true))
            .map(|block| monocode_core::follow_up::Message {
                id: block["id"].as_str().unwrap_or("").into(),
                text: block["text"].as_str().unwrap_or("").into(),
                at: self.transcript.read(cx).source_rows().len(),
                ..Default::default()
            });
        self.follow_ups.state.draft = draft.clone();
        self.transcript
            .update(cx, |view, cx| view.set_saved_draft(draft, cx));
    }
    pub(super) fn remote_send_guard(&mut self, cx: &mut Context<Self>) -> bool {
        self.remote_state.send_blocked_notice = false;
        if self.paseo_controls()
            && let Some(question) =
                monocode_core::composer::consume_command(&self.input.read(cx).content, "btw")
        {
            self.open_btw(question.trim().to_owned(), false, cx);
            return true;
        }
        let error: Option<String> = if !self.loaded {
            Some("Wait for this remote conversation to load.".into())
        } else if !self.remote_state.online {
            Some("The machine is offline. Reconnect in Settings → Connections, then Retry.".into())
        } else if self.remote_state.pending {
            Some(
                self.remote_state
                    .legacy_recovery_error()
                    .unwrap_or(
                        "A remote command needs confirmation. Choose Retry before sending another message.",
                    )
                    .to_owned(),
            )
        } else if self.remote_state.provider_subagent {
            Some(crate::i18n::t(
                "Provider subagent is read-only. Continue in the parent conversation.",
            ))
        } else if self.remote_state.rewinding {
            Some(crate::i18n::t(
                "Wait for Paseo rewind to finish before sending a message.",
            ))
        } else if (self.busy || self.stopping) && !self.paseo_follow_ups() {
            Some("Wait for this remote turn to finish before sending another message.".into())
        } else {
            None
        };
        if let Some(error) = error {
            self.status = error;
            self.remote_state.send_blocked_notice = self.loaded
                && self.remote_state.online
                && !self.remote_state.pending
                && (self.busy || self.stopping);
            cx.notify();
            return true;
        }
        if !self.paseo_controls()
            && self.settings.new_worktree
            && self.settings.worktree_cwd.is_none()
        {
            if !self.preparing_worktree {
                self.prepare_worktree(cx);
            }
            return true;
        }
        if !self.attachments.is_empty()
            && !self
                .remote_state
                .capabilities
                .contains("attachments.upload")
        {
            self.status =
                "Update MonoCode Host in Connections settings to send attachments.".into();
            cx.notify();
            return true;
        }
        if self.paseo_controls()
            && self.attachments.iter().any(|path| {
                !monocode_core::remote::attachments::is_attachment_source(&path.to_string_lossy())
                    && monocode_core::composer::image_mime(path).is_none()
                    && !(self.paseo_allows_text_attachments()
                        && composer_features::has_txt_extension(path))
            })
        {
            self.status = if self.paseo_allows_text_attachments() {
                crate::i18n::t("This Paseo host supports images and plain text (.txt) attachments.")
            } else {
                "Paseo 目前仅支持图片附件（PNG、JPEG、WebP、GIF）。".into()
            };
            cx.notify();
            return true;
        }
        if self.settings.plan && !self.remote_state.capabilities.contains("sessions.plan") {
            self.status = "Update MonoCode Host in Connections settings to use Plan mode.".into();
            cx.notify();
            return true;
        }
        if self.draft_active(cx) && !self.remote_state.capabilities.contains("sessions.draft") {
            self.status = "Update MonoCode Host in Connections settings to save drafts.".into();
            cx.notify();
            return true;
        }
        let text = self.input.read(cx).content.trim();
        if !self.paseo_controls() && text == "/compact" {
            self.input
                .update(cx, |input, cx| input.set_text(String::new(), cx));
            self.launch_prompt("/compact".into(), cx);
            return true;
        }
        if self.paseo_controls() {
            if text.starts_with('/')
                && !self.completion.read(cx).paseo_command(text)
                && is_local_composer_command(text)
            {
                self.status =
                    crate::i18n::t("This command is not supported in this Paseo session.");
                cx.notify();
                return true;
            }
        } else if text.starts_with('/')
            && !["/plan", "/draft"]
                .iter()
                .any(|command| text == *command || text.starts_with(&format!("{command} ")))
        {
            self.status =
                "Only /plan, /compact and saved drafts are supported by this remote host.".into();
            cx.notify();
            return true;
        }
        if self.settings.operator || self.settings.orchestrator {
            self.status = "Operator and orchestration are not available on remote projects.".into();
            cx.notify();
            return true;
        }
        false
    }
    pub(super) fn remote_draft_action(&mut self, send: bool, cx: &mut Context<Self>) {
        if self.busy || self.stopping || self.remote_state.pending || !self.remote_state.online {
            return;
        }
        let Some(draft) = self.follow_ups.state.draft.as_ref() else {
            return;
        };
        let prompt = if send {
            draft.text.clone()
        } else {
            String::new()
        };
        self.settings.remote_action = Some(if send {
            json!({"type":"send","draftBlockId":draft.id,"intent":"default"})
        } else {
            json!({"type":"removeDraft","draftBlockId":draft.id})
        });
        self.launch_prompt(prompt, cx);
    }
    pub(super) fn remote_save_draft(&mut self, cx: &mut Context<Self>) {
        if self.remote_send_guard(cx) {
            return;
        }
        let raw = self.input.read(cx).content.to_string();
        let prompt = monocode_core::composer::consume_command(&raw, "draft")
            .unwrap_or(&raw)
            .to_owned();
        if prompt.trim().is_empty() && self.attachments.is_empty() {
            return;
        }
        self.input
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        self.follow_ups.draft_selected = false;
        self.settings.remote_action = Some(json!({"type":"draft"}));
        self.launch_prompt(prompt, cx);
    }
    pub(super) fn remote_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.is_remote()
            && self.remote_state.send_blocked_notice
            && (self.busy || self.stopping)
            && (!self.input.read(cx).content.trim().is_empty() || !self.attachments.is_empty())
        {
            return Some(
                div()
                    .mx_2()
                    .my_2()
                    .p_3()
                    .rounded_lg()
                    .bg(content(0.04))
                    .text_size(px(12.))
                    .debug_selector(|| "remote-send-notice".into())
                    .child("尚未发送，内容仍保留在输入框。当前任务结束后请再次发送。")
                    .into_any_element(),
            );
        }
        if !self.is_remote()
            || self.busy
            || (self.remote_state.error.is_none() && !self.remote_state.pending)
        {
            return None;
        }
        let legacy = self.remote_state.legacy_recovery_error();
        // A rejected settings-only command (a model the host couldn't confirm) has no message to put back.
        let restore_fork = self.pending_fork_context.is_some() && !self.remote_state.pending;
        let restorable = restore_fork || self
            .remote_state
            .rejected
            .as_ref()
            .is_none_or(|rejected| rejected_message(rejected).is_some());
        let restore = self.remote_state.rejected.is_some() || restore_fork;
        let button = if restore {"Restore message"} else {"Retry"};
        Some(div().mx_2().my_2().p_3().rounded_lg().bg(content(0.04)).flex().items_center().gap_2()
            .child(div().flex_1().min_w_0().text_size(px(12.)).debug_selector(|| "remote-notice-text".into()).child(if let Some(error) = legacy {error.to_owned()} else if self.remote_state.pending {"A remote command needs confirmation. Retry uses its original command ID.".to_owned()} else {self.remote_state.error.clone().unwrap_or_default()}))
            .when(legacy.is_none() && restorable, |d| d
            .child(crate::settings::widgets::secondary_button("remote-retry",button,true,false).debug_selector(|| "remote-retry".into()).child(button).on_click(cx.listener(move |this,_,_,cx| {
                if restore { this.restore_remote_message(cx); } else {this.retry_remote(cx);}
            })))).into_any_element())
    }
    fn retry_remote(&mut self, cx: &mut Context<Self>) {
        if let Some(error) = self.remote_state.legacy_recovery_error() {
            self.status = error.to_owned();
            cx.notify();
            return;
        }
        if self.busy || self.stopping {
            return;
        }
        if self.remote_state.pending {
            self.settings.remote_action = Some(json!({"type": "retry"}));
            self.launch_prompt(String::new(), cx);
        } else {
            self.refresh_remote_snapshot(cx);
        }
    }
    pub(super) fn release_remote_snapshot(&mut self) {
        self.remote_state.snapshot = None;
    }
    pub(super) fn has_pending_follow_ups(&self) -> bool {
        !self.follow_ups.state.messages.is_empty()
            || self.follow_ups.sending.is_some()
            || self.follow_ups.resuming
    }
    pub(super) fn sync_paseo_rewind_enabled(&mut self, cx: &mut Context<Self>) {
        let can_rewind = self.can_paseo_rewind();
        self.transcript
            .update(cx, |v, cx| v.set_paseo_rewind_enabled(can_rewind, cx));
    }
    pub(super) fn can_paseo_rewind(&self) -> bool {
        self.paseo_controls()
            && !self.remote_state.provider_subagent
            && self.remote_state.capabilities.contains("paseo.rewind")
            && !self.remote_state.rewind_modes.is_empty()
            && !self.remote_state.unbound
            && !self.remote_state.rewinding
            && !self.busy
            && !self.stopping
            && self.remote_state.online
            && !self.remote_state.pending
            && !self.has_pending_follow_ups()
            && !self.needs_approval()
            && self.questions.is_empty()
    }
    pub(super) fn open_paseo_rewind_confirm(
        &mut self,
        message_id: String,
        text: String,
        can_restore_prompt: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if message_id.trim().is_empty() {
            return;
        }
        if !self.can_paseo_rewind() {
            if self.has_pending_follow_ups() {
                self.status = crate::i18n::t("Clear or send queued messages before rewinding.");
                cx.notify();
            } else if self.busy
                || self.stopping
                || self.needs_approval()
                || !self.questions.is_empty()
            {
                self.status =
                    crate::i18n::t("Paseo session is busy or state changed; rewind cancelled.");
                cx.notify();
            }
            return;
        }
        self.menu = None;
        self.git_picker = None;
        self.close_response_menu(cx);
        let focus = cx.focus_handle();
        if let Some(window) = window {
            window.focus(&focus, cx);
        }
        self.remote_state.rewind_confirm = Some(PendingRewind {
            message_id,
            text,
            can_restore_prompt,
            focus,
        });
        cx.notify();
    }
    pub(super) fn close_paseo_rewind_confirm(&mut self, cx: &mut Context<Self>) -> bool {
        if self.remote_state.rewind_confirm.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }
    pub(super) fn close_paseo_rewind_confirm_with_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.close_paseo_rewind_confirm(cx) {
            let input_focus = self.input.focus_handle(cx);
            window.focus(&input_focus, cx);
            true
        } else {
            false
        }
    }
    pub(super) fn execute_paseo_rewind(&mut self, mode: &'static str, cx: &mut Context<Self>) {
        if !self.can_paseo_rewind() || !self.remote_state.rewind_modes.iter().any(|m| m == mode) {
            self.remote_state.rewind_confirm = None;
            self.status = if self.has_pending_follow_ups() {
                crate::i18n::t("Clear or send queued messages before rewinding.")
            } else {
                crate::i18n::t("Paseo session is busy or state changed; rewind cancelled.")
            };
            self.sync_paseo_rewind_enabled(cx);
            cx.notify();
            return;
        }
        let can_restore_prompt = self
            .remote_state
            .rewind_confirm
            .as_ref()
            .is_some_and(|p| p.can_restore_prompt);
        if !can_restore_prompt && matches!(mode, "conversation" | "both") {
            self.status = crate::i18n::t(
                "This message contains images or truncated text; rewind files only or rewind in Paseo.",
            );
            cx.notify();
            return;
        }
        let Some(PendingRewind {
            message_id, text, ..
        }) = self.remote_state.rewind_confirm.take()
        else {
            return;
        };
        if self.remote_state.client.is_none() {
            self.remote_state.client = monocode_core::remote::default_connections().ok();
        }
        let Some(client) = self.remote_state.client.clone() else {
            self.status = "Remote connections are unavailable".into();
            cx.notify();
            return;
        };
        // An untouched suggestion in the composer is not the user's draft: the rewound prompt replaces it.
        let suggestion = self.untouched_next_input(cx);
        self.remote_state.rewinding = true;
        self.status = crate::i18n::t("Rewinding…");
        self.transcript
            .update(cx, |v, cx| v.set_paseo_rewind_enabled(false, cx));
        cx.notify();

        let command_id = monocode_core::mono::new_id();
        let store = self.store.clone();
        let id = self.summary.id;
        let work = cx.background_executor().spawn(async move {
            let (remote, queued_count) = {
                let store = locked(&store)?;
                let remote = store
                    .remote_session(id)?
                    .ok_or("Remote session no longer exists")?;
                let queued = store.follow_ups(id)?.messages.len();
                (remote, queued)
            };
            if queued_count > 0 {
                return Err(crate::i18n::t(
                    "Clear or send queued messages before rewinding.",
                ));
            }
            let session_id = remote.session_id.clone().ok_or("Unbound remote draft")?;
            let machine = remote.machine(&client)?;
            client.request(
                &machine.id,
                "paseo.rewind",
                json!({
                    "commandId": command_id,
                    "sessionId": session_id,
                    "messageId": message_id,
                    "mode": mode,
                }),
            )
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.remote_state.rewinding = false;
                match result {
                    Ok(_) => {
                        this.remote_state.error = None;
                        // Force a clean authoritative snapshot (no delta against pre-rewind revision).
                        this.remote_state.snapshot = None;
                        let composer = this.input.read(cx).content.trim();
                        let replaceable =
                            composer.is_empty() || suggestion.as_deref() == Some(composer);
                        if matches!(mode, "conversation" | "both")
                            && !text.trim().is_empty()
                            && replaceable
                            && this.attachments.is_empty()
                        {
                            this.input.update(cx, |input, cx| input.set_text(text, cx));
                        }
                        if this.remote_state.refreshing {
                            this.remote_state.resync_after_refresh = true;
                        } else {
                            this.refresh_remote_snapshot(cx);
                        }
                        if matches!(mode, "files" | "both") {
                            this.refresh_git(cx);
                        }
                    }
                    Err(error) => {
                        this.status = error;
                        let can_rewind = this.can_paseo_rewind();
                        this.transcript
                            .update(cx, |v, cx| v.set_paseo_rewind_enabled(can_rewind, cx));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn restore_remote_message(&mut self, cx: &mut Context<Self>) {
        if let Some(error) = self.remote_state.legacy_recovery_error() {
            self.status = error.to_owned();
            cx.notify();
            return;
        }
        if !self.input.read(cx).content.trim().is_empty() || !self.attachments.is_empty() {
            self.status = "Clear the composer before restoring the rejected message.".into();
            cx.notify();
            return;
        }
        if let Some(fork) = self.pending_fork_context.take() {
            self.input.update(cx, |input, cx| input.set_text(fork.prompt, cx));
            self.attachments = fork.attachments;
            self.fork_context = Some(fork.seed);
        } else if let Some(rejected) = self.remote_state.rejected.as_ref() {
            if let Some(message) = rejected_message(rejected) {
                let text = if message["type"] == "compact" {
                    "/compact"
                } else {
                    message["text"].as_str().unwrap_or("")
                };
                self.input
                    .update(cx, |input, cx| input.set_text(text.to_owned(), cx));
                self.attachments = rejected["uploads"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|upload| upload["path"].as_str().map(std::path::PathBuf::from))
                    .collect();
            }
        }
        cx.notify();
    }
    pub(super) fn refresh_paseo_worktrees(&mut self, cx: &mut Context<Self>) {
        const TTL: std::time::Duration = std::time::Duration::from_secs(10);
        if !self.paseo_workspace_draft()
            || !self.remote_state.capabilities.contains("paseo.worktrees")
            || self.remote_state.worktree_info_loading
            || self
                .remote_state
                .worktree_info_at
                .is_some_and(|at| at.elapsed() < TTL)
        {
            return;
        }
        if self.remote_state.client.is_none() {
            self.remote_state.client = monocode_core::remote::default_connections().ok();
        }
        let Some(client) = self.remote_state.client.clone() else {
            return;
        };
        self.remote_state.worktree_info_loading = true;
        let store = self.store.clone();
        let id = self.summary.id;
        let work = cx.background_executor().spawn(async move {
            let remote = locked(&store)?
                .remote_session(id)?
                .ok_or("Remote session no longer exists")?;
            let machine = remote.machine(&client)?;
            client.request(
                &machine.id,
                "paseo.worktrees",
                json!({"projectId": remote.project.project_id}),
            )
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.remote_state.worktree_info_loading = false;
                if let Ok(info) = result {
                    if let Some(form) = this
                        .remote_state
                        .worktree_form
                        .borrow()
                        .as_ref()
                        .and_then(|w| w.upgrade())
                    {
                        form.update(cx, |form, cx| form.set_worktree_info(&info, cx));
                    }
                    this.remote_state.worktree_info = Some(info);
                    this.remote_state.worktree_info_at = Some(std::time::Instant::now());
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(super) fn apply_paseo_worktree_spec(
        &mut self,
        spec: monocode_core::agent::RemoteWorktreeSpec,
        cx: &mut Context<Self>,
    ) {
        if !self.paseo_workspace_draft() {
            self.status = "已有 Paseo 对话不能在这里变更工作区归属".into();
            cx.notify();
            return;
        }
        self.settings.remote_worktree = Some(spec);
        self.settings.remote_workspace_id = None;
        self.settings.new_worktree = false;
        self.settings.worktree_cwd = None;
        self.settings.worktree_removed = false;
        self.save_settings(cx);
        cx.notify();
    }
    pub(super) fn paseo_workspace_pill_label(&self) -> SharedString {
        if let Some(spec) = &self.settings.remote_worktree {
            let branch = spec
                .branch_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("自动命名");
            format!("新 Worktree：{branch}").into()
        } else if let Some(id) = self.settings.remote_workspace_id.as_deref() {
            let title = self
                .remote_state
                .workspace_choices
                .iter()
                .find(|w| w["id"] == id)
                .and_then(|w| w["title"].as_str())
                .unwrap_or(id);
            format!("加入：{title}").into()
        } else if let Some(wt_cwd) = self.settings.worktree_cwd.as_deref() {
            let host_path = monocode_core::remote::parse_remote_path(wt_cwd)
                .map(|r| r.host_path)
                .unwrap_or_else(|| wt_cwd.to_owned());
            let trimmed = host_path.trim_end_matches('/');
            let branch = self
                .remote_state
                .worktree_info
                .as_ref()
                .and_then(|info| info["worktrees"].as_array())
                .and_then(|list| {
                    list.iter().find(|w| {
                        w["path"]
                            .as_str()
                            .is_some_and(|p| p.trim_end_matches('/') == trimmed)
                    })
                })
                .and_then(|w| w["branchName"].as_str())
                .filter(|s| !s.trim().is_empty());
            let label = branch.unwrap_or_else(|| {
                Path::new(trimmed)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(trimmed)
            });
            format!("Worktree：{label}").into()
        } else {
            "新建独立工作区".into()
        }
    }
    pub(super) fn paseo_workspace_menu_items(
        &self,
        events: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let is_new_default = self.settings.remote_workspace_id.is_none()
            && self.settings.remote_worktree.is_none()
            && self.settings.worktree_cwd.is_none();
        let mut items = vec![
            MenuItem::Header("Paseo 工作区归属".into()),
            MenuAction::new("workspace:paseo:new", "新建独立工作区")
                .description("创建新的独立对话，不作为当前对话的子任务")
                .icon("folder")
                .checked(is_new_default)
                .into(),
        ];
        if self.remote_state.capabilities.contains("paseo.worktrees") {
            let is_git_repo = self
                .remote_state
                .worktree_info
                .as_ref()
                .and_then(|info| info["isGitRepo"].as_bool())
                .unwrap_or(true);
            let form = cx.new(|cx| {
                PaseoWorktreeForm::new(
                    self.remote_state.worktree_info.as_ref(),
                    self.settings.remote_worktree.as_ref(),
                    cx,
                )
            });
            *self.remote_state.worktree_form.borrow_mut() = Some(form.downgrade());
            events.push(cx.subscribe_in(
                &form,
                window,
                |this, _, event: &PaseoWorktreeEvent, window, cx| match event {
                    PaseoWorktreeEvent::Confirmed(spec) => {
                        this.apply_paseo_worktree_spec(spec.clone(), cx);
                        this.close_menu(window, cx);
                    }
                },
            ));
            let focus = form.read(cx).focus(cx);
            items.push(
                MenuAction::new(
                    "workspace:paseo:new-worktree",
                    crate::i18n::t("新建 Paseo Git Worktree…"),
                )
                .description(if is_git_repo {
                    "由 Paseo 创建并管理独立 Git Worktree 分支"
                } else {
                    "当前项目不是 Git 仓库"
                })
                .icon("folder-tree")
                .disabled(!is_git_repo)
                .checked(self.settings.remote_worktree.is_some())
                .flyout(Flyout {
                    view: form.into(),
                    width: 280.,
                    padding: 10.,
                    height: None,
                    max_height: Some(320.),
                    focus: Some(focus),
                    surface: None,
                })
                .into(),
            );
        }
        let non_primary_worktrees: Vec<&Value> = self
            .remote_state
            .worktree_info
            .as_ref()
            .and_then(|info| info["worktrees"].as_array())
            .into_iter()
            .flatten()
            .filter(|w| w["containsCwd"].as_bool() != Some(true) && w["path"].as_str().is_some())
            .collect();
        if !non_primary_worktrees.is_empty() {
            items.push(MenuItem::Separator);
            items.push(MenuItem::Header(crate::i18n::t("已有 Git Worktree").into()));
            let selected_host_path = self
                .settings
                .worktree_cwd
                .as_deref()
                .and_then(monocode_core::remote::parse_remote_path)
                .map(|r| r.host_path);
            for wt in non_primary_worktrees {
                let Some(path) = wt["path"].as_str() else {
                    continue;
                };
                let branch = wt["branchName"].as_str().filter(|s| !s.trim().is_empty());
                let label = branch.unwrap_or(path).to_owned();
                let checked = self.settings.remote_worktree.is_none()
                    && self.settings.remote_workspace_id.is_none()
                    && selected_host_path
                        .as_deref()
                        .is_some_and(|p| p.trim_end_matches('/') == path.trim_end_matches('/'));
                let mut action =
                    MenuAction::new(format!("workspace:paseo:worktree-path:{path}"), label)
                        .description(path.to_owned())
                        .icon("folder-tree")
                        .checked(checked);
                if wt["workspaceId"].as_str().is_some() {
                    action = action.badge(crate::i18n::t("已有工作区"));
                }
                items.push(action.into());
            }
        }
        if !self.remote_state.workspace_choices.is_empty() {
            items.push(MenuItem::Separator);
            items.push(MenuItem::Header("加入已有工作区（同项目）".into()));
            for workspace in &self.remote_state.workspace_choices {
                let Some(id) = workspace["id"].as_str() else {
                    continue;
                };
                let cwd = workspace["cwd"].as_str().unwrap_or(id);
                let enriched = self
                    .remote_state
                    .worktree_info
                    .as_ref()
                    .and_then(|info| info["workspaces"].as_array())
                    .and_then(|list| list.iter().find(|w| w["id"].as_str() == Some(id)));
                let branch = workspace["branch"]
                    .as_str()
                    .or_else(|| enriched.and_then(|w| w["branch"].as_str()))
                    .filter(|s| !s.trim().is_empty());
                let is_wt = workspace["isWorktree"].as_bool().unwrap_or(false)
                    || enriched
                        .and_then(|w| w["isWorktree"].as_bool())
                        .unwrap_or(false);
                let description = match branch {
                    Some(b) => format!("{b} · {cwd}"),
                    None => cwd.to_owned(),
                };
                items.push(
                    MenuAction::new(
                        format!("workspace:paseo:existing:{id}"),
                        workspace["title"].as_str().unwrap_or(id).to_owned(),
                    )
                    .description(description)
                    .icon(if is_wt { "folder-tree" } else { "folder" })
                    .checked(self.settings.remote_workspace_id.as_deref() == Some(id))
                    .into(),
                );
            }
        }
        items
    }
    pub(super) fn paseo_draft_host_trigger(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prefs = cx.try_global::<crate::settings::Preferences>()?;
        let hosts: Vec<crate::paseo_host::RemoteHostInfo> = prefs
            .extra
            .get(crate::paseo_host::PASEO_HOSTS)
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        if hosts.len() <= 1 {
            return None;
        }
        let current_env = monocode_core::remote::parse_remote_path(&self.summary.cwd)
            .map(|p| p.environment_id);
        let current = hosts
            .iter()
            .find(|h| h.server_id.as_deref() == current_env.as_deref() && current_env.is_some())
            .or_else(|| hosts.iter().find(|h| !h.is_remote))?;
        let display_name = crate::shell::footer_status::host_display_name(current);
        let (_, dot_color, _, _) = crate::shell::footer_status::host_visual(current, None);
        let enabled = self.can_switch_draft_host(cx);
        let dimmed = !enabled;
        let open = self.menu_is(ComposerMenu::Host);
        Some(
            div()
                .id("composer-host")
                .debug_selector(|| "paseo-host-selector".into())
                .role(Role::Button)
                .aria_label(format!("{}: {}", crate::i18n::t("Target host"), display_name))
                .aria_expanded(open)
                .cursor_pointer()
                .min_w_0()
                .h(px(24.))
                .ml(px(-6.))
                .px(px(6.))
                .rounded_md()
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(12.))
                .text_color(if open { content(1.) } else { content(0.65) })
                .when(open, |d| d.bg(content(0.08)))
                .when(!open, |d| {
                    d.hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                })
                .when(dimmed, |d| d.opacity(0.4))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.host_anchor.probe())
                .child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(dot_color))
                .child(
                    div()
                        .max_w(px(160.))
                        .min_w_0()
                        .truncate()
                        .child(display_name),
                )
                .child(icon("chevron-down", 12.).text_color(content(0.45)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if enabled {
                        this.toggle_menu(ComposerMenu::Host, window, cx);
                    }
                }))
                .into_any_element(),
        )
    }
    pub(super) fn paseo_host_menu_items(&self, cx: &gpui::App) -> Vec<MenuItem> {
        let Some(prefs) = cx.try_global::<crate::settings::Preferences>() else {
            return Vec::new();
        };
        let hosts: Vec<crate::paseo_host::RemoteHostInfo> = prefs
            .extra
            .get(crate::paseo_host::PASEO_HOSTS)
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let current_env = monocode_core::remote::parse_remote_path(&self.summary.cwd)
            .map(|p| p.environment_id);
        let default_host = prefs
            .default_new_chat_host
            .as_deref()
            .filter(|s| !s.is_empty());
        let mut items = Vec::with_capacity(hosts.len() + 3);
        items.push(MenuItem::Header(crate::i18n::t("Target host").into()));
        for host in &hosts {
            let is_current = host
                .server_id
                .as_deref()
                .is_some_and(|id| current_env.as_deref() == Some(id));
            let is_default = host
                .server_id
                .as_deref()
                .is_some_and(|id| default_host == Some(id));
            let (status_label, dot_color, selectable, _) =
                crate::shell::footer_status::host_visual(host, None);
            let value = if is_default {
                format!("{status_label} · {}", crate::i18n::t("Default"))
            } else {
                status_label
            };
            let action_id = match &host.server_id {
                Some(id) => format!("draft-host:{id}"),
                None => format!("draft-host-unready:{}", host.registration_id),
            };
            items.push(
                MenuAction::new(action_id, crate::shell::footer_status::host_display_name(host))
                    .icon(if host.is_remote {
                        "globe"
                    } else {
                        "circle-dot"
                    })
                    .icon_color(dot_color)
                    .value(value)
                    .checked(is_current)
                    .disabled(!selectable)
                    .into(),
            );
        }
        if let Some(current_id) = current_env.as_deref() {
            items.push(MenuItem::Separator);
            if default_host == Some(current_id) {
                items.push(
                    MenuAction::new(
                        "default-host:clear",
                        crate::i18n::t("Use current project as default"),
                    )
                    .icon("check")
                    .into(),
                );
            } else {
                items.push(
                    MenuAction::new(
                        format!("default-host:{current_id}"),
                        crate::i18n::t("Set as default for new chats"),
                    )
                    .icon("pin")
                    .into(),
                );
            }
        }
        items
    }
    pub(super) fn paseo_workspace_choice(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.paseo_workspace_draft() {
            self.status = "已有 Paseo 对话不能在这里变更工作区归属".into();
            cx.notify();
            return;
        }
        if id == "workspace:paseo:new" {
            self.settings.remote_workspace_id = None;
            self.settings.remote_worktree = None;
            self.settings.new_worktree = false;
            self.settings.worktree_cwd = None;
            self.settings.worktree_removed = false;
        } else if id == "workspace:paseo:new-worktree" {
            if self
                .remote_state
                .worktree_info
                .as_ref()
                .is_some_and(|info| info["isGitRepo"] == false)
            {
                self.status = "当前 Paseo 项目不是 Git 仓库，无法创建 Git Worktree".into();
                cx.notify();
                return;
            }
            let base_branch = self
                .remote_state
                .worktree_info
                .as_ref()
                .and_then(|info| info["currentBranch"].as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned);
            self.settings.remote_worktree = Some(monocode_core::agent::RemoteWorktreeSpec {
                action: "branch-off".into(),
                branch_name: None,
                base_branch: base_branch.clone(),
                ref_name: base_branch,
            });
            self.settings.remote_workspace_id = None;
            self.settings.new_worktree = false;
            self.settings.worktree_cwd = None;
            self.settings.worktree_removed = false;
        } else if let Some(path) = id.strip_prefix("workspace:paseo:worktree-path:") {
            let valid = self
                .remote_state
                .worktree_info
                .as_ref()
                .and_then(|info| info["worktrees"].as_array())
                .is_some_and(|list| {
                    list.iter().any(|w| {
                        w["path"]
                            .as_str()
                            .is_some_and(|p| p.trim_end_matches('/') == path.trim_end_matches('/'))
                    })
                });
            if !valid {
                self.status = "所选 Git Worktree 不存在或不属于当前项目".into();
                cx.notify();
                return;
            }
            let Some(project_remote) = monocode_core::remote::parse_remote_path(&self.summary.cwd)
            else {
                return;
            };
            self.settings.worktree_cwd = Some(monocode_core::remote::remote_path(
                &project_remote.environment_id,
                path,
            ));
            self.settings.remote_workspace_id = None;
            self.settings.remote_worktree = None;
            self.settings.new_worktree = false;
            self.settings.worktree_removed = false;
        } else if let Some(workspace) = id.strip_prefix("workspace:paseo:existing:") {
            if !self
                .remote_state
                .workspace_choices
                .iter()
                .any(|w| w["id"] == workspace)
            {
                self.status = "所选 Paseo 工作区已不可用，请重新打开新建页".into();
                cx.notify();
                return;
            }
            self.settings.remote_workspace_id = Some(workspace.to_owned());
            self.settings.remote_worktree = None;
            self.settings.new_worktree = false;
            self.settings.worktree_cwd = None;
            self.settings.worktree_removed = false;
        } else {
            return;
        }
        self.save_settings(cx);
        cx.notify();
    }
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;

#[cfg(test)]
mod rewind_tests {
    use super::*;
    use gpui::{Bounds, TestAppContext, WindowBounds, WindowOptions, point, size};
    use std::sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    };

    #[gpui::test]
    fn paseo_fork_rejected_send_restores_context_and_waits_for_accepted_navigation(cx: &mut TestAppContext) {
        let sends = Arc::new(Mutex::new(Vec::<Value>::new()));
        let recorded = sends.clone();
        let host = crate::runtime::remote::TestHost::with_capabilities(
            vec!["paseo.configure", "paseo.steer", "paseo.text-attachments", "attachments.upload", "sessions.sync"],
            move |request| {
                let params = &request["params"];
                match request["method"].as_str().unwrap() {
                    "commands.dispatch" => {
                        if params["type"] == "send" {
                            let mut sends = recorded.lock().unwrap();
                            sends.push(params.clone());
                            if sends.len() != 2 {
                                return Some(json!({"error":"Provider rejected send"}));
                            }
                        }
                        Some(json!({"sessionId":"agent","commandId":params["commandId"],"revision":3}))
                    }
                    "attachments.upload" => Some(json!({"offset":params["size"]})),
                    "sessions.sync" => {
                        let blocks = if recorded.lock().unwrap().len() >= 2 {
                            json!([{"id":"accepted","role":"user","text":"Continue from fork"}])
                        } else { json!([]) };
                        Some(json!({"kind":"snapshot","value":{
                            "projectId":"paseo:/repo","revision":3,"status":"idle","updatedAt":100,
                            "session":{"id":"agent","harness":"codex","title":"Fork","blocks":blocks}
                        }}))
                    }
                    "models.list" => Some(json!({"models":{},"errors":{}})),
                    _ => None,
                }
            },
        );
        let root = std::env::temp_dir().join(monocode_core::mono::new_id());
        std::fs::create_dir_all(&root).unwrap();
        let store = monocode_core::store::Store::open(&root.join("native.db")).unwrap();
        let project = store.remember_remote_project("env", &json!({"id":"paseo:/repo","cwd":"/repo"})).unwrap();
        let summary = store.create("codex", &project.key).unwrap();
        let nav = Arc::new(AtomicU64::new(0));
        let seen = nav.clone();
        let window = cx.open_window(size(px(900.),px(680.)), |_, cx| {
            let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
            view.remote_state.client = Some(host.client.clone());
            view.model = Some("gpt-6.1-sol".into());
            cx.subscribe(&cx.entity(), move |_, _, _: &ComposerNavigation, _| {
                seen.fetch_add(1, Ordering::SeqCst);
            }).detach();
            view.load(cx);
            view
        });
        cx.run_until_parked();
        window.update(cx, |view, _, cx| {
            view.model = Some("gpt-6.1-sol".into());
            view.apply_fork_context(ForkContextSeed {
                title: None, text: "Full fork history".into(), item_count: 2,
                source_provider: "codex".into(), is_remote_paseo: true,
            }, cx);
            view.input.update(cx, |input, cx| input.set_text("Continue from fork".into(), cx));
            view.send_and_next(cx);
            assert!(view.pending_post_send_nav.is_some());
            assert_eq!(nav.load(Ordering::SeqCst), 0);
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |view, _, cx| {
            assert_eq!(nav.load(Ordering::SeqCst), 0);
            assert!(view.pending_post_send_nav.is_none());
            assert!(view.remote_state.rejected.is_some());
            view.restore_remote_message(cx);
            assert_eq!(view.input.read(cx).content.as_ref(), "Continue from fork");
            assert_eq!(view.fork_context.as_ref().unwrap().text, "Full fork history");
            assert!(view.attachments.is_empty());
            view.send_and_next(cx);
            assert_eq!(nav.load(Ordering::SeqCst), 0);
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |view, _, cx| {
            assert_eq!(nav.load(Ordering::SeqCst), 1);
            assert!(view.pending_fork_context.is_none());
            assert!(view.fork_context.is_none());
            view.input.update(cx, |input, cx| input.set_text("Rejected follow-up".into(), cx));
            view.send_and_next(cx);
        }).unwrap();
        cx.run_until_parked();
        assert_eq!(nav.load(Ordering::SeqCst), 1);
        window.update(cx, |view, _, _| {
            assert!(view.pending_post_send_nav.is_none());
            assert!(view.remote_state.error.as_deref().unwrap().contains("Provider rejected send"));
        }).unwrap();
        let sends = sends.lock().unwrap();
        assert_eq!(sends.len(), 3);
        for send in &sends[..2] {
            assert_eq!(send["text"], "Continue from fork");
            assert_eq!(send["attachments"][0]["contextKind"], "chat_history");
            assert_eq!(send["attachments"][0]["size"], "Full fork history".len());
            assert_eq!(send["attachments"].as_array().unwrap().len(), 1);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paseo_rewind_projects_message_ids_for_text_and_attachment_turns() {
        let snapshot = json!({
            "session": {
                "blocks": [
                    {
                        "id": "e:1",
                        "role": "user",
                        "text": "First prompt",
                        "sentAt": 1000,
                        "startedAt": 1000,
                        "paseoMessageId": "pm-first"
                    },
                    {
                        "id": "e:2",
                        "role": "assistant",
                        "text": "First reply",
                        "sentAt": 2000
                    },
                    {
                        "id": "e:3",
                        "role": "user",
                        "text": "Prompt with image",
                        "sentAt": 3000,
                        "startedAt": 3000,
                        "paseoMessageId": "pm-image",
                        "attachments": [{
                            "id": "att-1",
                            "name": "shot.png",
                            "mimeType": "image/png",
                            "kind": "image",
                            "size": 12
                        }]
                    },
                    {
                        "id": "e:4",
                        "role": "user",
                        "text": "Legacy prompt without paseoMessageId",
                        "sentAt": 4000,
                        "startedAt": 4000
                    }
                ]
            }
        });
        let (history, turns) =
            monocode_core::store::Store::project_remote_history(&snapshot).unwrap();
        assert_eq!(history.rows[0].role, "user");
        assert_eq!(
            turns.get(&1).and_then(|t| t.paseo_message_id.as_deref()),
            Some("pm-first")
        );
        // Block 3 has a user row at index 2 and a metadata attachment row at index 3;
        // TurnInfo is keyed at `end` of the user text rows (index 3).
        assert_eq!(history.rows[2].role, "user");
        assert_eq!(
            turns.get(&3).and_then(|t| t.paseo_message_id.as_deref()),
            Some("pm-image")
        );
        // Block 4 has startedAt without paseoMessageId -> TurnInfo exists with None.
        let last_end = history.rows.len();
        assert_eq!(
            turns
                .get(&last_end)
                .and_then(|t| t.paseo_message_id.as_deref()),
            None
        );
    }

    #[gpui::test]
    fn paseo_rewind_hover_button_modal_modes_and_busy_guard(cx: &mut TestAppContext) {
        let preferences = crate::settings::Preferences::default();
        crate::theme::configure(&preferences, false);
        cx.update(|cx| {
            cx.set_global(preferences);
            cx.set_reduce_motion(true);
        });

        let rewinds: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let rewinds_ref = rewinds.clone();
        let host = crate::runtime::remote::TestHost::with_capabilities(
            vec![
                "paseo.configure",
                "paseo.preserve-prose",
                "paseo.rewind",
                "sessions.sync",
            ],
            move |request| match request["method"].as_str().unwrap() {
                "sessions.sync" => Some(json!({
                    "kind": "snapshot",
                    "value": {
                        "projectId": "paseo:/repo",
                        "revision": 1,
                        "status": "idle",
                        "runId": null,
                        "updatedAt": 100,
                        "session": {
                            "id": "paseo-session",
                            "title": "Rewind test",
                            "harness": "claude",
                            "model": "claude:sonnet",
                            "runtimeMode": "full-access",
                            "modelSettings": {},
                            "paseoRewindModes": ["conversation", "both"],
                            "blocks": [
                                {
                                    "id": "e:1",
                                    "role": "user",
                                    "text": "Legacy user prompt",
                                    "sentAt": 1000,
                                    "startedAt": 1000
                                },
                                {
                                    "id": "e:2",
                                    "role": "assistant",
                                    "text": "First reply",
                                    "sentAt": 2000
                                },
                                {
                                    "id": "e:3",
                                    "role": "user",
                                    "text": "Second prompt with messageId",
                                    "sentAt": 3000,
                                    "startedAt": 3000,
                                    "paseoMessageId": "pm-second"
                                },
                                {
                                    "id": "e:4",
                                    "role": "assistant",
                                    "text": "Second reply",
                                    "sentAt": 4000
                                }
                            ]
                        }
                    }
                })),
                "paseo.rewind" => {
                    rewinds_ref.lock().unwrap().push(request["params"].clone());
                    Some(json!({"ok": true, "revision": 2}))
                }
                "commands.dispatch" if request["params"]["type"] == "view" => Some(
                    json!({"commandId": request["params"]["commandId"], "sessionId": "paseo-session", "revision": 1}),
                ),
                "models.list" => Some(json!({"models": {}, "errors": {}})),
                "git.branches" | "git.worktrees" | "git.index" | "git.diff" => None,
                other => panic!("unexpected method: {other}"),
            },
        );

        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("env", &json!({"id": "paseo:/repo", "cwd": "/repo"}))
            .unwrap();
        let summary = store
            .register_remote_summary(
                &project,
                &json!({
                    "projectId": "paseo:/repo",
                    "revision": 1,
                    "status": "idle",
                    "updatedAt": 100,
                    "session": {
                        "id": "paseo-session",
                        "title": "Rewind test",
                        "harness": "claude",
                        "model": "claude:sonnet",
                        "runtimeMode": "full-access",
                        "modelSettings": {},
                        "blocks": []
                    }
                }),
            )
            .unwrap();
        let store = Arc::new(Mutex::new(store));

        let window = cx.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(1000.), px(720.)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = Conversation::new(summary, store.clone(), cx);
                        view.remote_state.client = Some(host.client.clone());
                        view.load_remote(cx);
                        view
                    })
                },
            )
            .unwrap()
        });

        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        for _ in 0..500 {
            visual.run_until_parked();
            let ready = window
                .update(visual, |view, _, _| {
                    view.loaded && !view.remote_state.refreshing && view.summary.has_messages
                })
                .unwrap();
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        visual.refresh().unwrap();

        // Hover prompt 0 (missing paseoMessageId): rewind button must NOT appear.
        window
            .update(visual, |view, _, cx| {
                assert!(view.can_paseo_rewind());
                view.transcript
                    .update(cx, |t, cx| t.set_hovered_prompt_for_test(Some(0), cx));
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("paseo-rewind-0").is_none());
        assert!(visual.debug_bounds("edit-last-message-0").is_none());

        // Hover second user prompt (row 3 after prompt 0 + its attachment metadata + reply 1):
        // rewind button appears, while local edit-last-message stays hidden in Paseo mode.
        let second_prompt = window
            .update(visual, |view, _, cx| {
                let idx = view
                    .transcript
                    .read(cx)
                    .source_rows()
                    .iter()
                    .rposition(|r| r.first && r.role == "user")
                    .unwrap();
                assert_eq!(idx, 3);
                view.transcript
                    .update(cx, |t, cx| t.set_hovered_prompt_for_test(Some(idx), cx));
                idx
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        assert_eq!(second_prompt, 3);
        assert!(visual.debug_bounds("edit-last-message-3").is_none());
        let rewind_btn = visual
            .debug_bounds("paseo-rewind-3")
            .expect("Paseo rewind hover action should appear for user message with paseoMessageId");

        // Click rewind button -> opens modal with ONLY advertised modes ("conversation", "both").
        visual.simulate_click(rewind_btn.center(), Default::default());
        visual.run_until_parked();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("paseo-rewind-dialog").is_some());
        assert!(
            visual
                .debug_bounds("paseo-rewind-confirm-conversation")
                .is_some()
        );
        assert!(visual.debug_bounds("paseo-rewind-confirm-both").is_some());
        assert!(visual.debug_bounds("paseo-rewind-confirm-files").is_none());
        assert!(visual.debug_bounds("paseo-rewind-busy-warning").is_none());

        // Escape dismisses modal cleanly with zero RPCs.
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("paseo-rewind-dialog").is_none());
        assert!(rewinds.lock().unwrap().is_empty());

        // Re-open modal, then transition session to `busy = true` while modal is open:
        // confirm buttons disable, busy warning renders, and execution is strictly blocked!
        let rewind_btn = visual.debug_bounds("paseo-rewind-3").unwrap();
        visual.simulate_click(rewind_btn.center(), Default::default());
        visual.run_until_parked();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("paseo-rewind-dialog").is_some());

        window
            .update(visual, |view, _, cx| {
                view.busy = true;
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("paseo-rewind-busy-warning").is_some());
        let both_btn = visual.debug_bounds("paseo-rewind-confirm-both").unwrap();
        visual.simulate_click(both_btn.center(), Default::default());
        visual.run_until_parked();
        assert!(
            rewinds.lock().unwrap().is_empty(),
            "clicking disabled confirm while busy must send zero paseo.rewind RPCs"
        );

        // Even a direct programmatic call while busy is blocked and closes the modal.
        window
            .update(visual, |view, _, cx| {
                view.execute_paseo_rewind("both", cx);
                assert!(view.remote_state.rewind_confirm.is_none());
            })
            .unwrap();
        visual.run_until_parked();
        assert!(rewinds.lock().unwrap().is_empty());
    }

    #[gpui::test]
    fn paseo_rewind_executes_rpc_restores_empty_composer_preserves_draft_and_resyncs(
        cx: &mut TestAppContext,
    ) {
        let rewinds: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let sync_revisions: Arc<Mutex<Vec<Option<u64>>>> = Arc::new(Mutex::new(Vec::new()));
        let phase = Arc::new(AtomicU64::new(0));

        let rewinds_ref = rewinds.clone();
        let sync_ref = sync_revisions.clone();
        let phase_ref = phase.clone();

        let host = crate::runtime::remote::TestHost::with_capabilities(
            vec![
                "paseo.configure",
                "paseo.preserve-prose",
                "paseo.rewind",
                "sessions.sync",
            ],
            move |request| match request["method"].as_str().unwrap() {
                "sessions.sync" => {
                    sync_ref
                        .lock()
                        .unwrap()
                        .push(request["params"]["revision"].as_u64());
                    let step = phase_ref.load(Ordering::Relaxed);
                    let blocks = match step {
                        0 => json!([
                            {
                                "id": "e1:1",
                                "role": "user",
                                "text": "Prompt 1",
                                "sentAt": 1000,
                                "startedAt": 1000,
                                "paseoMessageId": "pm-1"
                            },
                            {
                                "id": "e1:2",
                                "role": "assistant",
                                "text": "Reply 1",
                                "sentAt": 2000
                            },
                            {
                                "id": "e1:3",
                                "role": "user",
                                "text": "Prompt 2 to rewind",
                                "sentAt": 3000,
                                "startedAt": 3000,
                                "paseoMessageId": "pm-2"
                            },
                            {
                                "id": "e1:4",
                                "role": "assistant",
                                "text": "Reply 2 removed after rewind",
                                "sentAt": 4000
                            }
                        ]),
                        1 => json!([
                            {
                                "id": "e2:1",
                                "role": "user",
                                "text": "Prompt 1",
                                "sentAt": 1000,
                                "startedAt": 1000,
                                "paseoMessageId": "pm-1"
                            },
                            {
                                "id": "e2:2",
                                "role": "assistant",
                                "text": "Reply 1",
                                "sentAt": 2000
                            }
                        ]),
                        _ => json!([]),
                    };
                    Some(json!({
                        "kind": "snapshot",
                        "value": {
                            "projectId": "paseo:/repo",
                            "revision": 10 + step,
                            "status": "idle",
                            "runId": null,
                            "updatedAt": 100 + step,
                            "session": {
                                "id": "paseo-session",
                                "title": "Rewind flow",
                                "harness": "claude",
                                "model": "claude:sonnet",
                                "runtimeMode": "full-access",
                                "modelSettings": {},
                                "paseoRewindModes": ["conversation", "files", "both"],
                                "blocks": blocks
                            }
                        }
                    }))
                }
                "paseo.rewind" => {
                    let params = request["params"].clone();
                    if params["mode"] != "files" {
                        phase_ref.fetch_add(1, Ordering::Relaxed);
                    }
                    rewinds_ref.lock().unwrap().push(params.clone());
                    Some(json!({
                        "ok": true,
                        "commandId": params["commandId"],
                        "sessionId": "paseo-session",
                        "messageId": params["messageId"],
                        "mode": params["mode"],
                        "revision": 99
                    }))
                }
                "commands.dispatch" if request["params"]["type"] == "view" => Some(json!({
                    "commandId": request["params"]["commandId"],
                    "sessionId": "paseo-session",
                    "revision": 10
                })),
                "models.list" => Some(json!({"models": {}, "errors": {}})),
                "git.branches" | "git.worktrees" | "git.index" | "git.diff" => None,
                other => panic!("unexpected method: {other}"),
            },
        );

        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("env", &json!({"id": "paseo:/repo", "cwd": "/repo"}))
            .unwrap();
        let summary = store
            .register_remote_summary(
                &project,
                &json!({
                    "projectId": "paseo:/repo",
                    "revision": 1,
                    "status": "idle",
                    "updatedAt": 100,
                    "session": {
                        "id": "paseo-session",
                        "title": "Rewind flow",
                        "harness": "claude",
                        "model": "claude:sonnet",
                        "runtimeMode": "full-access",
                        "modelSettings": {},
                        "blocks": []
                    }
                }),
            )
            .unwrap();
        let store = Arc::new(Mutex::new(store));
        let view = cx.update(|cx| {
            cx.new(|cx| {
                let mut view = Conversation::new(summary, store.clone(), cx);
                view.remote_state.client = Some(host.client.clone());
                view.load_remote(cx);
                view
            })
        });

        let wait_settled = |cx: &mut TestAppContext| {
            for _ in 0..1000 {
                cx.run_until_parked();
                if cx.update(|cx| {
                    let v = view.read(cx);
                    v.loaded && !v.remote_state.refreshing && !v.remote_state.rewinding
                }) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            cx.update(|cx| panic!("conversation did not settle: {}", view.read(cx).status));
        };
        wait_settled(cx);

        cx.update(|cx| {
            // 2 user blocks (each with qualified attachment metadata row) + 2 assistant blocks = 6 rows.
            assert_eq!(view.read(cx).transcript.read(cx).source_rows().len(), 6);
        });

        // 1. Rewind "both" with empty composer -> restores "Prompt 2 to rewind", clears snapshot
        //    so sessions.sync sends revision=None, and drops removed tail rows!
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.input
                    .update(cx, |input, cx| input.set_text(String::new(), cx));
                view.open_paseo_rewind_confirm(
                    "pm-2".into(),
                    "Prompt 2 to rewind".into(),
                    true,
                    None,
                    cx,
                );
                assert!(view.remote_state.rewind_confirm.is_some());
                view.execute_paseo_rewind("both", cx);
            });
        });
        wait_settled(cx);

        cx.update(|cx| {
            let v = view.read(cx);
            assert_eq!(v.input.read(cx).content, "Prompt 2 to rewind");
            let rows = v.transcript.read(cx).source_rows();
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0].text, "Prompt 1");
            assert_eq!(rows[2].text, "Reply 1");
        });
        {
            let calls = rewinds.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0]["sessionId"], "paseo-session");
            assert_eq!(calls[0]["messageId"], "pm-2");
            assert_eq!(calls[0]["mode"], "both");
            assert!(!calls[0]["commandId"].as_str().unwrap().is_empty());
            // Post-rewind sessions.sync must have requested a clean snapshot (None revision).
            let syncs = sync_revisions.lock().unwrap();
            assert_eq!(*syncs.last().unwrap(), None);
        }

        // 2. Rewind "files" with empty composer -> does NOT populate composer text!
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.input
                    .update(cx, |input, cx| input.set_text(String::new(), cx));
                view.open_paseo_rewind_confirm("pm-1".into(), "Prompt 1".into(), true, None, cx);
                view.execute_paseo_rewind("files", cx);
            });
        });
        wait_settled(cx);
        cx.update(|cx| {
            assert_eq!(view.read(cx).input.read(cx).content, "");
        });

        // 2b. Unrestorable prompt (images / truncated >32KB): refuses "conversation" & "both"
        //     with zero RPC mutations, while still allowing "files" only!
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.open_paseo_rewind_confirm("pm-1".into(), "Prompt 1".into(), false, None, cx);
                assert!(view.remote_state.rewind_confirm.is_some());
                view.execute_paseo_rewind("conversation", cx);
                assert!(view.remote_state.rewind_confirm.is_some());
                view.execute_paseo_rewind("both", cx);
                assert!(view.remote_state.rewind_confirm.is_some());
                view.close_paseo_rewind_confirm(cx);
            });
        });
        assert_eq!(rewinds.lock().unwrap().len(), 2);

        // 2c. Pending/paused local follow-up queue blocks opening and executing rewind!
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.follow_ups
                    .state
                    .messages
                    .push(monocode_core::follow_up::Message {
                        id: "q-1".into(),
                        text: "Queued follow-up".into(),
                        ..Default::default()
                    });
                view.follow_ups.state.paused = true;
                assert!(!view.can_paseo_rewind());
                view.open_paseo_rewind_confirm("pm-1".into(), "Prompt 1".into(), true, None, cx);
                assert!(view.remote_state.rewind_confirm.is_none());
                view.follow_ups.state.messages.clear();
                view.follow_ups.state.paused = false;
                assert!(view.can_paseo_rewind());
            });
        });
        assert_eq!(rewinds.lock().unwrap().len(), 2);

        // 3. Rewind "conversation" with non-empty composer -> preserves existing draft!
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.input.update(cx, |input, cx| {
                    input.set_text("Keep my typed draft".into(), cx)
                });
                view.open_paseo_rewind_confirm("pm-1".into(), "Prompt 1".into(), true, None, cx);
                view.execute_paseo_rewind("conversation", cx);
            });
        });
        wait_settled(cx);
        cx.update(|cx| {
            let v = view.read(cx);
            assert_eq!(v.input.read(cx).content, "Keep my typed draft");
            assert_eq!(v.transcript.read(cx).source_rows().len(), 0);
        });
        assert_eq!(rewinds.lock().unwrap().len(), 3);
    }

    #[gpui::test]
    fn stale_refresh_started_before_turn_cannot_truncate_optimistic_prompt(
        cx: &mut TestAppContext,
    ) {
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let sync_count = Arc::new(AtomicU64::new(0));
        let sync_ref = sync_count.clone();
        let started_tx = Mutex::new(Some(started_tx));
        let release_rx = Mutex::new(release_rx);

        let host = crate::runtime::remote::TestHost::with_capabilities(
            vec![
                "paseo.configure",
                "paseo.preserve-prose",
                "paseo.history-pages",
                "sessions.sync",
            ],
            move |request| match request["method"].as_str().unwrap() {
                "sessions.sync" => {
                    let n = sync_ref.fetch_add(1, Ordering::Relaxed);
                    if n == 1 {
                        if let Some(tx) = started_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let _ = release_rx.lock().unwrap().recv();
                    }
                    Some(json!({
                        "kind": "snapshot",
                        "value": {
                            "projectId": "paseo:/repo",
                            "revision": 10 + n,
                            "status": "idle",
                            "runId": null,
                            "updatedAt": 100 + n,
                            "session": {
                                "id": "paseo-session",
                                "title": "Race test",
                                "harness": "claude",
                                "model": "claude:sonnet",
                                "runtimeMode": "full-access",
                                "modelSettings": {},
                                "historyWindow": {"epoch": "e1", "before": null},
                                "blocks": [
                                    {
                                        "id": "e1:1",
                                        "role": "user",
                                        "text": "Earlier prompt",
                                        "sentAt": 1000,
                                        "startedAt": 1000
                                    }
                                ]
                            }
                        }
                    }))
                }
                "commands.dispatch" if request["params"]["type"] == "view" => Some(json!({
                    "commandId": request["params"]["commandId"],
                    "sessionId": "paseo-session",
                    "revision": 10
                })),
                "models.list" => Some(json!({"models": {}, "errors": {}})),
                "git.branches" | "git.worktrees" | "git.index" | "git.diff" => None,
                other => panic!("unexpected method: {other}"),
            },
        );

        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("env", &json!({"id": "paseo:/repo", "cwd": "/repo"}))
            .unwrap();
        let summary = store
            .register_remote_summary(
                &project,
                &json!({
                    "projectId": "paseo:/repo",
                    "revision": 1,
                    "status": "idle",
                    "updatedAt": 100,
                    "session": {
                        "id": "paseo-session",
                        "title": "Race test",
                        "harness": "claude",
                        "model": "claude:sonnet",
                        "runtimeMode": "full-access",
                        "modelSettings": {},
                        "blocks": []
                    }
                }),
            )
            .unwrap();
        let summary_id = summary.id;
        let store = Arc::new(Mutex::new(store));
        let view = cx.update(|cx| {
            cx.new(|cx| {
                let mut view = Conversation::new(summary, store.clone(), cx);
                view.remote_state.client = Some(host.client.clone());
                view.load_remote(cx);
                view
            })
        });
        for _ in 0..1000 {
            cx.run_until_parked();
            if cx.update(|cx| {
                let v = view.read(cx);
                v.loaded && !v.remote_state.refreshing
            }) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        // Start a background idle refresh, pause it inside sessions.sync, then simulate
        // a user submitting an optimistic prompt while that stale refresh is in flight.
        cx.update(|cx| view.update(cx, |v, cx| v.refresh_remote_snapshot(cx)));
        let mut started = false;
        for _ in 0..1000 {
            cx.run_until_parked();
            if started_rx.try_recv().is_ok() {
                started = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(started, "second sessions.sync should start");
        cx.update(|cx| {
            view.update(cx, |v, cx| {
                v.begin_turn(cx);
                let settings = v.settings.clone();
                v.transcript
                    .update(cx, |t, cx| t.submit_prompt("Fresh optimistic prompt", &settings, cx));
            });
        });
        // Update stored metadata while the stale refresh is paused; the discarded refresh
        // must not overwrite this newer title in the Store either.
        {
            let guard = store.lock().unwrap();
            let mut latest = guard.remote_session(summary_id).unwrap().unwrap();
            latest.summary.title = "Fresh title after send".into();
            guard.save_remote_session(&latest).unwrap();
        }
        let rows_before_release = cx.update(|cx| {
            view.read(cx)
                .transcript
                .read(cx)
                .source_rows()
                .iter()
                .map(|r| r.text.clone())
                .collect::<Vec<_>>()
        });
        assert!(rows_before_release.iter().any(|t| t == "Fresh optimistic prompt"));

        // Release the stale pre-send refresh and verify it does NOT truncate the optimistic prompt.
        let _ = release_tx.send(());
        for _ in 0..1000 {
            cx.run_until_parked();
            if cx.update(|cx| !view.read(cx).remote_state.refreshing) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        cx.update(|cx| {
            let v = view.read(cx);
            assert!(v.busy, "stale refresh must not disturb active turn");
            let texts: Vec<String> = v
                .transcript
                .read(cx)
                .source_rows()
                .iter()
                .map(|r| r.text.clone())
                .collect();
            assert!(
                texts.iter().any(|t| t == "Fresh optimistic prompt"),
                "stale pre-send refresh must not truncate optimistic prompt; got {texts:?}"
            );
        });
        assert_eq!(
            store
                .lock()
                .unwrap()
                .remote_session(summary_id)
                .unwrap()
                .unwrap()
                .summary
                .title,
            "Fresh title after send",
            "discarded stale refresh must not overwrite newer saved metadata in the Store"
        );
    }
}
