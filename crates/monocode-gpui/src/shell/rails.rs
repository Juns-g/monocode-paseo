//! Sidebar.tsx's rails: an orchestrator's agents (OrchestrationSidebarAgents,
//! `tree`) and the sessions an /operator thread started hang off a line under
//! its row. Rails follow selection and activity by default. Paseo also lets
//! the user open or close the children directly.
use super::*;
use crate::reveal::{Disclosure, bezier};
use std::time::{Duration, Instant};

/// RevealHeight's `reveal-height-in` and `reveal-height-out`.
const OPEN: Duration = Duration::from_millis(240);
const CLOSE: Duration = Duration::from_millis(180);
/// Children a Paseo parent shows before the rest fold into one row.
const PASEO_CHILD_LIMIT: usize = 3;
/// The root, child and grandchild each use one visual level.
const PASEO_RAIL_DEPTH: usize = 3;

#[derive(Default)]
pub(crate) struct Rails {
    motions: HashMap<i64, Motion>,
    /// Agent rows opened to their details, by lead and task.
    open_tasks: HashSet<(i64, usize)>,
    /// Explicit disclosure choices for Paseo parent sessions in this window.
    pub(super) paseo_disclosures: HashMap<i64, bool>,
    /// Paseo parents whose full child list is shown rather than the first few.
    pub(super) paseo_show_all: HashSet<i64>,
    pub(super) paseo_folded_query: Option<String>,
    /// This frame's /operator groups, and the sessions they took from the list.
    pub(super) started: HashMap<i64, Vec<i64>>,
    pub(super) children: HashSet<i64>,
    /// Children on other hosts, by the open parent whose tree names them.
    pub(super) virtuals: HashMap<i64, Vec<crate::conversation::CrossHostChild>>,
    virtual_session_ids: HashMap<(i64, usize), i64>,
    frames: Option<gpui::Task<()>>,
}
/// Counts of a collapsed parent's children by status bucket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ChildRailSummary {
    pub total: usize,
    pub needs_input: usize,
    pub failed: usize,
    pub attention: usize,
    pub working: usize,
    pub done: usize,
}
impl ChildRailSummary {
    pub(super) fn record(&mut self, bucket: crate::paseo_host::StatusBucket) {
        use crate::paseo_host::StatusBucket;
        self.total += 1;
        match bucket {
            StatusBucket::NeedsInput => self.needs_input += 1,
            StatusBucket::Failed => self.failed += 1,
            StatusBucket::Attention => self.attention += 1,
            StatusBucket::Working => self.working += 1,
            StatusBucket::Done => self.done += 1,
        }
    }
    fn count(&self, bucket: crate::paseo_host::StatusBucket) -> usize {
        use crate::paseo_host::StatusBucket;
        match bucket {
            StatusBucket::NeedsInput => self.needs_input,
            StatusBucket::Failed => self.failed,
            StatusBucket::Attention => self.attention,
            StatusBucket::Working => self.working,
            StatusBucket::Done => self.done,
        }
    }
    /// The most urgent bucket any child is in.
    pub(super) fn highest_priority(&self) -> crate::paseo_host::StatusBucket {
        crate::paseo_host::StatusBucket::ALL
            .into_iter()
            .find(|b| self.count(*b) > 0)
            .unwrap_or(crate::paseo_host::StatusBucket::Done)
    }
    pub(super) fn top_count(&self) -> usize {
        self.count(self.highest_priority())
    }
    /// `total` when all children share the top bucket or are done, else
    /// `top/total`.
    pub(super) fn compact_text(&self) -> String {
        let top = self.top_count();
        if self.highest_priority() == crate::paseo_host::StatusBucket::Done || top == self.total {
            self.total.to_string()
        } else {
            format!("{top}/{}", self.total)
        }
    }
    pub(super) fn aria_summary(&self) -> String {
        let parts: Vec<String> = crate::paseo_host::StatusBucket::ALL
            .into_iter()
            .filter(|b| self.count(*b) > 0)
            .map(|b| format!("{} {}", self.count(b), crate::i18n::t(b.label())))
            .collect();
        let header = if self.total == 1 {
            crate::i18n::t("1 child conversation")
        } else {
            crate::i18n::t("{count} child conversations")
                .replace("{count}", &self.total.to_string())
        };
        if parts.is_empty() {
            header
        } else {
            format!("{header}: {}", parts.join(", "))
        }
    }
}
#[derive(Clone, Copy)]
struct Motion {
    open: bool,
    from: f32,
    start: Instant,
}
impl Motion {
    fn value(&self, now: Instant) -> f32 {
        let (duration, curve) = if self.open {
            (OPEN, (0.2, 0., 0., 1.))
        } else {
            (CLOSE, (0.4, 0., 1., 1.))
        };
        let t = (now.saturating_duration_since(self.start).as_secs_f32() / duration.as_secs_f32())
            .clamp(0., 1.);
        let eased = bezier(t, curve.0, curve.1, curve.2, curve.3);
        let target = if self.open { 1. } else { 0. };
        self.from + (target - self.from) * eased
    }
    fn settled(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= if self.open { OPEN } else { CLOSE }
    }
}

/// A child on a Paseo parent's rail: a listed session, or the `ix`th child on
/// another host that the parent's tree names.
#[derive(Clone, Copy)]
pub(super) enum ChildEntry {
    Real(i64),
    Virtual(usize),
}

struct CrossHostPreview {
    title: String,
    place: String,
    provider: String,
    bucket: crate::paseo_host::StatusBucket,
}

impl Render for CrossHostPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("sidebar-cross-host-preview")
            .debug_selector(|| "sidebar-cross-host-preview".into())
            .max_w(px(280.))
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(content(0.15))
            .bg(pane_fill())
            .text_size(px(12.))
            .text_color(content(0.85))
            .child(self.title.clone())
            .when(!self.place.is_empty(), |d| {
                d.child(div().text_color(content(0.55)).child(self.place.clone()))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_color(content(0.55))
                    .when(!self.provider.is_empty(), |d| {
                        d.child(provider_icon(&self.provider, 12.))
                            .child(Kind::from_id(&self.provider).label())
                            .child("·")
                    })
                    .child(crate::i18n::t(self.bucket.label())),
            )
    }
}

struct ParentJumpTooltip(String);

impl Render for ParentJumpTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(content(0.15))
            .bg(pane_fill())
            .text_size(px(11.))
            .text_color(content(0.85))
            .child(self.0.clone())
    }
}

#[derive(Clone)]
enum ParentJump {
    Local(i64),
    Remote(crate::conversation::OpenPaseoAgent),
}

struct OrphanParentBadge {
    label: String,
    tooltip: String,
    jump: Option<ParentJump>,
}

pub(super) fn status_bucket_color(bucket: crate::paseo_host::StatusBucket) -> gpui::Hsla {
    use crate::paseo_host::StatusBucket;
    match bucket {
        StatusBucket::NeedsInput | StatusBucket::Attention => rgb(0xf59e0b).into(),
        StatusBucket::Failed => rgb(0xf43f5e).into(),
        StatusBucket::Working => rgb(0x38bdf8).into(),
        StatusBucket::Done => rgb(0x34d399).into(),
    }
}

fn cross_host_bucket(child: &crate::conversation::CrossHostChild) -> crate::paseo_host::StatusBucket {
    use crate::paseo_host::StatusBucket;
    if child.needs_input {
        return StatusBucket::NeedsInput;
    }
    match child.status.as_str() {
        "error" => StatusBucket::Failed,
        "attention" => StatusBucket::Attention,
        "running" => StatusBucket::Working,
        _ => StatusBucket::Done,
    }
}

fn paseo_parent(details: &serde_json::Value) -> Option<(&str, Option<&str>)> {
    footer_status::detail_subagent_parent(details).or_else(|| {
        [
            &details["paseo.parent-agent-id"],
            &details["labels"]["paseo.parent-agent-id"],
            &details["parentAgentId"],
        ]
        .into_iter()
        .find_map(|v| v.as_str().filter(|id| !id.is_empty()))
        .map(|id| {
            let server = details["paseoSubagentParentServerId"]
                .as_str()
                .filter(|s| !s.is_empty());
            (id, server)
        })
    })
}

/// What hangs under a sidebar row.
pub(crate) enum Rail {
    /// Sessions this /operator thread started, newest first.
    Started(Vec<i64>),
    /// This orchestrator's agents.
    Agents(monocode_core::orchestration::Summary),
}

/// `.zen-phase-step.orchestration-tree-step`: a step branching off the
/// transcript's tool rail, its row 2px lower inside the step's padding.
pub(crate) fn step(last: bool, child: impl IntoElement) -> gpui::Div {
    div()
        .relative()
        .pl(px(20.))
        .py(px(2.))
        .child(crate::activity::rail_branch_at(last, true, 2.))
        .child(child)
}

impl Shell {
    fn in_play(&self, id: i64, cx: &App) -> bool {
        (self.workspace.active == Some(id) && !self.mono_active(cx))
            || self.selected_sessions.contains(&id)
            || ((self.session_summaries.contains_key(&id) || self.sessions.contains_key(&id))
                && self.session_metadata(id, cx).responding())
    }
    /// Paseo keeps immediate parent links. The original Operator rail groups
    /// launches under the listed caller at the head of the chain.
    pub(super) fn started_groups(
        &self,
        project: &str,
        ids: &[i64],
        cx: &App,
    ) -> (HashMap<i64, Vec<i64>>, HashSet<i64>) {
        let listed: HashSet<i64> = ids.iter().copied().collect();
        if crate::paseo_host::project_ui(&self.workspace.preferences) {
            return self.paseo_started_groups(project, ids, &listed, cx);
        }
        let caller = |id: i64| {
            self.started_by
                .get(&id)
                .copied()
                .filter(|p| listed.contains(p))
        };
        let mut groups: HashMap<i64, Vec<i64>> = HashMap::new();
        let mut children = HashSet::new();
        for &id in ids {
            let Some(mut root) = caller(id) else {
                continue;
            };
            let mut seen = HashSet::from([id]);
            while let Some(up) = caller(root) {
                if !seen.insert(root) {
                    break;
                }
                root = up;
            }
            children.insert(id);
            groups.entry(root).or_default().push(id);
        }
        (groups, children)
    }

    fn paseo_started_groups(
        &self,
        project: &str,
        ids: &[i64],
        listed: &HashSet<i64>,
        cx: &App,
    ) -> (HashMap<i64, Vec<i64>>, HashSet<i64>) {
        if ids.is_empty() {
            return (HashMap::new(), HashSet::new());
        }
        let possible_parents = self.order.iter().chain(ids).copied().collect();
        let cross = self.cross_project_children(project, &possible_parents, cx);
        let candidates: HashSet<_> = ids.iter().chain(&cross).copied().collect();
        let lookup = self.build_agent_lookup();
        let parents: HashMap<_, _> = candidates
            .iter()
            .filter_map(|&id| {
                let remote = self.remote_details.get(&id).and_then(paseo_parent);
                let resolved = remote.and_then(|(agent, server)| {
                    lookup
                        .resolve(self.session_env_id(id).as_deref(), agent, server)
                        .filter(|&parent| parent != id)
                });
                let parent = resolved.or_else(|| {
                    if remote.is_some_and(|(_, server)| server.is_some()) {
                        None
                    } else {
                        self.started_by.get(&id).copied()
                    }
                })?;
                (parent != id && candidates.contains(&parent)).then_some((id, parent))
            })
            .collect();
        let mut groups: HashMap<i64, Vec<i64>> = HashMap::new();
        let mut children = HashSet::new();
        for &id in ids.iter().chain(&cross) {
            let Some(&parent) = parents.get(&id) else {
                continue;
            };
            let mut seen = HashSet::from([id]);
            let mut ancestor = parent;
            let mut anchored = false;
            while seen.insert(ancestor) {
                anchored |= listed.contains(&ancestor);
                let Some(&up) = parents.get(&ancestor) else {
                    if anchored {
                        groups.entry(parent).or_default().push(id);
                        if listed.contains(&id) {
                            children.insert(id);
                        }
                    }
                    break;
                };
                ancestor = up;
            }
        }
        (groups, children)
    }

    pub(super) fn paseo_is_subagent(&self, id: i64) -> bool {
        self.started_by.get(&id).is_some_and(|&parent| parent != id)
            || self.remote_details.get(&id).is_some_and(|details| {
                paseo_parent(details).is_some() || details["isSubagent"].as_bool() == Some(true)
            })
    }

    pub(super) fn paseo_hidden_child_count(&self, cx: &App) -> usize {
        let local: HashSet<_> = self
            .sidebar_session_ids(cx)
            .into_iter()
            .filter(|id| self.paseo_is_subagent(*id))
            .chain(self.rails.started.values().flatten().copied())
            .chain(self.rails.virtual_session_ids.values().copied())
            .collect();
        let virtuals: HashSet<_> = self
            .rails
            .virtuals
            .iter()
            .flat_map(|(&parent, children)| {
                children.iter().enumerate().filter_map(move |(ix, child)| {
                    (!self.rails.virtual_session_ids.contains_key(&(parent, ix)))
                        .then_some((&child.target.server_id, &child.target.agent_id))
                })
            })
            .collect();
        local.len() + virtuals.len()
    }

    pub(super) fn sidebar_preview_delay(&self, id: i64) -> Duration {
        let child = self.paseo_nested_child(id)
            || self.paseo_is_subagent(id)
            || self.rails.virtual_session_ids.values().any(|&child| child == id);
        Duration::from_millis(if child { 250 } else { 120 })
    }

    pub(super) fn finish_paseo_agent_open(
        &mut self,
        id: i64,
        split_at: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match split_at {
            Some(revision) if revision == self.navigation_revision => {
                self.open_session_in_right_split(id, window, cx);
            }
            Some(_) => {} // A remote lookup finished after the user navigated away.
            None => self.open(id, window, cx),
        }
    }

    pub(super) fn open_session_in_right_split(
        &mut self,
        local_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_session_in_split(local_id, SplitDir::Right, window, cx);
    }

    pub(super) fn open_session_in_split(
        &mut self,
        local_id: i64,
        dir: SplitDir,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.session_summaries.contains_key(&local_id) || self.deleting.contains(&local_id) {
            return;
        }
        let Some(tab) = self.workspace.active_tab() else {
            self.open(local_id, window, cx);
            return;
        };
        let layout = self.workspace.layout(tab);
        if layout.contains(local_id) {
            if layout.root_dir().is_some_and(|existing| existing != dir) {
                self.workspace.toggle_split_dir(tab);
            }
            self.open(local_id, window, cx);
            return;
        }
        if self.ensure_session(local_id, cx).is_none() {
            return;
        }
        self.navigation_revision += 1;
        let before = layout.leaves();
        if layout.is_split() {
            let primary = layout.first_leaf();
            let secondary = layout
                .neighbor(primary, Edge::Right)
                .or_else(|| layout.neighbor(primary, Edge::Bottom))
                .unwrap_or_else(|| before[1].id);
            if self.workspace.tab_of(local_id).is_some() && !self.workspace.close_pane(local_id) {
                self.workspace.close(local_id);
            }
            self.workspace.swap_session(secondary, local_id);
            if let Some(new_tab) = self.workspace.tab_of(local_id)
                && self
                    .workspace
                    .layout(new_tab)
                    .root_dir()
                    .is_some_and(|existing| existing != dir)
            {
                self.workspace.toggle_split_dir(new_tab);
            }
            if let Some(key) = self.workspace.tab_of(local_id) {
                self.replace_title_tab_key(tab, key);
            }
            // Keep the running shell alive when the reused pane held a terminal.
            if self.workspace.terminal_panes.contains_key(&secondary) {
                self.workspace.open(secondary);
            }
        } else {
            // Workspace::split uses the focused leaf and takes care of moving
            // sessions already open in another tab.
            self.workspace.split(local_id, dir);
        }
        self.workspace.open(local_id);
        self.begin_pane_motion(before, cx);
        self.fit_sidebar(cx);
        self.activate_session(local_id, window, cx);
        self.settle_mono_panes(window, cx);
        self.invalidate_chrome(cx);
    }

    fn paseo_rail_open(&self, id: i64) -> bool {
        !self.paseo_main_only()
            && self
                .rails
                .paseo_disclosures
                .get(&id)
                .copied()
                .unwrap_or_else(|| self.sidebar_search_reveals_groups())
    }

    pub(super) fn append_paseo_navigation(&self, id: i64, navigation: &mut Vec<i64>, cx: &App) {
        navigation.push(id);
        if self.paseo_rail_open(id)
            && let Some(children) = self.rails.started.get(&id)
        {
            let (entries, _) = self.paseo_rail_children(id, children, cx);
            for entry in entries {
                if let ChildEntry::Real(child) = entry {
                    self.append_paseo_navigation(child, navigation, cx);
                }
            }
        }
    }
    /// Orchestrated workers live on their lead's rail, never in the list.
    pub(super) fn orchestration_worker(&self, id: i64) -> bool {
        self.orchestration_summaries
            .values()
            .any(|s| s.tasks.iter().any(|t| t.session == Some(id)))
    }
    fn rail(&self, id: i64, started: &HashMap<i64, Vec<i64>>) -> Option<Rail> {
        let child_rail = started
            .get(&id)
            .filter(|c| !c.is_empty() || self.rails.virtuals.contains_key(&id))
            .map(|c| Rail::Started(c.clone()));
        if crate::paseo_host::project_ui(&self.workspace.preferences) {
            if self.paseo_main_only() {
                return None;
            }
            if child_rail.is_some() {
                return child_rail;
            }
        }
        if let Some(summary) = self.orchestration_summaries.get(&id)
            && !summary.tasks.is_empty()
        {
            return Some(Rail::Agents(summary.clone()));
        }
        child_rail
    }
    fn rail_open(&self, id: i64, rail: &Rail, cx: &App) -> bool {
        match rail {
            // orchestrationExpanded: the lead in view, chosen or working.
            Rail::Agents(_) => self.in_play(id, cx),
            Rail::Started(children) => {
                if crate::paseo_host::project_ui(&self.workspace.preferences) {
                    // Paseo child rails stay collapsed by default even when the parent
                    // conversation is clicked/active; users expand them explicitly via
                    // the chevron toggle or collapsed status badge (search auto-reveals).
                    return self.paseo_rail_open(id);
                }
                self.in_play(id, cx) || children.iter().any(|c| self.in_play(*c, cx))
            }
        }
    }

    /// The bucket a child shows in the parent's collapsed badge. A child that
    /// finished while unseen counts as needing attention, as its own row does.
    pub(super) fn sidebar_status_bucket(&self, id: i64, cx: &App) -> crate::paseo_host::StatusBucket {
        let m = self.session_metadata(id, cx);
        let details = self
            .remote_details
            .get(&id)
            .unwrap_or(&serde_json::Value::Null);
        crate::paseo_host::StatusBucket::from_details(details, m.busy, m.needs_approval())
    }

    fn child_status_bucket(&self, id: i64, cx: &App) -> crate::paseo_host::StatusBucket {
        use crate::paseo_host::StatusBucket;
        let bucket = self.sidebar_status_bucket(id, cx);
        if bucket == StatusBucket::Done && self.unseen_finished.contains(&id) {
            StatusBucket::Attention
        } else {
            bucket
        }
    }
    pub(super) fn child_rail_summary(&self, children: &[i64], cx: &App) -> ChildRailSummary {
        let mut summary = ChildRailSummary::default();
        for &child in children {
            if !self.session_summaries.contains_key(&child) && !self.sessions.contains_key(&child) {
                continue;
            }
            summary.record(self.child_status_bucket(child, cx));
        }
        summary
    }
    /// A parent's collapsed badge includes descendants hidden behind its rail.
    pub(super) fn rail_summary(&self, id: i64, children: &[i64], cx: &App) -> ChildRailSummary {
        let mut summary = ChildRailSummary::default();
        let mut branches = vec![(id, children)];
        while let Some((parent, children)) = branches.pop() {
            for child in self.rails.virtuals.get(&parent).into_iter().flatten() {
                summary.record(cross_host_bucket(child));
            }
            for &child in children {
                if self.session_summaries.contains_key(&child) || self.sessions.contains_key(&child) {
                    summary.record(self.child_status_bucket(child, cx));
                }
                if let Some(children) = self.rails.started.get(&child) {
                    branches.push((child, children));
                }
            }
        }
        summary
    }
    /// The children a Paseo parent's rail lists, and how many fold behind its
    /// "N more" row (`Some(0)` once they are all shown).
    pub(super) fn paseo_rail_children(
        &self,
        id: i64,
        children: &[i64],
        cx: &App,
    ) -> (Vec<ChildEntry>, Option<usize>) {
        // Needing the user or running first, then the most recent, whichever
        // host a child is on.
        let mut keyed: Vec<_> = children
            .iter()
            .map(|&child| {
                let at = self.session_metadata(child, cx).summary.updated_at;
                ((self.child_status_bucket(child, cx), std::cmp::Reverse(at)), ChildEntry::Real(child))
            })
            .chain(
                self.rails
                    .virtuals
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(|(ix, child)| {
                        (
                            (cross_host_bucket(child), std::cmp::Reverse(child.updated_at)),
                            ChildEntry::Virtual(ix),
                        )
                    }),
            )
            .collect();
        keyed.sort_by_key(|(key, _)| *key);
        let ordered: Vec<ChildEntry> = keyed.into_iter().map(|(_, entry)| entry).collect();
        if ordered.len() <= PASEO_CHILD_LIMIT {
            return (ordered, None);
        }
        if self.rails.paseo_show_all.contains(&id) {
            return (ordered, Some(0));
        }
        let hidden = ordered.len() - PASEO_CHILD_LIMIT;
        (ordered[..PASEO_CHILD_LIMIT].to_vec(), Some(hidden))
    }
    fn paseo_child_row(
        &self,
        key: impl Into<gpui::ElementId>,
        mark_selector: String,
        title: String,
        provider: &str,
        bucket: crate::paseo_host::StatusBucket,
    ) -> gpui::Stateful<gpui::Div> {
        let color = status_bucket_color(bucket);
        let status_label = crate::i18n::t(bucket.label());
        let aria = if provider.is_empty() {
            format!("{title}, {status_label}")
        } else {
            format!("{title}, {}, {status_label}", Kind::from_id(provider).label())
        };
        let harness_mark = if provider.is_empty() {
            div()
                .debug_selector(move || mark_selector)
                .size(px(13.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(icon("bot", 13.).text_color(content(0.45)))
        } else {
            provider_icon(provider, 13.).debug_selector(move || mark_selector)
        };
        div()
            .id(key)
            .aria_label(aria)
            .role(Role::Button)
            .group("paseo-tree-child")
            .cursor_pointer()
            .relative()
            .h(px(28.))
            .px_1()
            .rounded_md()
            .flex()
            .items_center()
            .gap_1()
            .hover(|s| s.bg(content(0.06)))
            .child(
                div().size(px(9.)).flex_shrink_0().rounded_full()
                    .border_1().border_color(color)
                    .child(div().m(px(1.)).size(px(5.)).rounded_full().bg(color).opacity(0.32)),
            )
            .child(harness_mark)
            .child(
                div().flex_1().min_w_0().truncate().text_size(px(12.))
                    .text_color(content(0.75)).child(title),
            )
    }

    fn child_split_button(
        &self,
        id: impl Into<gpui::ElementId>,
    ) -> gpui::Stateful<gpui::Div> {
        crate::right_panel::icon_action(id, crate::i18n::t("Open in right split"), "panel-right", true)
            .opacity(0.)
            .group_hover("paseo-tree-child", |s| s.opacity(1.))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    fn cross_host_row(&self, parent: i64, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let child = self.rails.virtuals[&parent][ix].clone();
        let target = child.target.clone();
        let split_target = target.clone();
        let bucket = cross_host_bucket(&child);
        let place = if child.host.is_empty() { child.project.clone() } else { child.host.clone() };
        let key = format!("sidebar-cross-host-{parent}-{}-{}", target.server_id, target.agent_id);
        let split_key = format!("{key}-split");
        let local = self.rails.virtual_session_ids.get(&(parent, ix)).copied();
        let provider = if !child.provider.is_empty() {
            child.provider.clone()
        } else if let Some(id) = local {
            self.session_metadata(id, cx).summary.provider.clone()
        } else {
            String::new()
        };
        let anchor = AnchorSlot::default();
        self.paseo_child_row(
            gpui::SharedString::from(key.clone()),
            format!("{key}-provider"),
            target.title.clone(),
            &provider,
            bucket,
        )
            .debug_selector(move || key)
            .when(!place.is_empty(), |d| {
                d.child(div().min_w_0().max_w(px(65.)).truncate().text_size(px(10.))
                    .text_color(content(0.45)).child(place))
            })
            .child(
                self.child_split_button(gpui::SharedString::from(split_key.clone()))
                    .debug_selector(move || split_key)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if let Some(id) = local {
                            this.open_session_in_right_split(id, window, cx);
                        } else {
                            this.open_paseo_agent(
                                split_target.clone(), Some(this.navigation_revision), window, cx,
                            );
                        }
                    })),
            )
            .when_some(local, |d, id| {
                d.child(anchor.probe()).on_hover(cx.listener(move |this, hovered, window, cx| {
                    this.hover_session(id, anchor.clone(), *hovered, true, window, cx);
                }))
            })
            .when(local.is_none(), |d| {
                let title = child.target.title;
                let place = [child.project, child.host].into_iter()
                    .filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                let preview_provider = provider.clone();
                d.tooltip_show_delay(Duration::from_millis(250))
                    .tooltip(move |_, cx| cx.new(|_| CrossHostPreview {
                        title: title.clone(),
                        place: place.clone(),
                        provider: preview_provider.clone(),
                        bucket,
                    }).into())
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.pending_paseo_agent_open = Some(target.clone());
                cx.notify();
            }))
            .into_any_element()
    }

    fn orphan_parent_badge(&self, id: i64, cx: &App) -> OrphanParentBadge {
        let remote = self.remote_details.get(&id).and_then(paseo_parent);
        let local_parent = remote
            .and_then(|(agent, server)| {
                self.build_agent_lookup()
                    .resolve(self.session_env_id(id).as_deref(), agent, server)
                    .filter(|&parent| parent != id)
            })
            .or_else(|| {
                self.started_by
                    .get(&id)
                    .copied()
                    .filter(|&parent| {
                        parent != id
                            && (self.session_summaries.contains_key(&parent)
                                || self.sessions.contains_key(&parent))
                    })
            });
        if let Some(parent_id) = local_parent {
            let parent_meta = self.session_metadata(parent_id, cx);
            let parent_title = parent_meta.display_title();
            let parent_cwd = &parent_meta.summary.cwd;
            let child_env = self.session_env_id(id);
            let parent_env = self.session_env_id(parent_id);
            let host_part = parent_env
                .as_deref()
                .filter(|env| Some(*env) != child_env.as_deref())
                .map(|env| {
                    crate::conversation::paseo_descendants::short_host_label(
                        &self.host_label_for(env),
                    )
                })
                .filter(|s| !s.is_empty());
            let proj_part = (*parent_cwd != self.workspace.project)
                .then(|| self.project_label(parent_cwd))
                .filter(|s| !s.is_empty());
            let label = match (host_part, proj_part) {
                (Some(h), Some(p)) => format!("{h} · {p}"),
                (Some(h), None) => h,
                (None, Some(p)) => p,
                (None, None) => parent_title.clone(),
            };
            return OrphanParentBadge {
                label,
                tooltip: crate::i18n::t("Jump to parent: {title}")
                    .replace("{title}", &parent_title),
                jump: Some(ParentJump::Local(parent_id)),
            };
        }
        if let Some((agent_id, server_opt)) = remote {
            let server_id = server_opt
                .map(str::to_owned)
                .or_else(|| self.session_env_id(id));
            let host_label = server_opt
                .map(|srv| self.host_label_for(srv))
                .unwrap_or_default();
            let label = (!host_label.is_empty())
                .then(|| crate::conversation::paseo_descendants::short_host_label(&host_label))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| crate::i18n::t("Subagent"));
            return OrphanParentBadge {
                label,
                tooltip: crate::i18n::t("Jump to parent conversation"),
                jump: server_id.map(|server_id| {
                    ParentJump::Remote(crate::conversation::OpenPaseoAgent {
                        server_id,
                        host_label,
                        agent_id: agent_id.to_owned(),
                        cwd: String::new(),
                        title: String::new(),
                        open_in_split: false,
                    })
                }),
            };
        }
        OrphanParentBadge {
            label: crate::i18n::t("Subagent"),
            tooltip: String::new(),
            jump: None,
        }
    }

    fn render_orphan_parent_badge(
        &self,
        id: i64,
        badge: OrphanParentBadge,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pill = div()
            .flex_shrink_0()
            .max_w(px(96.))
            .px(px(4.))
            .rounded(px(4.))
            .bg(content(0.05))
            .truncate()
            .text_size(px(10.))
            .line_height(px(15.))
            .text_color(content(0.5));
        let Some(jump) = badge.jump else {
            return pill.child(badge.label).into_any_element();
        };
        let tip = badge.tooltip;
        pill.id(("sidebar-subagent-parent", id as usize))
            .debug_selector(move || format!("sidebar-subagent-parent-{id}"))
            .cursor_pointer()
            .hover(|s| s.bg(content(0.12)).text_color(content(0.85)))
            .child(format!("↗ {}", badge.label))
            .when(!tip.is_empty(), |d| {
                d.tooltip(move |_, cx| cx.new(|_| ParentJumpTooltip(tip.clone())).into())
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                match &jump {
                    ParentJump::Local(parent_id) => {
                        if event.modifiers().alt {
                            this.open_session_in_right_split(*parent_id, window, cx);
                        } else {
                            this.activate_session(*parent_id, window, cx);
                        }
                    }
                    ParentJump::Remote(target) => {
                        this.pending_paseo_agent_open = Some(crate::conversation::OpenPaseoAgent {
                            open_in_split: event.modifiers().alt,
                            ..target.clone()
                        });
                        cx.notify();
                    }
                }
            }))
            .into_any_element()
    }

    pub(super) fn paseo_orphan_subagent_entry(
        &self,
        id: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let badge = self.orphan_parent_badge(id, cx);
        let row = self.paseo_local_child_row_inner(id, Some(badge), cx);
        let subtree = self
            .rails
            .started
            .get(&id)
            .filter(|_| self.paseo_rail_open(id))
            .map(|children| self.paseo_tree(id, children, 2, cx));
        div()
            .flex()
            .flex_col()
            .child(row)
            .children(subtree)
            .into_any_element()
    }

    fn paseo_local_child_row(&self, id: i64, cx: &mut Context<Self>) -> AnyElement {
        self.paseo_local_child_row_inner(id, None, cx)
    }

    fn paseo_local_child_row_inner(
        &self,
        id: i64,
        origin_badge: Option<OrphanParentBadge>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let anchor = self.session_row_bounds.get(&id).cloned().unwrap_or_default();
        self.sidebar_list.track_anchor(anchor.clone());
        let session = self.session_metadata(id, cx);
        let title = session.display_title();
        let provider = session.summary.provider.clone();
        let project = &session.summary.cwd;
        let rail = self.rails.started.get(&id).map(|children| Rail::Started(children.clone()));
        let open = self.paseo_rail_open(id);
        self.paseo_child_row(
            ("sidebar-session", id as usize),
            format!("sidebar-child-provider-{id}"),
            title,
            &provider,
            self.child_status_bucket(id, cx),
        )
            .debug_selector(move || format!("sidebar-session-{id}"))
            .aria_selected(self.selected_sessions.contains(&id) || self.workspace.active == Some(id))
            .when(self.selected_sessions.contains(&id) || self.workspace.active == Some(id), |d| {
                d.bg(content(0.1))
            })
            .when(origin_badge.is_none() && *project != self.workspace.project, |d| {
                let tag = self
                    .aggregated_remote_host_label(project)
                    .filter(|_| self.project_in_sidebar_scope(&self.workspace.project, project))
                    .unwrap_or_else(|| self.project_label(project));
                d.child(
                    div()
                        .debug_selector(move || format!("session-project-{id}"))
                        .min_w_0()
                        .max_w(px(65.))
                        .truncate()
                        .text_size(px(10.))
                        .text_color(content(0.45))
                        .child(tag),
                )
            })
            .children(origin_badge.map(|badge| self.render_orphan_parent_badge(id, badge, cx)))
            .when(self.deleting.contains(&id), |d| d.opacity(0.5))
            .child(anchor.probe())
            .children(self.paseo_child_rail_button(id, rail.as_ref().map(|rail| (rail, open)), cx))
            .child(
                self.child_split_button(("sidebar-child-split", id as usize))
                    .debug_selector(move || format!("sidebar-child-split-{id}"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_session_in_right_split(id, window, cx);
                    })),
            )
            .on_hover(cx.listener(move |this, hovered, window, cx| {
                this.hover_session(id, anchor.clone(), *hovered, true, window, cx);
            }))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                if !std::mem::take(&mut this.skip_session_click) {
                    this.select_sidebar_session_clicked(id, event.modifiers(), event.click_count(), window, cx);
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, _, _| {
                this.skip_session_click = false;
                this.tab_drag = None;
                this.pane_drag = Some(PaneDrag {
                    source: DragSource::Session(id),
                    start: event.position,
                    position: event.position,
                    active: false,
                    over: None,
                    insert: None,
                });
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.context_selection = !this.selected_sessions.contains(&id);
                if this.context_selection {
                    this.selected_sessions.clear();
                    this.selected_sessions.insert(id);
                }
                this.open_menu(MenuTarget::Session(id), Anchor::Point(event.position), window, cx);
            }))
            .into_any_element()
    }

    fn paseo_tree(
        &self,
        parent: i64,
        children: &[i64],
        depth: usize,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (entries, more) = self.paseo_rail_children(parent, children, cx);
        let len = entries.len() + usize::from(more.is_some());
        let branch = |last, row, subtree| {
            div().relative().flex().flex_col()
                .when(depth <= PASEO_RAIL_DEPTH, |d| {
                    d.pl(px(14.)).child(crate::activity::rail_branch_at(last, true, 7.))
                })
                .child(row)
                .children(subtree)
        };
        div().flex().flex_col().children(entries.into_iter().enumerate().map(|(ix, entry)| {
            let (row, subtree) = match entry {
                ChildEntry::Real(id) => (
                    self.paseo_local_child_row(id, cx),
                    self.rails.started.get(&id).filter(|_| self.paseo_rail_open(id))
                        .map(|children| self.paseo_tree(id, children, depth + 1, cx)),
                ),
                ChildEntry::Virtual(ix) => (self.cross_host_row(parent, ix, cx), None),
            };
            branch(ix + 1 == len, row, subtree)
        })).children(more.map(|hidden| branch(true, self.paseo_more_row(parent, hidden, cx), None)))
    }

    /// The "N more" / "Show less" row under a long child list.
    fn paseo_more_row(&self, id: i64, hidden: usize, cx: &mut Context<Self>) -> AnyElement {
        let label = if hidden == 0 {
            crate::i18n::t("Show fewer")
        } else {
            crate::i18n::t("{count} more").replace("{count}", &hidden.to_string())
        };
        div()
            .id(("sidebar-rail-more", id as usize))
            .debug_selector(move || format!("sidebar-rail-more-{id}"))
            .role(Role::Button)
            .aria_label(label.clone())
            .cursor_pointer()
            .h(px(24.))
            .pl(px(7.))
            .flex()
            .items_center()
            .rounded_md()
            .text_size(px(12.))
            .text_color(content(0.45))
            .hover(|s| s.bg(content(0.05)).text_color(content(0.7)))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.rails.paseo_show_all.remove(&id) {
                    this.rails.paseo_show_all.insert(id);
                }
                this.prune_hidden_selection(cx);
                this.notify_sidebar(cx);
            }))
            .into_any_element()
    }
    fn toggle_paseo_child_rail(&mut self, id: i64, open: bool, cx: &mut Context<Self>) {
        self.rails.paseo_disclosures.insert(id, !open);
        if open {
            self.close_preview(cx);
            self.prune_hidden_selection(cx);
        }
        self.notify_sidebar(cx);
    }

    pub(super) fn paseo_child_rail_button(
        &self,
        id: i64,
        rail: Option<(&Rail, bool)>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (Rail::Started(children), open) = rail? else {
            return None;
        };
        if !crate::paseo_host::project_ui(&self.workspace.preferences)
            || (children.is_empty() && !self.rails.virtuals.contains_key(&id))
        {
            return None;
        }
        let (glyph, label) = if open {
            ("chevron-down", "Collapse child conversations")
        } else {
            ("chevron-right", "Expand child conversations")
        };
        let toggle = div()
            .id(("sidebar-rail-toggle", id as usize))
            .debug_selector(move || format!("sidebar-rail-toggle-{id}"))
            .role(Role::Button)
            .aria_label(crate::i18n::t(label))
            .aria_expanded(open)
            .cursor_pointer()
            .size(px(20.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .hover(|s| s.bg(content(0.1)))
            .child(icon(glyph, 14.).text_color(content(0.65)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_paseo_child_rail(id, open, cx);
            }));
        if open {
            return Some(toggle.into_any_element());
        }
        let summary = self.rail_summary(id, children, cx);
        Some(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(2.))
                .child(Self::child_rail_badge(id, &summary, cx))
                .child(toggle)
                .into_any_element(),
        )
    }
    /// The collapsed parent's pill: its children's most urgent state and how
    /// many share it. Static, so the sidebar never needs a frame timer.
    fn child_rail_badge(id: i64, summary: &ChildRailSummary, cx: &Context<Self>) -> AnyElement {
        use crate::paseo_host::StatusBucket;
        let bucket = summary.highest_priority();
        let tint = |c: gpui::Hsla, fill: f32, edge: f32| (c, c.opacity(fill), c.opacity(edge));
        let amber: gpui::Hsla = rgb(0xfbbf24).into();
        let red: gpui::Hsla = rgb(0xf87171).into();
        let teal: gpui::Hsla = rgb(0x2dd4bf).into();
        let accent = accent_color();
        let (fg, fill, edge) = match bucket {
            StatusBucket::NeedsInput => tint(amber, 0.16, 0.32),
            StatusBucket::Failed => tint(red, 0.16, 0.32),
            StatusBucket::Attention => tint(teal, 0.14, 0.28),
            StatusBucket::Working => tint(accent, 0.15, 0.28),
            StatusBucket::Done => (content(0.55), content(0.08), content(0.12)),
        };
        let indicator = match bucket {
            StatusBucket::NeedsInput | StatusBucket::Failed => {
                Some(icon("circle-alert", 10.).text_color(fg).into_any_element())
            }
            StatusBucket::Attention => Some(
                icon("check-circle-2", 10.)
                    .text_color(fg)
                    .into_any_element(),
            ),
            StatusBucket::Working => {
                Some(div().size(px(6.)).rounded_full().bg(fg).into_any_element())
            }
            StatusBucket::Done => None,
        };
        div()
            .id(("sidebar-rail-badge", id as usize))
            .debug_selector(move || format!("sidebar-rail-badge-{id}"))
            .role(Role::Button)
            .aria_label(summary.aria_summary())
            .cursor_pointer()
            .h(px(18.))
            .px(px(5.))
            .rounded_full()
            .border_1()
            .border_color(edge)
            .bg(fill)
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(3.))
            .text_size(px(10.))
            .line_height(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .font_features(crate::right_panel::tabular())
            .text_color(fg)
            .hover(move |s| s.bg(fg.opacity(0.24)))
            .children(indicator)
            .child(summary.compact_text())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_paseo_child_rail(id, false, cx);
            }))
            .into_any_element()
    }
    /// Static read-only replica of `paseo_child_rail_button` for carousel previews
    /// (zero duplicate element IDs, pixel-identical badge & chevron geometry).
    pub(super) fn preview_paseo_child_rail_button(
        &self,
        children: &[i64],
        open: bool,
        cx: &App,
    ) -> Option<AnyElement> {
        use crate::paseo_host::StatusBucket;
        if !crate::paseo_host::project_ui(&self.workspace.preferences) || children.is_empty() {
            return None;
        }
        let glyph = if open {
            "chevron-down"
        } else {
            "chevron-right"
        };
        let toggle = div()
            .size(px(20.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .child(icon(glyph, 14.).text_color(content(0.65)));
        if open {
            return Some(toggle.into_any_element());
        }
        let summary = self.child_rail_summary(children, cx);
        let bucket = summary.highest_priority();
        let tint = |c: gpui::Hsla, fill: f32, edge: f32| (c, c.opacity(fill), c.opacity(edge));
        let amber: gpui::Hsla = rgb(0xfbbf24).into();
        let red: gpui::Hsla = rgb(0xf87171).into();
        let teal: gpui::Hsla = rgb(0x2dd4bf).into();
        let accent = accent_color();
        let (fg, fill, edge) = match bucket {
            StatusBucket::NeedsInput => tint(amber, 0.16, 0.32),
            StatusBucket::Failed => tint(red, 0.16, 0.32),
            StatusBucket::Attention => tint(teal, 0.14, 0.28),
            StatusBucket::Working => tint(accent, 0.15, 0.28),
            StatusBucket::Done => (content(0.55), content(0.08), content(0.12)),
        };
        let indicator = match bucket {
            StatusBucket::NeedsInput | StatusBucket::Failed => {
                Some(icon("circle-alert", 10.).text_color(fg).into_any_element())
            }
            StatusBucket::Attention => Some(
                icon("check-circle-2", 10.)
                    .text_color(fg)
                    .into_any_element(),
            ),
            StatusBucket::Working => {
                Some(div().size(px(6.)).rounded_full().bg(fg).into_any_element())
            }
            StatusBucket::Done => None,
        };
        let badge = div()
            .h(px(18.))
            .px(px(5.))
            .rounded_full()
            .border_1()
            .border_color(edge)
            .bg(fill)
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(3.))
            .text_size(px(10.))
            .line_height(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .font_features(crate::right_panel::tabular())
            .text_color(fg)
            .children(indicator)
            .child(summary.compact_text());
        Some(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(2.))
                .child(badge)
                .child(toggle)
                .into_any_element(),
        )
    }

    /// Moves each rail toward its open state. A rail the sidebar first shows
    /// is simply there; later changes grow and fold.
    pub(super) fn sync_rails(&mut self, ids: &[i64], cx: &mut Context<Self>) {
        let (started, children) = if self.workspace.classic_layout
            && !crate::paseo_host::project_ui(&self.workspace.preferences)
        {
            // Original Sidebar.tsx leaves /operator launches in the list.
            (HashMap::new(), HashSet::new())
        } else {
            self.started_groups(&self.workspace.project, ids, cx)
        };
        let (mut started, children) = (started, children);
        // An open parent's tree names children on other hosts; they are rows
        // only while it is open, and nothing while it has no tree. Once a child
        // is already loaded in `started[parent]` as a real session, drop its
        // virtual duplicate so it never appears twice on the parent's rail.
        self.rails.virtuals = if crate::paseo_host::project_ui(&self.workspace.preferences) {
            // Only a parent open in a tab or pane has a live tree; a closed
            // one's cached view is stale.
            let open: HashSet<_> = self.workspace.open_sessions().into_iter().collect();
            let reachable: HashSet<_> = ids.iter().chain(started.values().flatten()).copied().collect();
            reachable.iter()
                .filter(|id| open.contains(id))
                .filter_map(|id| {
                    let real_children: HashSet<(Option<String>, &str)> = started
                        .get(id)
                        .into_iter()
                        .flatten()
                        .filter_map(|child_id| {
                            let agent_id = self
                                .remote_details
                                .get(child_id)?
                                .get("paseoAgentId")?
                                .as_str()
                                .filter(|s| !s.is_empty())?;
                            Some((self.session_env_id(*child_id), agent_id))
                        })
                        .collect();
                    let session = self.sessions.get(id)?.read(cx);
                    let mut candidates = session.cross_host_children();
                    // When the parent is backed by live Paseo `remote_details` (every
                    // real remote session has `paseoAgentId`), surface same-host children
                    // discovered by `paseo.descendants` immediately as virtual rows until
                    // `sessions.list` delivers them into `real_children` (which dedupes them).
                    if self.remote_details.get(id).and_then(|d| d.get("paseoAgentId")).and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty()) {
                        candidates.extend(session.same_host_children());
                    }
                    let mut seen_virtual = HashSet::new();
                    let kids: Vec<_> = candidates
                        .into_iter()
                        .filter(|child| {
                            !real_children.contains(&(
                                Some(child.target.server_id.clone()),
                                child.target.agent_id.as_str(),
                            )) && seen_virtual.insert((
                                child.target.server_id.clone(),
                                child.target.agent_id.clone(),
                            ))
                        })
                        .collect();
                    (!kids.is_empty()).then_some((*id, kids))
                })
                .collect()
        } else {
            HashMap::new()
        };
        self.rails.virtual_session_ids = if self.rails.virtuals.is_empty() {
            HashMap::new()
        } else {
            let lookup = self.build_agent_lookup();
            self.rails.virtuals.iter().flat_map(|(&parent, children)| {
                let lookup = &lookup;
                children.iter().enumerate().filter_map(move |(ix, child)| {
                    lookup.resolve(None, &child.target.agent_id, Some(&child.target.server_id))
                        .map(|id| ((parent, ix), id))
                })
            }).collect()
        };
        for id in self.rails.virtuals.keys() {
            started.entry(*id).or_default();
        }
        let now = Instant::now();
        let mut animating = false;
        let mut seen = HashSet::new();
        for &id in ids {
            let Some(rail) = self.rail(id, &started) else {
                continue;
            };
            seen.insert(id);
            let open = self.rail_open(id, &rail, cx);
            let reduced = cx.reduce_motion();
            match self.rails.motions.get(&id).copied() {
                None => {
                    self.rails.motions.insert(
                        id,
                        Motion {
                            open,
                            from: if open { 1. } else { 0. },
                            start: now - OPEN,
                        },
                    );
                }
                Some(motion) if motion.open != open => {
                    let from = if reduced {
                        if open { 1. } else { 0. }
                    } else {
                        motion.value(now)
                    };
                    self.rails.motions.insert(
                        id,
                        Motion {
                            open,
                            from,
                            start: if reduced { now - OPEN } else { now },
                        },
                    );
                }
                _ => {}
            }
            // A working agent's spinner keeps itself turning on the shared clock.
            animating |= !self.rails.motions[&id].settled(now);
        }
        self.rails.motions.retain(|id, _| seen.contains(id));
        self.rails.started = started;
        self.rails.children = children;
        if animating && self.rails.frames.is_none() {
            self.rails.frames = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.rails.frames = None;
                    this.notify_sidebar(cx);
                });
            }));
        }
    }
    /// A session row and, under it, whatever rail it has.
    pub(super) fn session_card(&self, id: i64, cx: &mut Context<Self>) -> AnyElement {
        self.session_card_at_depth(id, false, cx)
    }

    /// Folder members use the same compact row as an Operator's children,
    /// while keeping any Operator or Orchestrator rail of their own.
    pub(super) fn nested_session_card(&self, id: i64, cx: &mut Context<Self>) -> AnyElement {
        self.session_card_at_depth(id, true, cx)
    }

    fn session_card_at_depth(&self, id: i64, nested: bool, cx: &mut Context<Self>) -> AnyElement {
        if self.workspace.classic_layout
            && !(crate::paseo_host::project_ui(&self.workspace.preferences)
                && !self.paseo_main_only()
                && self.rails.started.contains_key(&id))
        {
            return self.classic_session_card_at_depth(id, nested, false, cx);
        }
        let Some(rail) = self.rail(id, &self.rails.started) else {
            return if nested {
                self.session_row_with(id, true, None, cx)
            } else {
                self.session_row(id, cx)
            };
        };
        let now = Instant::now();
        let progress = self.rails.motions.get(&id).map_or(0., |m| m.value(now));
        let open = self.rails.motions.get(&id).is_some_and(|m| m.open);
        let row = if self.workspace.classic_layout {
            self.classic_session_row_with(id, nested, false, Some((&rail, open)), cx)
        } else {
            self.session_row_with(id, nested, Some((&rail, open)), cx)
        };
        if progress <= 0. {
            return row;
        }
        let paseo_tree = matches!(rail, Rail::Started(_))
            && crate::paseo_host::project_ui(&self.workspace.preferences);
        let body = match &rail {
            Rail::Started(children) if paseo_tree => {
                self.paseo_tree(id, children, 2, cx).pt_1().into_any_element()
            }
            Rail::Started(children) => div()
                    .pt_1()
                    .flex()
                    .flex_col()
                    .children(children.iter().enumerate().map(|(ix, &child)| {
                        step(ix + 1 == children.len(), self.session_row_with(child, true, None, cx))
                    }))
                    .into_any_element(),
            Rail::Agents(summary) => self.agents(id, summary, cx),
        };
        // The rail drops from under the row's mark.
        let inset = if paseo_tree { 0. } else { 10. };
        let width = px((self.workspace.sidebar_width - 16. - inset
            - if nested { 30. } else { 0. }).max(0.));
        let body = div().ml(px(inset)).child(body);
        div()
            .flex()
            .flex_col()
            .child(row)
            .child(if progress >= 1. {
                body.into_any_element()
            } else {
                div()
                    .ml(px(inset))
                    .opacity(progress)
                    .overflow_hidden()
                    .child(Disclosure::new(body.ml(px(0.)), width, progress))
                    .into_any_element()
            })
            .into_any_element()
    }

    /// The original sidebar uses the full, three-line SessionCard. Folder
    /// members omit only the model header. Orchestrated agents are contained
    /// within their lead's card, between its title and workspace footer.
    pub(super) fn classic_session_card_at_depth(
        &self,
        id: i64,
        nested: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if crate::paseo_host::project_ui(&self.workspace.preferences)
            && !self.paseo_main_only()
            && self.rails.started.contains_key(&id)
        {
            return self.session_card_at_depth(id, nested, cx);
        }
        let rail = self
            .rail(id, &self.rails.started)
            .filter(|rail| matches!(rail, Rail::Agents(_)));
        let open = self
            .rails
            .motions
            .get(&id)
            .is_some_and(|motion| motion.open);
        self.classic_session_row_with(
            id,
            nested,
            compact,
            rail.as_ref().map(|rail| (rail, open)),
            cx,
        )
    }

    fn classic_session_row_with(
        &self,
        id: i64,
        nested: bool,
        compact: bool,
        rail: Option<(&Rail, bool)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(row) = self.rename_row(&session_groups::RenameTarget::Session(id), cx) {
            return row;
        }
        let work_item = self.work_item_badge(id, false, cx);
        let agents = match rail {
            Some((Rail::Agents(summary), true)) => Some(self.agents(id, summary, cx)),
            _ => None,
        };
        let session = self.session_metadata(id, cx);
        let selected = self.selected_sessions.contains(&id);
        let active =
            self.workspace.active == Some(id) && !self.mono_active(cx) && !self.app_view_open();
        let draft = session.has_saved_draft();
        let approval = session.needs_approval();
        let orchestration = matches!(rail, Some((Rail::Agents(_), true)));
        let child_toggle = self.paseo_child_rail_button(id, rail, cx);
        let mode_badge = rail.filter(|_| child_toggle.is_none());
        let header = !compact || orchestration;
        let started_in_view = match rail {
            Some((Rail::Started(children), _)) => children.iter().any(|child| {
                self.selected_sessions.contains(child)
                    || (self.workspace.active == Some(*child)
                        && !self.mono_active(cx)
                        && !self.app_view_open())
            }),
            _ => false,
        };
        let saved = self.session_details.get(&id);
        let (model, branch) = self
            .sessions
            .get(&id)
            .and_then(|view| view.read(cx).sidebar_details())
            .unwrap_or_else(|| {
                (
                    crate::pickers::cached_model_name(
                        Kind::from_id(&session.summary.provider),
                        saved.and_then(|details| details.model.as_deref()),
                    ),
                    None,
                )
            });
        let cwd = self
            .session_worktrees
            .get(&id)
            .and_then(|cwd| cwd.as_deref())
            .unwrap_or(&session.summary.cwd);
        let branch = branch
            .or_else(|| saved.and_then(|details| details.branch.clone()))
            .or_else(|| {
                let git = self.git.read(cx);
                (git.root == cwd)
                    .then(|| git.index.as_ref().and_then(|index| index.branch.clone()))
                    .flatten()
            });
        let repo = std::path::Path::new(&session.summary.cwd)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&session.summary.cwd);
        let git_label = if saved.is_some_and(|details| details.worktree_removed) {
            "No branch".to_string()
        } else {
            match branch.filter(|branch| !branch.is_empty()) {
                Some(branch) if !repo.is_empty() => format!("{repo}/{branch}"),
                Some(branch) => branch,
                None => repo.to_owned(),
            }
        };
        let model = if session.summary.provider == "claude" {
            model
                .strip_prefix("Claude ")
                .map(|name| SharedString::from(name.to_owned()))
                .unwrap_or(model)
        } else {
            model
        };
        let status = self.classic_session_status(id, &session, cx);
        let title = div()
            .debug_selector(move || format!("session-title-{id}"))
            .flex_1()
            .min_w_0()
            .h(px(17.875))
            .text_size(px(13.))
            .line_height(px(17.875))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(content(1.))
            .child(crate::particle_text::particle_text(session.display_title()));
        let body = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .when(header, |d| {
                d.child(
                    div()
                        .h(px(16.5))
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(provider_icon(&session.summary.provider, 14.))
                                .child(
                                    div()
                                        .debug_selector(move || format!("session-model-{id}"))
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.))
                                        .line_height(px(16.5))
                                        .text_color(content(0.5))
                                        .child(model),
                                ),
                        )
                        .child(status),
                )
            })
            .child(
                div()
                    .when(header, |d| d.mt_1())
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .when(session.summary.pinned, |d| {
                        d.child(icon("pin", 12.).text_color(content(0.45)))
                    })
                    .child(title)
                    .when(!header, |d| {
                        d.child(
                            div()
                                .pl_2()
                                .child(self.classic_session_status(id, &session, cx)),
                        )
                    })
                    .children(child_toggle),
            )
            .children(agents)
            .child(
                div()
                    .mt_1()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(11.))
                            .line_height(px(16.5))
                            .text_color(content(0.45))
                            .when(!git_label.is_empty(), |d| {
                                d.child(icon("git-branch", 12.)).child(
                                    div()
                                        .debug_selector(move || format!("session-workspace-{id}"))
                                        .min_w_0()
                                        .truncate()
                                        .child(git_label),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_px()
                            .child(
                                div()
                                    .size(px(20.))
                                    .when(self.session_hover == Some(id), |d| {
                                        d.child(self.session_archive_button(id, &session, cx))
                                    }),
                            )
                            .children(work_item)
                            .when(
                                self.automation_state.session_automations.contains_key(&id),
                                |d| d.child(icon("zap", 12.).text_color(rgb(0xfbbf24))),
                            )
                            .when_some(mode_badge, |d, (rail, _)| {
                                d.child(
                                    icon(
                                        match rail {
                                            Rail::Agents(_) => "share",
                                            Rail::Started(_) => "cursor-magic",
                                        },
                                        13.,
                                    )
                                    .text_color(content(0.5)),
                                )
                            }),
                    ),
            );
        let anchor = self
            .session_row_bounds
            .get(&id)
            .cloned()
            .unwrap_or_default();
        self.sidebar_list.track_anchor(anchor.clone());
        let mut selected_fill = crate::theme::accent_color();
        selected_fill.a = 0.15;
        div()
            .id(("sidebar-session", id as usize))
            .debug_selector(move || format!("sidebar-session-{id}"))
            .group("session-row")
            .role(Role::Button)
            .aria_label(session.display_title())
            .aria_selected(selected || active)
            .aria_description(format!(
                "{} conversation",
                Kind::from_id(&session.summary.provider).label()
            ))
            .cursor_pointer()
            .relative()
            .w_full()
            .border_1()
            .border_color(content(0.))
            .rounded_md()
            .px(px(if nested { 6. } else { 10. }))
            .pt(px(if compact { 6. } else { 8. }))
            .pb(px(if orchestration {
                10.
            } else if compact {
                6.
            } else {
                8.
            }))
            .flex()
            .flex_col()
            .text_color(content(0.8))
            .when(selected, |d| d.bg(selected_fill))
            .when(!selected && approval, |d| d.bg(content(0.2)))
            .when(!selected && !approval && active, |d| d.bg(content(0.1)))
            .when(
                !selected && !approval && !active && (started_in_view || orchestration),
                |d| d.bg(content(0.05)),
            )
            .when(draft || approval, |d| {
                d.border_dashed()
                    .border_color(content(if active || selected || approval {
                        0.3
                    } else {
                        0.25
                    }))
            })
            .when(!selected && !approval && !active, |d| {
                d.hover(|s| s.bg(content(if orchestration { 0.1 } else { 0.05 })))
            })
            .when(
                self.sidebar_drop == Some(session_groups::ListDrop::Session(id)),
                |d| {
                    let mut fill = crate::theme::accent_color();
                    fill.a = 0.2;
                    d.bg(fill)
                },
            )
            .when_some(
                match self.sidebar_drop {
                    Some(session_groups::ListDrop::Pinned { target, after }) if target == id => {
                        Some(after)
                    }
                    _ => None,
                },
                |d, after| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(6.))
                            .right(px(6.))
                            .when(!after, |bar| bar.top(px(-1.)))
                            .when(after, |bar| bar.bottom(px(-1.)))
                            .h(px(2.))
                            .rounded_full()
                            .bg(crate::theme::accent_color()),
                    )
                },
            )
            .when(self.deleting.contains(&id), |d| d.opacity(0.5))
            .child(body)
            .child(anchor.probe())
            .on_hover(cx.listener(move |this, hovered, window, cx| {
                // Original cards carry their details inline, so hovering only
                // warms the existing metadata path; it does not open a preview.
                this.hover_session(id, anchor.clone(), *hovered, false, window, cx);
            }))
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if std::mem::take(&mut this.skip_session_click) {
                        return;
                    }
                    this.select_sidebar_session_clicked(
                        id,
                        event.modifiers(),
                        event.click_count(),
                        window,
                        cx,
                    );
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, _| {
                    this.skip_session_click = false;
                    this.tab_drag = None;
                    this.pane_drag = Some(PaneDrag {
                        source: DragSource::Session(id),
                        start: event.position,
                        position: event.position,
                        active: false,
                        over: None,
                        insert: None,
                    });
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.context_selection = !this.selected_sessions.contains(&id);
                    if this.context_selection {
                        this.selected_sessions.clear();
                        this.selected_sessions.insert(id);
                    }
                    this.open_menu(
                        MenuTarget::Session(id),
                        Anchor::Point(event.position),
                        window,
                        cx,
                    );
                }),
            )
            .into_any_element()
    }

    /// The original search applies the same fuzzy query independently to the
    /// title, model, harness, and repository/branch fields.
    pub(super) fn classic_session_matches_query(&self, id: i64, cx: &App) -> bool {
        let query = self.query.trim();
        if query.is_empty() {
            return true;
        }
        let session = self.session_metadata(id, cx);
        let saved = self.session_details.get(&id);
        let live = self
            .sessions
            .get(&id)
            .and_then(|view| view.read(cx).sidebar_details());
        let model = live
            .as_ref()
            .map(|(model, _)| model.to_string())
            .unwrap_or_else(|| {
                crate::pickers::cached_model_name(
                    Kind::from_id(&session.summary.provider),
                    saved.and_then(|details| details.model.as_deref()),
                )
                .to_string()
            });
        let cwd = self
            .session_worktrees
            .get(&id)
            .and_then(|cwd| cwd.as_deref())
            .unwrap_or(&session.summary.cwd);
        let branch = live
            .and_then(|(_, branch)| branch)
            .or_else(|| saved.and_then(|details| details.branch.clone()))
            .or_else(|| {
                let git = self.git.read(cx);
                (git.root == cwd)
                    .then(|| git.index.as_ref().and_then(|index| index.branch.clone()))
                    .flatten()
            });
        let repo = std::path::Path::new(&session.summary.cwd)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        let git = match branch {
            Some(branch) if !repo.is_empty() => format!("{repo}/{branch}"),
            Some(branch) => branch,
            None => repo.to_owned(),
        };
        [
            session.display_title(),
            session.summary.title.clone(),
            saved
                .and_then(|details| details.model.clone())
                .unwrap_or_default(),
            model,
            session.summary.provider.clone(),
            git,
        ]
        .iter()
        .any(|field| monocode_core::search::fuzzy(query, field).is_some())
    }

    fn classic_session_status(
        &self,
        id: i64,
        session: &session_loading::Metadata<'_>,
        _cx: &Context<Self>,
    ) -> AnyElement {
        let status = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .text_size(px(11.))
            .line_height(px(16.5))
            .text_color(content(0.45));
        if session.needs_approval() {
            status
                .text_color(rgb(0xfbbf24))
                .child(icon("circle-alert", 12.))
                .child(if self.orchestration_summaries.contains_key(&id) {
                    "Needs input"
                } else {
                    "Need approval"
                })
                .into_any_element()
        } else if session.responding() {
            status
                .text_color(crate::theme::accent_color())
                .children(self.session_marks.get(&id).cloned())
                .child("Working...")
                .into_any_element()
        } else if self.unseen_finished.contains(&id) {
            status
                .text_color(rgb(0x34d399))
                .child(icon("check", 12.))
                .child("Done")
                .into_any_element()
        } else if session.has_saved_draft() {
            status
                .text_color(content(0.55))
                .child(icon("circle-dashed-hi", 12.))
                .child("Draft")
                .into_any_element()
        } else {
            status
                .child(monocode_core::time::relative(
                    session.summary.updated_at,
                    monocode_core::time::now_ms(),
                ))
                .into_any_element()
        }
    }
    /// OrchestrationSidebarAgents, `tree`.
    fn agents(
        &self,
        lead: i64,
        summary: &monocode_core::orchestration::Summary,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let classic = self.workspace.classic_layout;
        div()
            .when(!classic, |d| d.pt_1().pb_1())
            .when(classic, |d| {
                d.mt_1p5().child(
                    div()
                        .mb_0p5()
                        .px_0p5()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(11.))
                        .line_height(px(16.5))
                        .text_color(content(0.45))
                        .child(format!(
                            "{} {}",
                            summary.tasks.len(),
                            if summary.tasks.len() == 1 {
                                "agent"
                            } else {
                                "agents"
                            }
                        ))
                        .child(format!(
                            "{}/{} done",
                            summary
                                .tasks
                                .iter()
                                .filter(|task| task.status == "completed")
                                .count(),
                            summary.tasks.len()
                        )),
                )
            })
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .when(classic, |d| d.mx(px(-8.)).gap_px())
                    .children(summary.tasks.iter().enumerate().map(|(ix, task)| {
                        let needs_input = task.session.is_some_and(|s| {
                            self.sessions
                                .get(&s)
                                .is_some_and(|v| v.read(cx).needs_approval())
                        });
                        let open = self.rails.open_tasks.contains(&(lead, ix)) || needs_input;
                        let label = task.label(summary, needs_input);
                        let working = summary.live && task.status == "running" && !needs_input;
                        let alert =
                            needs_input || matches!(task.status.as_str(), "failed" | "blocked");
                        let done = task.status == "completed";
                        let tone: gpui::Hsla = if alert {
                            rgb(0xfbbf24).into()
                        } else if working {
                            accent_color()
                        } else if done {
                            rgb(0x34d399).into()
                        } else {
                            content(0.45)
                        };
                        let model = crate::pickers::model_name(
                            Kind::from_id(&task.provider),
                            task.model.as_deref(),
                        )
                        .to_string();
                        let group: SharedString = format!("rail-agent-{lead}-{ix}").into();
                        let header = div()
                            .id(("rail-agent", (lead as usize) << 8 | ix))
                            .debug_selector(move || format!("rail-agent-{lead}-{ix}"))
                            .role(Role::Button)
                            .aria_label(format!("Agent details: {}", task.title))
                            .aria_expanded(open)
                            .group(group.clone())
                            .h(px(if classic { 28.5 } else { 28. }))
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .px(px(if classic { 8. } else { 6. }))
                            .rounded_md()
                            .cursor_pointer()
                            .when(open && !classic, |d| d.bg(content(0.1)))
                            .when(!open, |d| d.hover(|s| s.bg(content(0.1))))
                            .child(
                                div()
                                    .size(px(14.))
                                    .flex_shrink_0()
                                    .relative()
                                    .opacity(0.75)
                                    .child(
                                        div()
                                            .when(classic && open, |d| d.invisible())
                                            .when(classic, |d| {
                                                d.group_hover(group.clone(), |s| s.invisible())
                                            })
                                            .child(provider_icon(&task.provider, 14.)),
                                    )
                                    .when(classic, |d| {
                                        d.child(
                                            div()
                                                .absolute()
                                                .top_0()
                                                .left_0()
                                                .size_full()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .invisible()
                                                .when(open, |d| d.visible())
                                                .group_hover(group.clone(), |s| s.visible())
                                                .child(
                                                    icon(
                                                        if open {
                                                            "chevron-down"
                                                        } else {
                                                            "chevron-right"
                                                        },
                                                        12.,
                                                    )
                                                    .text_color(content(0.45)),
                                                ),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(if classic { 12. } else { 13. }))
                                    .when(classic, |d| d.line_height(px(16.5)))
                                    .text_color(content(if classic {
                                        0.8
                                    } else if open {
                                        1.
                                    } else {
                                        0.55
                                    }))
                                    .when(!classic && !open, |d| {
                                        d.group_hover(group.clone(), |s| s.text_color(content(0.8)))
                                    })
                                    .child(task.title.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_size(px(11.))
                                    .when(classic, |d| d.line_height(px(16.5)))
                                    .text_color(tone)
                                    .when(alert, |d| {
                                        d.child(icon("circle-alert", 12.).text_color(tone))
                                    })
                                    .when(working, |d| {
                                        d.child(crate::pulse::looping(
                                            SharedString::from(format!("rail-spinner-{lead}-{ix}")),
                                            crate::session_mark::SPINNER_PERIOD,
                                            crate::pulse::Rate::Half,
                                            crate::session_mark::spinner_at,
                                        ))
                                    })
                                    .when(done && !alert, |d| {
                                        d.child(icon("check", 12.).text_color(tone))
                                    })
                                    // On the rail the spinner says it on its own.
                                    .when(classic || !working, |d| d.child(label)),
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.rails.open_tasks.remove(&(lead, ix)) {
                                    this.rails.open_tasks.insert((lead, ix));
                                }
                                this.notify_sidebar(cx);
                            }));
                        let worker = task.session;
                        let running = worker.is_some_and(|s| {
                            summary.live
                                && self
                                    .sessions
                                    .get(&s)
                                    .is_some_and(|v| v.read(cx).responding())
                        });
                        let solid = |id: &'static str, label: &'static str| {
                            div()
                                .id((id, (lead as usize) << 8 | ix))
                                .role(Role::Button)
                                .aria_label(label)
                                .rounded(px(4.))
                                .bg(content(0.15))
                                .px(px(6.))
                                .py(px(2.))
                                .text_size(px(11.))
                                .text_color(content(0.75))
                                .cursor_pointer()
                                .hover(|s| s.bg(content(0.25)).text_color(content(1.)))
                                .child(label)
                        };
                        let details = div()
                            .pl(px(if classic { 26. } else { 6. }))
                            .pt(px(if classic { 0. } else { 6. }))
                            .pb_3()
                            .pr_2()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(11.))
                                    .text_color(content(0.45))
                                    .child(provider_icon(&task.provider, 14.))
                                    .child(div().min_w_0().truncate().child(model)),
                            )
                            .when(worker.is_some() || running, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_1()
                                        .when_some(worker, |d, worker| {
                                            d.child(
                                                solid("rail-agent-open", "See details").on_click(
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.open(worker, window, cx)
                                                    }),
                                                ),
                                            )
                                        })
                                        .when_some(worker.filter(|_| running), |d, worker| {
                                            d.child(
                                                solid("rail-agent-cancel", "Cancel task").on_click(
                                                    cx.listener(move |this, _, _, cx| {
                                                        if let Some(view) =
                                                            this.sessions.get(&worker)
                                                        {
                                                            view.update(cx, |v, cx| {
                                                                v.stop_if_busy(cx)
                                                            });
                                                        }
                                                    }),
                                                ),
                                            )
                                        }),
                                )
                            });
                        let row = div()
                            .flex()
                            .flex_col()
                            .when(classic, |d| {
                                d.rounded_md().when(open, |d| d.bg(content(0.1)))
                            })
                            .child(header)
                            .when(open, |d| d.child(details));
                        if classic {
                            row.into_any_element()
                        } else {
                            step(ix + 1 == summary.tasks.len(), row).into_any_element()
                        }
                    })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn bounds(cx: &mut VisualTestContext, selector: String) -> Option<gpui::Bounds<Pixels>> {
        cx.debug_bounds(Box::leak(selector.into_boxed_str()))
    }
    /// Rail motion runs on the wall clock, as the window's frames do.
    fn settle(window: gpui::WindowHandle<Shell>, cx: &mut VisualTestContext) {
        for _ in 0..2 {
            std::thread::sleep(OPEN + Duration::from_millis(20));
            window
                .update(cx, |shell, _, cx| {
                    shell.invalidate_chrome(cx);
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
        }
    }

    #[test]
    fn child_rail_summary_orders_priority_and_formats_compact_labels() {
        use crate::paseo_host::StatusBucket::*;
        let of = |buckets: &[crate::paseo_host::StatusBucket]| {
            let mut s = ChildRailSummary::default();
            for b in buckets {
                s.record(*b);
            }
            s
        };
        assert_eq!(of(&[]).highest_priority(), Done);
        assert_eq!(of(&[Done, Working]).highest_priority(), Working);
        assert_eq!(of(&[Working, Attention]).highest_priority(), Attention);
        assert_eq!(of(&[Attention, Failed]).highest_priority(), Failed);
        assert_eq!(
            of(&[Done, Working, Failed, NeedsInput, Attention]).highest_priority(),
            NeedsInput
        );
        assert_eq!(of(&[Done, Done, Done]).compact_text(), "3");
        assert_eq!(of(&[Working]).compact_text(), "1");
        assert_eq!(of(&[Working, Working]).compact_text(), "2");
        assert_eq!(of(&[NeedsInput, Working, Working]).compact_text(), "1/3");
        assert_eq!(of(&[Failed, Failed, Attention]).compact_text(), "2/3");
        let mixed = of(&[NeedsInput, Working, Working]);
        let mut prefs = crate::settings::Preferences {
            native_locale: Some("en".into()),
            ..Default::default()
        };
        prefs.extra.insert(
            crate::paseo_host::PROJECT_SELECTION.into(),
            serde_json::json!({}),
        );
        crate::i18n::configure(&prefs);
        assert_eq!(
            mixed.aria_summary(),
            "3 child conversations: 1 Needs input, 2 Working"
        );
        assert_eq!(of(&[Done]).aria_summary(), "1 child conversation: 1 Done");
        prefs.native_locale = Some("zh-CN".into());
        crate::i18n::configure(&prefs);
        assert_eq!(
            mixed.aria_summary(),
            format!(
                "3 个子对话: 1 {}, 2 {}",
                crate::i18n::t("Needs input"),
                crate::i18n::t("Working")
            )
        );
        assert_eq!(
            of(&[Done]).aria_summary(),
            "1 个子对话: 1 已完成".replace("已完成", &crate::i18n::t("Done"))
        );
        prefs.native_locale = Some("en".into());
        crate::i18n::configure(&prefs);
    }

    #[gpui::test]
    fn paseo_rails_keep_immediate_cross_project_parents_and_limit_visual_depth(cx: &mut TestAppContext) {
        let (window, _, root) = crate::shell::tests::window(cx);
        let ids = window.update(cx, |shell, _, cx| {
            cx.set_reduce_motion(true);
            shell.workspace.classic_layout = false;
            shell.workspace.preferences.extra.insert(crate::paseo_host::PROJECT_SELECTION.into(), serde_json::json!({}));
            shell.sessions[&root].update(cx, |session, _| session.summary.has_messages = true);
            let mut parent = root;
            let children = std::array::from_fn::<_, 4, _>(|ix| {
                let project = if ix == 1 { "/other-project" } else { &shell.workspace.project };
                let mut summary = locked(&shell.store).unwrap().create("codex", project).unwrap();
                summary.has_messages = true;
                let id = summary.id;
                shell.add(summary, cx);
                shell.started_by.insert(id, parent);
                parent = id;
                id
            });
            shell.invalidate_chrome(cx);
            shell.refresh_sidebar_structure(cx);
            let mut parent = root;
            for id in children {
                assert_eq!(shell.rails.started.get(&parent), Some(&vec![id]));
                shell.rails.paseo_disclosures.insert(parent, true);
                parent = id;
            }
            assert_eq!(shell.rail_summary(root, &shell.rails.started[&root], cx).total, 4);
            assert_eq!(shell.sidebar_navigation_ids(cx), [vec![root], children.to_vec()].concat());
            shell.invalidate_chrome(cx);
            cx.notify();
            children
        }).unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.refresh().unwrap();
        let positions = ids.map(|id| bounds(visual, format!("sidebar-session-{id}")).unwrap());
        let root_bounds = bounds(visual, format!("sidebar-session-{root}")).unwrap();
        assert_eq!(positions[0].left() - root_bounds.left(), px(14.));
        assert_eq!(positions[1].left() - positions[0].left(), px(14.));
        assert_eq!(positions[2].left(), positions[1].left());
        assert_eq!(positions[3].left(), positions[1].left());
        assert!(positions.windows(2).all(|pair| pair[0].top() < pair[1].top()));
        let child = positions[0].center();
        visual.simulate_mouse_move(child, None, Default::default());
        visual.executor().advance_clock(Duration::from_millis(249));
        visual.run_until_parked();
        window.read_with(visual, |shell, _| assert!(shell.session_preview.is_none())).unwrap();
        visual.executor().advance_clock(Duration::from_millis(1));
        visual.run_until_parked();
        window.read_with(visual, |shell, _| {
            assert_eq!(shell.session_preview.as_ref().map(|preview| preview.id), Some(ids[0]));
        }).unwrap();
        let split = bounds(visual, format!("sidebar-child-split-{}", ids[0])).unwrap();
        visual.simulate_click(split.center(), Default::default());
        visual.run_until_parked();
        window.read_with(visual, |shell, _| {
            assert_eq!(shell.workspace.layout(root).leaf_ids(), [root, ids[0]]);
            assert_eq!(shell.workspace.active, Some(ids[0]));
        }).unwrap();
    }

    #[gpui::test]
    fn paseo_rails_open_right_split_and_reuse_secondary_after_focus_changes(cx: &mut TestAppContext) {
        let (window, first, primary) = crate::shell::tests::window(cx);
        window.update(cx, |shell, window, cx| {
            shell.open_session_in_right_split(first, window, cx);
            assert_eq!(shell.workspace.layout(primary).leaf_ids(), [primary, first]);
            assert_eq!(shell.workspace.active, Some(first));
            let replacement = locked(&shell.store).unwrap().create("codex", "/test").unwrap();
            let replacement_id = replacement.id;
            shell.add(replacement, cx);
            // Opening an existing tab moves its conversation into the spare pane.
            shell.workspace.open(replacement_id);
            shell.workspace.open(first);
            let revision = shell.navigation_revision;
            shell.finish_paseo_agent_open(replacement_id, Some(revision.wrapping_sub(1)), window, cx);
            assert_eq!(shell.workspace.layout(primary).leaf_ids(), [primary, first]);
            shell.finish_paseo_agent_open(replacement_id, Some(revision), window, cx);
            assert_eq!(shell.workspace.layout(primary).leaf_ids(), [primary, replacement_id]);
            assert_eq!(shell.workspace.active, Some(replacement_id));
            assert_eq!(shell.workspace.open_sessions(), [primary, replacement_id]);
            shell.open_session_in_right_split(primary, window, cx);
            assert_eq!(shell.workspace.active, Some(primary));
            assert_eq!(shell.workspace.layout(primary).leaf_ids(), [primary, replacement_id]);

            let terminal = shell.workspace.next_pane_id();
            shell.workspace.terminal_panes.insert(terminal, crate::workspace::TerminalPane {
                owner: primary,
                cwd: "/test".into(),
            });
            shell.workspace.swap_session(replacement_id, terminal);
            shell.open_session_in_right_split(first, window, cx);
            assert_eq!(shell.workspace.layout(primary).leaf_ids(), [primary, first]);
            assert_eq!(shell.workspace.tab_of(terminal), Some(terminal));
        }).unwrap();
    }

    #[gpui::test]
    fn operator_and_orchestrator_threads_hang_their_work_on_a_rail_that_follows_selection(
        cx: &mut TestAppContext,
    ) {
        let (window, _, lead) = crate::shell::tests::window(cx);
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        let (child, other, worker) = window
            .update(cx, |shell, _, cx| {
                let mut ids = Vec::new();
                for _ in 0..3 {
                    let summary = locked(&shell.store)
                        .unwrap()
                        .create("codex", &shell.workspace.project)
                        .unwrap();
                    ids.push(summary.id);
                    shell.add(summary, cx);
                }
                for id in ids.iter().copied().chain([lead]) {
                    shell.sessions[&id].update(cx, |s, _| s.summary.has_messages = true);
                }
                let (child, other, worker) = (ids[0], ids[1], ids[2]);
                shell.started_by.insert(child, lead);
                shell.orchestration_summaries.insert(
                    other,
                    monocode_core::orchestration::Summary {
                        live: false,
                        tasks: vec![monocode_core::orchestration::SummaryTask {
                            session: Some(worker),
                            title: "Write the tests".into(),
                            provider: "codex".into(),
                            model: None,
                            status: "completed".into(),
                        }],
                    },
                );
                shell.selected_sessions.clear();
                shell.workspace.active = Some(lead);
                shell.invalidate_chrome(cx);
                (child, other, worker)
            })
            .unwrap();
        settle(window, cx);
        let head = bounds(cx, format!("sidebar-session-{lead}")).expect("the thread is listed");
        let nested =
            bounds(cx, format!("sidebar-session-{child}")).expect("its session hangs below");
        assert!(nested.top() >= head.bottom(), "under its caller");
        assert!(nested.left() > head.left(), "on the rail, inset");
        assert_eq!(nested.size.height, px(28.));
        assert!(
            bounds(cx, format!("sidebar-session-{worker}")).is_none(),
            "a worker is never listed on its own"
        );
        assert!(
            bounds(cx, format!("rail-agent-{other}-0")).is_none(),
            "an orchestrator's rail is closed while it is out of play"
        );
        // Clicking the orchestrator opens its agents and folds the other rail;
        // the click does not also land on an agent that grows in under it.
        let row = bounds(cx, format!("sidebar-session-{other}")).unwrap();
        let clicked = Instant::now();
        cx.simulate_click(row.center(), Default::default());
        cx.run_until_parked();
        window
            .read_with(cx, |shell, _| {
                assert_eq!(shell.workspace.active, Some(other));
                assert!(shell.rails.open_tasks.is_empty());
            })
            .unwrap();
        let opening = window
            .read_with(cx, |shell, _| shell.rails.motions[&other])
            .unwrap();
        // A motion that starts at the click, rather than one already settled.
        assert!(
            opening.open && opening.start >= clicked,
            "the rail grows in"
        );
        assert!(opening.value(opening.start) < 0.01);
        settle(window, cx);
        let agent = bounds(cx, format!("rail-agent-{other}-0")).expect("its agents show");
        window
            .read_with(cx, |shell, _| assert!(shell.rails.open_tasks.is_empty()))
            .unwrap();
        cx.simulate_click(agent.center(), Default::default());
        cx.run_until_parked();
        window
            .read_with(cx, |shell, _| {
                assert!(
                    shell.rails.open_tasks.contains(&(other, 0)),
                    "a click opens its details"
                )
            })
            .unwrap();
        settle(window, cx);
        let agent = bounds(cx, format!("rail-agent-{other}-0")).unwrap();
        cx.simulate_click(agent.center(), Default::default());
        cx.run_until_parked();
        window
            .read_with(cx, |shell, _| {
                assert!(shell.rails.open_tasks.is_empty(), "and closes them")
            })
            .unwrap();
        assert!(
            bounds(cx, format!("sidebar-session-{child}")).is_none(),
            "the operator rail folds away once its thread leaves play"
        );
    }
}
