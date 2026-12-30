//! In-conversation multi-host Paseo descendant tree (children -> grandchildren -> ...)
//! with live status, latest progress/conclusion summary, ancestor back-navigation,
//! and one-click cross-host session jump.
use super::*;
use crate::transcript::PaseoDescendantSnapshot;
use gpui::rgb;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

const ACTIVE_POLL_INTERVAL: Duration = Duration::from_secs(6);
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpenPaseoAgent {
    pub(crate) server_id: String,
    pub(crate) host_label: String,
    pub(crate) agent_id: String,
    pub(crate) cwd: String,
    pub(crate) title: String,
    pub(crate) open_in_split: bool,
}

pub(crate) struct PinDescendantsPanel;

/// The tree changed, so its parent's rail in the sidebar must too.
pub(crate) struct DescendantsChanged;
impl gpui::EventEmitter<DescendantsChanged> for Conversation {}

/// A child on another host, listed under its parent in the sidebar as a
/// row that opens it through its host.
#[derive(Clone, Debug)]
pub(crate) struct CrossHostChild {
    pub(crate) target: OpenPaseoAgent,
    pub(crate) provider: String,
    pub(crate) status: String,
    pub(crate) needs_input: bool,
    pub(crate) updated_at: u64,
    pub(crate) host: String,
    pub(crate) project: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct DescendantRef {
    pub(super) server_id: String,
    pub(super) host_label: String,
    pub(super) is_remote: bool,
    pub(super) agent_id: String,
    pub(super) title: String,
    pub(super) cwd: String,
    pub(super) repo_name: String,
    pub(super) status: String,
    pub(super) archived: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct DescendantNode {
    /// The child's own labels name its parent and that parent's host exactly.
    pub(super) labeled_child: bool,
    /// Provider-native subagent (Antigravity invoke_subagent, Claude Agent, Codex collab, etc.).
    pub(super) provider_subagent: bool,
    pub(super) tool_call_id: Option<String>,
    pub(super) server_id: String,
    pub(super) host_label: String,
    pub(super) is_remote: bool,
    pub(super) agent_id: String,
    pub(super) title: String,
    pub(super) cwd: String,
    pub(super) repo_name: String,
    pub(super) branch: Option<String>,
    pub(super) provider: String,
    pub(super) model: String,
    pub(super) status: String,
    pub(super) needs_input: bool,
    pub(super) archived: bool,
    pub(super) created_at: u64,
    pub(super) updated_at: u64,
    pub(super) summary: Option<String>,
    pub(super) summary_kind: Option<String>,
    pub(super) children: Vec<DescendantNode>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct DescendantCounts {
    pub(super) total: usize,
    pub(super) active: usize,
    pub(super) running: usize,
    pub(super) attention: usize,
    pub(super) error: usize,
    pub(super) done: usize,
    pub(super) archived: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct UnreachableHost {
    pub(super) server_id: Option<String>,
    pub(super) label: String,
    pub(super) error: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct DescendantRoot {
    pub(super) server_id: String,
    pub(super) agent_id: String,
    pub(super) host_label: String,
    pub(super) title: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct DescendantTree {
    pub(super) root: DescendantRoot,
    pub(super) parent: Option<DescendantRef>,
    pub(super) ancestors: Vec<DescendantRef>,
    pub(super) children: Vec<DescendantNode>,
    pub(super) counts: DescendantCounts,
    pub(super) unreachable_hosts: Vec<UnreachableHost>,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) tree: Option<DescendantTree>,
    pub(super) loading: bool,
    pub(super) last_fetched: Option<Instant>,
    pub(super) show_archived: bool,
    fold_finished: bool,
    anchor: AnchorSlot,
    pub(super) collapsed_branches: HashSet<String>,
}

impl State {
    fn due_for_refresh(&self, parent_busy: bool) -> bool {
        let Some(last) = self.last_fetched else {
            return true;
        };
        let has_live_children = self
            .tree
            .as_ref()
            .is_some_and(|t| t.counts.running > 0 || t.counts.attention > 0);
        let interval = if parent_busy || has_live_children {
            ACTIVE_POLL_INTERVAL
        } else {
            IDLE_POLL_INTERVAL
        };
        last.elapsed() >= interval
    }
}

struct FlatRow<'a> {
    node: &'a DescendantNode,
    ancestor_has_next: Vec<bool>,
    is_last: bool,
    parent_path: Vec<&'a str>,
    branch_key: String,
    visible_children: usize,
    branch_collapsed: bool,
}

fn flatten_visible<'a>(
    nodes: &'a [DescendantNode],
    include_archived: bool,
    collapsed_branches: &HashSet<String>,
    out: &mut Vec<FlatRow<'a>>,
) {
    flatten_branches(nodes, include_archived, collapsed_branches, &mut Vec::new(), &mut Vec::new(), out);
}

fn flatten_branches<'a>(
    nodes: &'a [DescendantNode],
    include_archived: bool,
    collapsed_branches: &HashSet<String>,
    ancestor_has_next: &mut Vec<bool>,
    parent_path: &mut Vec<&'a str>,
    out: &mut Vec<FlatRow<'a>>,
) {
    // The sidebar's rule: needing input, failed, needing a look, working, then
    // the most recent.
    let mut nodes: Vec<_> = nodes.iter().filter(|n| include_archived || !n.archived).collect();
    nodes.sort_by_key(|n| (urgency(n), std::cmp::Reverse(n.updated_at)));
    let count = nodes.len();
    for (index, node) in nodes.into_iter().enumerate() {
        let is_last = index + 1 == count;
        let branch_key = format!("{}:{}", node.server_id, node.agent_id);
        let visible_children = node
            .children
            .iter()
            .filter(|c| include_archived || !c.archived)
            .count();
        let branch_collapsed = collapsed_branches.contains(&branch_key);
        out.push(FlatRow {
            node,
            ancestor_has_next: ancestor_has_next.clone(),
            is_last,
            parent_path: parent_path.clone(),
            branch_key: branch_key.clone(),
            visible_children,
            branch_collapsed,
        });
        if visible_children > 0 && !branch_collapsed {
            ancestor_has_next.push(!is_last);
            parent_path.push(&node.title);
            flatten_branches(
                &node.children,
                include_archived,
                collapsed_branches,
                ancestor_has_next,
                parent_path,
                out,
            );
            ancestor_has_next.pop();
            parent_path.pop();
        }
    }
}

fn urgency(node: &DescendantNode) -> u8 {
    if node.needs_input {
        return 0;
    }
    match node.status.as_str() {
        "error" => 1,
        "attention" => 2,
        "running" => 3,
        _ => 4,
    }
}

/// Needs a look now: running, waiting or failed, itself or below it.
fn live(node: &DescendantNode) -> bool {
    !node.archived
        && (urgency(node) < 4 || node.children.iter().any(live))
}

/// Rows a collapsed panel keeps, and how many it folds away: the most urgent
/// of the whole tree, flat and in the sidebar's order (needs input, failed,
/// needs a look, working, then the most recent). A row kept only for what runs
/// under it ranks after every row that needs a look itself.
const PANEL_LIVE_ROWS: usize = 4;
fn compact_pick(rows: &[FlatRow<'_>]) -> Vec<usize> {
    let mut ranked: Vec<usize> = (0..rows.len()).filter(|&i| live(rows[i].node)).collect();
    ranked.sort_by_key(|&i| {
        (
            urgency(rows[i].node),
            std::cmp::Reverse(rows[i].node.updated_at),
            i,
        )
    });
    ranked.truncate(PANEL_LIVE_ROWS);
    ranked
}
fn compact_rows(rows: Vec<FlatRow<'_>>) -> (Vec<FlatRow<'_>>, usize) {
    let picked = compact_pick(&rows);
    let total = rows.len();
    let mut rows: Vec<Option<FlatRow<'_>>> = rows.into_iter().map(Some).collect();
    let kept: Vec<_> = picked
        .into_iter()
        .filter_map(|i| rows[i].take())
        .collect();
    let hidden = total - kept.len();
    (kept, hidden)
}
/// The row that unfolds the rest, or folds it back once unfolded.
fn more_label(compact: bool, show_all: bool, folded: usize) -> Option<String> {
    match (compact, show_all, folded) {
        (_, _, 0) => None,
        (true, _, hidden) => Some(format!("还有 {hidden} 个 · 展开")),
        (false, true, _) => Some("收起".to_owned()),
        _ => None,
    }
}

fn descendant_summary(counts: &DescendantCounts) -> (gpui::Hsla, String) {
    use crate::i18n::t;
    if counts.active == 0 && counts.archived > 0 {
        return (status_color("done", true), t("all archived"));
    }
    let (status, key, count) = if counts.attention > 0 {
        ("attention", "{count} need attention", counts.attention)
    } else if counts.error > 0 {
        ("error", "{count} failed", counts.error)
    } else if counts.running > 0 {
        ("running", "{count} running", counts.running)
    } else {
        ("done", "{count} finished", counts.done)
    };
    (status_color(status, false), t(key).replace("{count}", &count.to_string()))
}

fn finished_subagents(nodes: &[DescendantNode]) -> Vec<ArchiveSubagentTarget> {
    fn visit<'a>(
        nodes: &'a [DescendantNode],
        seen: &mut HashSet<(&'a str, &'a str)>,
        targets: &mut Vec<ArchiveSubagentTarget>,
    ) -> bool {
        let mut has_active = false;
        for node in nodes {
            let has_active_children = visit(&node.children, seen, targets);
            has_active |= !node.archived || has_active_children;
            if matches!(node.status.as_str(), "done" | "idle")
                && !node.archived && !node.provider_subagent && !node.needs_input && !has_active_children
                && seen.insert((&node.server_id, &node.agent_id))
            {
                targets.push(ArchiveSubagentTarget {
                    server_id: (!node.server_id.is_empty()).then(|| node.server_id.clone()),
                    agent_id: node.agent_id.clone(),
                });
            }
        }
        has_active
    }
    let mut targets = Vec::new();
    visit(nodes, &mut HashSet::new(), &mut targets);
    targets
}

fn status_color(status: &str, archived: bool) -> gpui::Hsla {
    if archived {
        return content(0.32);
    }
    match status {
        "running" => rgb(0x38bdf8).into(),
        "attention" => rgb(0xf59e0b).into(),
        "error" => rgb(0xf43f5e).into(),
        "done" => rgb(0x34d399).into(),
        _ => content(0.45),
    }
}

pub(crate) fn attention_label(status: &str, needs_input: bool) -> Option<&'static str> {
    if needs_input {
        Some("Waiting for input")
    } else if status == "error" {
        Some("Error")
    } else {
        None
    }
}

pub(crate) fn summary_color(kind: Option<&str>) -> gpui::Hsla {
    match kind {
        Some("permission") => rgb(0xf59e0b).into(),
        Some("error") => rgb(0xf43f5e).into(),
        Some("tool") => rgb(0x7dd3fc).into(),
        _ => content(0.45),
    }
}

pub(crate) fn agent_status_color(status: &str, needs_input: bool, archived: bool) -> gpui::Hsla {
    status_color(if needs_input { "attention" } else { status }, archived)
}

pub(crate) fn agent_marker(provider: &str, dot: gpui::Hsla, panel_bg: gpui::Hsla) -> gpui::Div {
    div()
        .relative()
        .size(px(20.))
        .flex_shrink_0()
        .rounded_md()
        .bg(content(0.07))
        .flex()
        .items_center()
        .justify_center()
        .child(if provider.is_empty() { icon("bot", 13.).into_any_element() }
            else { provider_icon(provider, 13.).into_any_element() })
        .child(div().absolute().right(px(-1.)).bottom(px(-1.)).size(px(6.5))
            .rounded_full().bg(dot).border(px(1.5)).border_color(panel_bg))
}

pub(crate) fn agent_action(
    id: &'static str,
    label: &'static str,
    glyph: &'static str,
) -> gpui::Stateful<gpui::Div> {
    icon_button(id, label, glyph).size(px(20.)).aria_label(crate::i18n::t(label))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

fn format_relative_age(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let now = monocode_core::time::now_ms();
    let diff_secs = now.saturating_sub(ms) / 1000;
    if diff_secs < 60 {
        "刚刚".into()
    } else if diff_secs < 3600 {
        format!("{}m", diff_secs / 60)
    } else if diff_secs < 86_400 {
        format!("{}h", diff_secs / 3600)
    } else {
        format!("{}d", diff_secs / 86_400)
    }
}

pub(crate) fn short_host_label(label: &str) -> String {
    let trimmed = label.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 16 {
        trimmed.to_owned()
    } else {
        format!("{}…", chars[..15].iter().collect::<String>())
    }
}

pub(super) fn parse_tree(value: Value) -> Result<DescendantTree, String> {
    serde_json::from_value(value).map_err(|e| format!("Invalid paseo.descendants payload: {e}"))
}

fn descendant_snapshots(nodes: &[DescendantNode]) -> HashMap<String, PaseoDescendantSnapshot> {
    fn visit(nodes: &[DescendantNode], snapshots: &mut HashMap<String, PaseoDescendantSnapshot>) {
        for node in nodes {
            snapshots.entry(node.agent_id.clone()).or_insert_with(|| PaseoDescendantSnapshot {
                server_id: node.server_id.clone(),
                host_label: node.host_label.clone(),
                agent_id: node.agent_id.clone(),
                provider_subagent: node.provider_subagent,
                tool_call_id: node.tool_call_id.clone(),
                cwd: node.cwd.clone(),
                title: node.title.clone(),
                provider: node.provider.clone(),
                status: node.status.clone(),
                needs_input: node.needs_input,
                archived: node.archived,
                summary: node.summary.clone(),
                summary_kind: node.summary_kind.clone(),
                updated_at: node.updated_at,
                child_count: node.children.len(),
            });
            visit(&node.children, snapshots);
        }
    }
    let mut snapshots = HashMap::new();
    visit(nodes, &mut snapshots);
    snapshots
}

impl Conversation {
    fn set_paseo_descendant_tree(&mut self, tree: DescendantTree, cx: &mut Context<Self>) {
        if self.remote_state.descendants.tree.as_ref() != Some(&tree) {
            let snapshots = descendant_snapshots(&tree.children);
            self.transcript.update(cx, |view, cx| view.set_paseo_descendants(snapshots, cx));
            self.remote_state.descendants.tree = Some(tree);
            cx.emit(DescendantsChanged);
        }
    }

    pub(super) fn refresh_paseo_descendants(&mut self, force: bool, cx: &mut Context<Self>) {
        if !self.is_remote()
            || !self.remote_state.capabilities.contains("paseo.descendants")
            || self.remote_state.descendants.loading
        {
            return;
        }
        if !force && !self.remote_state.descendants.due_for_refresh(self.busy) {
            return;
        }
        let Some(client) = self.remote_state.client.clone() else {
            return;
        };
        let store = self.store.clone();
        let id = self.summary.id;
        self.remote_state.descendants.loading = true;
        if force {
            cx.notify();
        }
        let work = cx.background_executor().spawn(async move {
            let remote = locked(&store)?
                .remote_session(id)?
                .ok_or_else(|| "Missing remote session".to_string())?;
            let Some(agent_id) = remote.session_id.clone() else {
                return Ok::<Option<DescendantTree>, String>(None);
            };
            let machine = remote.machine(&client)?;
            let raw = client.request(
                &machine.id,
                "paseo.descendants",
                json!({
                    "agentId": agent_id,
                    "serverId": remote.project.environment_id,
                    "includeSummaries": true,
                }),
            )?;
            Ok(Some(parse_tree(raw)?))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.remote_state.descendants.loading = false;
                this.remote_state.descendants.last_fetched = Some(Instant::now());
                if let Ok(Some(tree)) = result {
                    this.set_paseo_descendant_tree(tree, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Unarchived direct children that are not already in the same-host session list:
    /// cross-host labeled children plus provider-native subagents (e.g. Antigravity
    /// `invoke_subagent`) shown directly under their parent in the sidebar rail.
    pub(crate) fn cross_host_children(&self) -> Vec<CrossHostChild> {
        let Some(tree) = &self.remote_state.descendants.tree else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        tree.children
            .iter()
            .filter(|node| {
                !node.archived
                    && !tree.root.server_id.is_empty()
                    && ((node.labeled_child && node.server_id != tree.root.server_id)
                        || node.provider_subagent)
                    && seen.insert((node.server_id.clone(), node.agent_id.clone()))
            })
            .map(|node| {
                let same_host = node.server_id == tree.root.server_id;
                CrossHostChild {
                    target: OpenPaseoAgent {
                        server_id: node.server_id.clone(),
                        host_label: node.host_label.clone(),
                        agent_id: node.agent_id.clone(),
                        cwd: node.cwd.clone(),
                        title: node.title.clone(),
                        open_in_split: false,
                    },
                    provider: node.provider.clone(),
                    status: node.status.clone(),
                    needs_input: node.needs_input,
                    updated_at: node.updated_at,
                    host: if same_host {
                        String::new()
                    } else {
                        short_host_label(&node.host_label)
                    },
                    project: if same_host {
                        String::new()
                    } else {
                        node.repo_name.clone()
                    },
                }
            })
            .collect()
    }
    /// Unarchived direct same-host labeled children discovered by `paseo.descendants`
    /// (used to trigger an immediate project index sync and provide an instant virtual
    /// fallback on the parent's sidebar rail before `sessions.list` lands).
    pub(crate) fn same_host_children(&self) -> Vec<CrossHostChild> {
        let Some(tree) = &self.remote_state.descendants.tree else {
            return Vec::new();
        };
        if tree.root.server_id.is_empty() {
            return Vec::new();
        }
        let mut seen = HashSet::new();
        tree.children
            .iter()
            .filter(|node| {
                !node.archived
                    && !node.provider_subagent
                    && node.labeled_child
                    && node.server_id == tree.root.server_id
                    && seen.insert(node.agent_id.clone())
            })
            .map(|node| CrossHostChild {
                target: OpenPaseoAgent {
                    server_id: node.server_id.clone(),
                    host_label: node.host_label.clone(),
                    agent_id: node.agent_id.clone(),
                    cwd: node.cwd.clone(),
                    title: node.title.clone(),
                    open_in_split: false,
                },
                provider: node.provider.clone(),
                status: node.status.clone(),
                needs_input: node.needs_input,
                updated_at: node.updated_at,
                host: String::new(),
                project: String::new(),
            })
            .collect()
    }
    #[cfg(test)]
    pub(crate) fn set_descendants_for_test(&mut self, tree: Value, cx: &mut Context<Self>) {
        self.set_paseo_descendant_tree(parse_tree(tree).unwrap(), cx);
        cx.notify();
    }
    #[cfg(test)]
    pub(crate) fn set_panel_show_all_for_test(&mut self, show_all: bool, cx: &mut Context<Self>) {
        self.paseo_panel = Some(PaseoPanel::Descendants);
        self.remote_state.descendants.fold_finished = !show_all;
        cx.notify();
    }

    pub(super) fn paseo_parent_capsule(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tree = self.remote_state.descendants.tree.as_ref()?;
        let parent = tree.parent.as_ref().or_else(|| tree.ancestors.first())?;
        let target = OpenPaseoAgent {
            server_id: parent.server_id.clone(),
            host_label: parent.host_label.clone(),
            agent_id: parent.agent_id.clone(),
            cwd: parent.cwd.clone(),
            title: parent.title.clone(),
            open_in_split: false,
        };
        Some(paseo_capsule("paseo-parent-pill")
            .debug_selector(|| "paseo-parent-pill".into())
            .role(Role::Button)
            .aria_label(crate::i18n::t("Parent conversation"))
            .cursor_pointer()
            .hover(|s| s.bg(content(0.11)))
            .child(icon("arrow-left", 12.))
            .child(div().size(px(6.)).rounded_full().flex_shrink_0()
                .bg(status_color(&parent.status, parent.archived)))
            .child(div().min_w_0().max_w(px(200.)).truncate().child(parent.title.clone()))
            .when(!parent.host_label.is_empty() && parent.server_id != tree.root.server_id, |d| {
                d.child(div().text_color(content(0.45)).child(short_host_label(&parent.host_label)))
            })
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(target.clone())))
            .into_any_element())
    }

    pub(super) fn paseo_descendants_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = &self.remote_state.descendants;
        let tree = state.tree.as_ref().filter(|tree| !tree.children.is_empty())?;
        let (status, summary) = descendant_summary(&tree.counts);
        let label = crate::i18n::t("{count} subagents").replace("{count}", &tree.counts.total.to_string());
        Some(paseo_capsule("paseo-descendants-pill")
            .debug_selector(|| "paseo-descendants-pill".into())
            .role(Role::Button)
            .aria_expanded(self.paseo_panel == Some(PaseoPanel::Descendants))
            .cursor_pointer()
            .hover(|s| s.bg(content(0.11)))
            .child(state.anchor.probe())
            .child(div().size(px(6.)).rounded_full().flex_shrink_0().bg(status))
            .child(label)
            .child(div().text_color(content(0.48)).child(format!("· {summary}")))
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_paseo_panel(PaseoPanel::Descendants, window, cx);
            }))
            .into_any_element())
    }

    pub(super) fn paseo_descendants_popover(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = &self.remote_state.descendants;
        state.tree.as_ref()?;
        Some(self.paseo_popover("paseo-descendants-popover", &state.anchor, 580., 440., cx)
            .child(self.render_paseo_lineage_panel(false, cx))
            .into_any_element())
    }

    pub(crate) fn render_paseo_lineage_panel(
        &self,
        docked: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::i18n::t;

        let state = &self.remote_state.descendants;
        let Some(tree) = &state.tree else {
            return div().size_full().p_3().text_size(px(12.)).text_color(content(0.5))
                .child(t(if state.loading { "Loading…" } else { "No subagents" }))
                .into_any_element();
        };
        let counts = &tree.counts;
        let include_archived = state.show_archived || counts.active == 0;
        let targets = finished_subagents(&tree.children);
        let header = div()
            .flex().items_center().flex_wrap().gap(px(6.)).flex_shrink_0().px(px(10.)).py(px(7.))
            .text_size(px(12.)).line_height(px(16.))
            .child(div().flex_1().font_weight(gpui::FontWeight::MEDIUM).text_color(content(0.88))
                .child(t("{count} subagents").replace("{count}", &counts.total.to_string())))
            .when(!docked && self.can_pin_descendants, |d| {
                d.child(paseo_popover_button("paseo-pin-descendants", "Pin to right panel", false)
                    .child(icon("pin", 12.))
                    .child(t("Pin to right panel"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_paseo_panel(cx);
                        cx.emit(PinDescendantsPanel);
                    })))
            })
            .when(!targets.is_empty(), |d| {
                d.child(paseo_popover_button("paseo-archive-finished", "Archive finished", false)
                    .debug_selector(|| "paseo-archive-finished".into())
                    .child(t("Archive finished"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !docked {
                            this.close_paseo_panel(cx);
                        }
                        cx.emit(ArchiveSubagentsRequest { targets: targets.clone() });
                    })))
            })
            .when(counts.archived > 0 && counts.active > 0, |d| {
                d.child(paseo_popover_button("paseo-descendants-archived-toggle", "Show archived", false)
                    .aria_toggled(if include_archived { gpui::Toggled::True } else { gpui::Toggled::False })
                    .when(include_archived, |d| d.bg(content(0.14)).text_color(content(0.95)))
                    .child(t("Archived {count}").replace("{count}", &counts.archived.to_string()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.remote_state.descendants.show_archived ^= true;
                        cx.notify();
                    })))
            })
            .child(paseo_refresh_button("paseo-descendants-refresh", state.loading)
                .on_click(cx.listener(|this, _, _, cx| this.refresh_paseo_descendants(true, cx))));

        let mut rows = Vec::new();
        flatten_visible(&tree.children, include_archived, &state.collapsed_branches, &mut rows);
        let compact = !docked && state.fold_finished && !include_archived;
        let show_all = !docked && !state.fold_finished && !include_archived;
        let (rows, folded) = if compact {
            compact_rows(rows)
        } else {
            let folded = if show_all { rows.len() - compact_pick(&rows).len() } else { 0 };
            (rows, folded)
        };

        let ancestors: Vec<_> = if !docked {
            Vec::new()
        } else if tree.ancestors.is_empty() {
            tree.parent.iter().collect()
        } else {
            tree.ancestors.iter().rev().collect()
        };
        let depth = ancestors.len();
        let panel_bg = if docked { pane_fill() } else { crate::popover::glass_tint() };
        let body = div()
            .id("paseo-descendants-list")
            .w_full()
            .min_w_0()
            .min_h_0()
            .when(docked, |d| d.flex_1())
            .overflow_y_scroll()
            .px(px(5.))
            .flex()
            .flex_col()
            .children(ancestors.into_iter().enumerate().map(|(ix, ancestor)| {
                let target = OpenPaseoAgent {
                    server_id: ancestor.server_id.clone(),
                    host_label: ancestor.host_label.clone(),
                    agent_id: ancestor.agent_id.clone(),
                    cwd: ancestor.cwd.clone(),
                    title: ancestor.title.clone(),
                    open_in_split: false,
                };
                div().id(("paseo-ancestor", ix)).role(Role::Button)
                    .relative().flex_shrink_0().min_w_0().flex().items_center().gap(px(5.))
                    .pl(px(6. + ix as f32 * 16.)).py(px(4.)).rounded_md()
                    .cursor_pointer().hover(|s| s.bg(content(0.06)))
                    .when(ix > 0, |d| d.child(div().absolute().top_0().bottom_0().left(px((ix - 1) as f32 * 16.))
                        .child(crate::activity::rail_branch_at(true, true, 2.))))
                    .child(agent_marker("", status_color(&ancestor.status, ancestor.archived), panel_bg))
                    .child(div().min_w_0().text_size(px(12.5)).child(ancestor.title.clone()))
                    .when(ancestor.server_id != tree.root.server_id && !ancestor.host_label.is_empty(), |d| {
                        d.child(lineage_tag(short_host_label(&ancestor.host_label)))
                    })
                    .on_click(cx.listener(move |_, event: &gpui::ClickEvent, _, cx| cx.emit(OpenPaseoAgent {
                        open_in_split: event.modifiers().alt,
                        ..target.clone()
                    })))
            }))
            .when(docked, |d| {
                d.child(div().id("paseo-current-agent").relative().flex().items_center()
                    .flex_shrink_0().gap(px(5.)).pl(px(6. + depth as f32 * 16.)).py(px(4.))
                    .rounded_md().bg(content(0.08))
                    .when(depth > 0, |d| d.child(div().absolute().top_0().bottom_0().left(px((depth - 1) as f32 * 16.))
                        .child(crate::activity::rail_branch_at(true, true, 2.))))
                    .child(agent_marker(
                        &self.summary.provider,
                        agent_status_color(if self.busy { "running" } else { "idle" }, self.needs_approval(), self.summary.archived),
                        panel_bg,
                    ))
                    .child(div().min_w_0().text_size(px(12.5)).font_weight(gpui::FontWeight::MEDIUM)
                        .child(tree.root.title.as_deref().unwrap_or(&self.summary.title).to_owned())))
            })
            .children(rows.into_iter().enumerate().map(|(ix, flat)| {
                self.paseo_lineage_row(flat, ix, depth, compact, tree, panel_bg, cx)
            }))
            .children(more_label(compact, show_all, folded).map(|label| {
                div().id("paseo-descendants-more")
                    .debug_selector(|| "paseo-descendants-more".into())
                    .role(Role::Button).flex_shrink_0().h(px(26.)).px(px(8.))
                    .flex().items_center().rounded_md().text_size(px(11.)).text_color(content(0.45))
                    .cursor_pointer().hover(|s| s.bg(content(0.06)).text_color(content(0.75)))
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.remote_state.descendants.fold_finished ^= true;
                        cx.notify();
                    }))
            }));

        div().flex().flex_col().min_h_0().min_w_0().w_full()
            .when(docked, |d| d.h_full())
            .child(header)
            .when(!tree.unreachable_hosts.is_empty(), |d| {
                d.child(div().px(px(10.)).pb(px(6.)).text_size(px(11.)).text_color(rgb(0xf59e0b)).child(
                    t("{count} hosts offline").replace("{count}", &tree.unreachable_hosts.len().to_string()),
                ))
            })
            .child(body)
            .into_any_element()
    }

    fn paseo_lineage_row(
        &self,
        flat: FlatRow<'_>,
        ix: usize,
        depth: usize,
        compact: bool,
        tree: &DescendantTree,
        panel_bg: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::i18n::t;

        let node = flat.node;
        let target = OpenPaseoAgent {
            server_id: node.server_id.clone(),
            host_label: node.host_label.clone(),
            agent_id: node.agent_id.clone(),
            cwd: node.cwd.clone(),
            title: node.title.clone(),
            open_in_split: false,
        };
        let split_target = target.clone();
        let dot = agent_status_color(&node.status, node.needs_input, node.archived);
        let age = format_relative_age(node.updated_at);
        let summary = node.summary.as_ref().filter(|s| !s.trim().is_empty());
        let archivable = !node.archived
            && !node.provider_subagent
            && matches!(node.status.as_str(), "done" | "idle");
        let breadcrumbs = compact.then(|| {
            flat.parent_path.iter().filter(|title| !title.is_empty()).copied().collect::<Vec<_>>().join(" › ")
        }).filter(|path| !path.is_empty());
        let prefix = breadcrumbs.map(|path| format!("{path} › ")).unwrap_or_default();
        let title_text = gpui::StyledText::new(format!("{prefix}{}", node.title))
            .with_highlights((!prefix.is_empty()).then_some((0..prefix.len(), gpui::HighlightStyle {
                color: Some(content(0.46)), ..Default::default()
            })));
        let group = SharedString::from(format!("paseo-descendant-{ix}"));
        let left = (depth + flat.ancestor_has_next.len()) as f32 * 16.;
        let root_repo = self.summary.cwd.rsplit_once("/worktrees/")
            .and_then(|(_, worktree)| worktree.split_once('/').map(|(repo, _)| repo))
            .or_else(|| Path::new(&self.summary.cwd).file_name().and_then(|name| name.to_str()));
        let show_repo = !node.repo_name.is_empty() && node.cwd != self.summary.cwd
            && root_repo != Some(node.repo_name.as_str());
        let title = div().min_w_0().flex().items_center().flex_wrap().gap(px(4.))
            .child(div().min_w_0().text_size(px(12.5)).line_height(px(16.))
                .font_weight(gpui::FontWeight::MEDIUM).text_color(content(if node.archived { 0.55 } else { 0.86 }))
                .child(title_text))
            .when(
                !node.host_label.is_empty()
                    && (node.server_id != tree.root.server_id
                        || (node.is_remote && !node.provider_subagent)),
                |d| {
                d.child(lineage_tag(short_host_label(&node.host_label)))
            })
            .when(show_repo, |d| d.child(lineage_tag(short_host_label(&node.repo_name))))
            .when(flat.visible_children > 0, |d| {
                let count = t("{count} children").replace("{count}", &flat.visible_children.to_string());
                d.map(|d| if compact {
                    d.child(lineage_tag(count))
                } else {
                    let key = flat.branch_key;
                    d.child(paseo_popover_button("paseo-desc-branch", "Toggle descendants", false)
                        .h(px(16.)).px(px(4.)).aria_expanded(!flat.branch_collapsed)
                        .child(icon(if flat.branch_collapsed { "chevron-right" } else { "chevron-down" }, 10.))
                        .child(count)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let set = &mut this.remote_state.descendants.collapsed_branches;
                            if !set.remove(&key) {
                                set.insert(key.clone());
                            }
                            cx.notify();
                        })))
                })
            });
        let actions = div().absolute().right_0().h_full().flex().items_center()
            .child(agent_action("paseo-split", "Open in right split", "panel-right")
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(OpenPaseoAgent { open_in_split: true, ..split_target.clone() });
                })))
            .children(summary.map(|summary| {
                let (title, summary) = (node.title.clone(), summary.clone());
                agent_action("paseo-quote", "Quote summary", "message-square")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.quote_subagent_summary(&title, &summary, window, cx);
                    }))
            }))
            .when(archivable, |d| {
                let target = ArchiveSubagentTarget {
                    server_id: (!node.server_id.is_empty()).then(|| node.server_id.clone()),
                    agent_id: node.agent_id.clone(),
                };
                d.child(agent_action("paseo-archive", "Archive", "archive")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(ArchiveSubagentsRequest { targets: vec![target.clone()] });
                    })))
            });

        div().id(("paseo-desc-row", ix)).debug_selector(move || format!("paseo-desc-row-{ix}"))
            .role(Role::Button).relative().group(group.clone())
            .flex_shrink_0().w_full().min_w_0().flex().items_start().gap(px(6.))
            .pl(px(if compact { 6. } else { left + 16. })).pr(px(5.)).py(px(4.))
            .rounded_md().cursor_pointer().hover(|s| s.bg(content(0.06)))
            .when(!compact, |d| {
                d.children(flat.ancestor_has_next.iter().enumerate().filter_map(|(level, has_next)| {
                    has_next.then(|| div().absolute().top_0().bottom_0()
                        .left(px(6. + (depth + level) as f32 * 16.))
                        .w(px(1.)).bg(crate::theme::rail_color()))
                }))
                .child(div().absolute().top_0().bottom_0().left(px(left))
                    .child(crate::activity::rail_branch_at(flat.is_last, true, 2.)))
            })
            .child(agent_marker(&node.provider, dot, panel_bg))
            .child(div().min_w_0().flex_1().flex().flex_col()
                .child(title)
                .children(summary.map(|summary| div().min_w_0().truncate()
                    .text_size(px(11.)).line_height(px(14.))
                    .text_color(summary_color(node.summary_kind.as_deref())).child(summary.clone()))))
            .children(attention_label(&node.status, node.needs_input).map(|label| {
                div().flex_shrink_0().text_size(px(10.)).line_height(px(20.)).text_color(dot).child(t(label))
            }))
            .child(div().relative().flex_shrink_0().h(px(20.))
                .w(px((20. * (1 + usize::from(archivable) + usize::from(summary.is_some())) as f32).max(26.)))
                .child(div().id("paseo-desc-age").absolute().right_0().line_height(px(20.))
                    .text_size(px(10.)).text_color(content(0.44)).font_features(crate::right_panel::tabular())
                    .group_hover(group.clone(), |s| s.invisible()).child(age))
                .child(actions.id("paseo-desc-actions").invisible().group_hover(group, |s| s.visible())))
            .on_click(cx.listener(move |_, event: &gpui::ClickEvent, _, cx| {
                cx.emit(OpenPaseoAgent { open_in_split: event.modifiers().alt, ..target.clone() });
            }))
            .into_any_element()
    }
}

fn lineage_tag(text: String) -> gpui::Div {
    div().flex_shrink_0().px(px(4.)).rounded(px(4.)).bg(content(0.05))
        .text_size(px(10.)).line_height(px(15.)).text_color(content(0.5)).child(text)

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_descendant_tree_and_flattens_with_collapse_and_archive_filters() {
        let payload = json!({
            "root": { "serverId": "mac", "agentId": "leader", "hostLabel": "Local Mac" },
            "parent": null,
            "ancestors": [],
            "children": [
                {
                    "serverId": "boe",
                    "hostLabel": "Devbox BOE",
                    "isRemote": true,
                    "agentId": "c3",
                    "title": "[队长3] mall_channel",
                    "cwd": "/work/mall_channel",
                    "repoName": "mall_channel",
                    "status": "running",
                    "archived": false,
                    "summary": "已拉起 2 个孙子",
                    "summaryKind": "assistant",
                    "children": [
                        {
                            "serverId": "boe",
                            "hostLabel": "Devbox BOE",
                            "isRemote": true,
                            "agentId": "g3a",
                            "title": "[孙3A]",
                            "status": "done",
                            "archived": false,
                            "children": []
                        },
                        {
                            "serverId": "boe",
                            "hostLabel": "Devbox BOE",
                            "isRemote": true,
                            "agentId": "g3-arch",
                            "title": "[已归档孙]",
                            "status": "archived",
                            "archived": true,
                            "children": []
                        }
                    ]
                }
            ],
            "counts": { "total": 3, "active": 2, "running": 1, "done": 1, "archived": 1 },
            "unreachableHosts": []
        });
        let tree = parse_tree(payload).unwrap();
        assert_eq!(tree.counts.total, 3);
        let mut rows = Vec::new();
        flatten_visible(&tree.children, false, &HashSet::new(), &mut rows);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (
                rows[0].node.agent_id.as_str(),
                rows[0].ancestor_has_next.len(),
                rows[0].visible_children
            ),
            ("c3", 0, 1)
        );
        assert_eq!(rows[1].node.agent_id, "g3a");
        assert_eq!(rows[1].ancestor_has_next, [false]);
        assert!(rows[1].is_last, "the hidden archived sibling leaves no open rail");

        let mut collapsed = HashSet::new();
        collapsed.insert("boe:c3".to_owned());
        rows.clear();
        flatten_visible(&tree.children, true, &collapsed, &mut rows);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].visible_children, 2);
    }

    #[test]
    fn panel_lists_urgent_children_first_and_folds_the_finished_ones() {
        let mut children = Vec::new();
        for n in 0..6 {
            children.push(json!({"serverId":"mac","agentId":format!("done{n}"),"title":"d","status":"done","updatedAt":100 + n}));
        }
        children.push(json!({"serverId":"mac","agentId":"run","title":"r","status":"running","updatedAt":1}));
        children.push(json!({"serverId":"mac","agentId":"ask","title":"a","status":"attention","updatedAt":2}));
        children.push(json!({"serverId":"mac","agentId":"ask-new","title":"a","status":"attention","updatedAt":9}));
        children.push(json!({"serverId":"mac","agentId":"input","title":"i","status":"attention","needsInput":true,"updatedAt":0}));
        let tree = parse_tree(json!({"children": children, "counts": {"total": 10}})).unwrap();
        let mut rows = Vec::new();
        flatten_visible(&tree.children, false, &HashSet::new(), &mut rows);
        let order: Vec<_> = rows.iter().take(5).map(|r| r.node.agent_id.as_str()).collect();
        assert_eq!(order, ["input", "ask-new", "ask", "run", "done5"]);
        let (kept, hidden) = compact_rows(rows);
        assert_eq!(
            kept.iter().map(|r| r.node.agent_id.as_str()).collect::<Vec<_>>(),
            ["input", "ask-new", "ask", "run"]
        );
        assert_eq!(hidden, 6, "the finished ones fold into one row");
    }

    #[test]
    fn compact_panel_keeps_the_most_urgent_rows_of_the_whole_tree_not_the_first_four() {
        // A child waiting on the user, with three working below it, and a failed
        // sibling: the failed one must not fold away behind the working three.
        let run = |id: &str, at: u64| {
            json!({"serverId":"mac","agentId":id,"title":id,"status":"running","updatedAt":at})
        };
        let tree = parse_tree(json!({
            "children": [
                {"serverId":"mac","agentId":"ask","title":"ask","status":"attention","needsInput":true,
                 "updatedAt":5,"children":[run("g1", 30), run("g2", 20), run("g3", 10)]},
                {"serverId":"mac","agentId":"failed","title":"failed","status":"error","updatedAt":1},
                {"serverId":"mac","agentId":"old","title":"old","status":"done","updatedAt":99},
            ],
            "counts": {"total": 6, "active": 6, "running": 3, "attention": 1, "error": 1}
        }))
        .unwrap();
        let mut rows = Vec::new();
        flatten_visible(&tree.children, false, &HashSet::new(), &mut rows);
        let (kept, hidden) = compact_rows(rows);
        let ids: Vec<_> = kept.iter().map(|r| r.node.agent_id.as_str()).collect();
        assert_eq!(ids, ["ask", "failed", "g1", "g2"], "the sidebar's order, flat");
        assert_eq!(kept[2].parent_path, ["ask"]);
        assert_eq!(hidden, 2, "the third working child and the finished one");
    }

    #[test]
    fn file_tree_connectors_follow_siblings_and_only_show_attention_labels() {
        let tree = parse_tree(json!({"children": [
            {"agentId":"a", "title":"Parent", "status":"running", "children":[
                {"agentId":"b", "title":"Child", "status":"done", "children":[
                    {"agentId":"c", "title":"Grandchild", "status":"running"}
                ]},
                {"agentId":"d", "status":"idle"}
            ]},
            {"agentId":"e", "status":"done"}
        ]})).unwrap();
        let mut rows = Vec::new();
        flatten_visible(&tree.children, false, &HashSet::new(), &mut rows);
        let rails: Vec<_> = rows.iter().map(|row| {
            (row.node.agent_id.as_str(), row.ancestor_has_next.as_slice(), row.is_last)
        }).collect();
        assert_eq!(rails, [
            ("a", [].as_slice(), false),
            ("b", [true].as_slice(), false),
            ("c", [true, true].as_slice(), true),
            ("d", [true].as_slice(), true),
            ("e", [].as_slice(), true),
        ]);
        assert_eq!(rows[2].parent_path, ["Parent", "Child"]);
        for status in ["running", "done", "idle", "attention"] {
            assert_eq!(attention_label(status, false), None);
        }
        assert_eq!(attention_label("running", true), Some("Waiting for input"));
        assert_eq!(attention_label("error", false), Some("Error"));
        let snapshots = descendant_snapshots(&tree.children);
        assert_eq!(snapshots["a"].child_count, 2);
        assert_eq!(snapshots["c"].title, "Grandchild");
    }

    #[test]
    fn capsule_summary_and_archive_include_nested_finished_subagents() {
        let tree = parse_tree(json!({
            "children": [
                {"serverId":"local","agentId":"parent","status":"done","children":[
                    {"agentId":"archived","status":"done","archived":true,"children":[
                        {"serverId":"remote","agentId":"finished","status":"done"}
                    ]}
                ]},
                {"serverId":"local","agentId":"finished","status":"idle","children":[
                    {"agentId":"old","archived":true}
                ]},
                {"agentId":"attention","status":"attention","needsInput":true},
                {"agentId":"failed","status":"error"}
            ],
            "counts":{"total":5,"active":4,"running":1,"done":1,"archived":1}
        })).unwrap();
        assert_eq!(finished_subagents(&tree.children), [
            ArchiveSubagentTarget { server_id: Some("remote".into()), agent_id: "finished".into() },
            ArchiveSubagentTarget { server_id: Some("local".into()), agent_id: "finished".into() },
        ]);
        assert_eq!(descendant_summary(&tree.counts).1, "1 running");
        let archived = DescendantCounts { total: 2, archived: 2, ..Default::default() };
        assert_eq!(descendant_summary(&archived).1, "all archived");
    }

    #[test]
    fn provider_subagents_skip_agent_archive_and_preserve_tool_call_id() {
        let tree = parse_tree(json!({
            "root": {"serverId": "ai", "agentId": "parent", "hostLabel": "Devbox AI"},
            "children": [
                {
                    "labeledChild": true,
                    "providerSubagent": true,
                    "toolCallId": "tc-1",
                    "serverId": "ai",
                    "hostLabel": "Devbox AI",
                    "isRemote": true,
                    "agentId": "paseo-subagent:parent:sub-1",
                    "title": "Code Reviewer",
                    "status": "done",
                    "archived": false
                },
                {
                    "labeledChild": true,
                    "providerSubagent": false,
                    "serverId": "ai",
                    "agentId": "real-child",
                    "title": "Real Child",
                    "status": "done",
                    "archived": false
                }
            ],
            "counts": {"total": 2, "active": 2, "done": 2}
        }))
        .unwrap();
        assert_eq!(
            finished_subagents(&tree.children),
            [ArchiveSubagentTarget {
                server_id: Some("ai".into()),
                agent_id: "real-child".into(),
            }]
        );
        let snaps = descendant_snapshots(&tree.children);
        let sub = &snaps["paseo-subagent:parent:sub-1"];
        assert!(sub.provider_subagent);
        assert_eq!(sub.tool_call_id.as_deref(), Some("tc-1"));
    }
}
