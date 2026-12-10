//! In-conversation multi-host Paseo descendant tree (children -> grandchildren -> ...)
//! with live status, latest progress/conclusion summary, ancestor back-navigation,
//! and one-click cross-host session jump.
use super::*;
use gpui::rgb;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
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
}

/// The tree changed, so its parent's rail in the sidebar must too.
pub(crate) struct DescendantsChanged;
impl gpui::EventEmitter<DescendantsChanged> for Conversation {}

/// A child on another host, listed under its parent in the sidebar as a
/// row that opens it through its host.
#[derive(Clone, Debug)]
pub(crate) struct CrossHostChild {
    pub(crate) target: OpenPaseoAgent,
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
    /// `None` = auto (expand only while any child is running/attention/error;
    /// collapse to a single compact bar when all children are done/archived).
    /// `Some(bool)` = explicit user preference preserved across refreshes.
    pub(super) collapsed: Option<bool>,
    pub(super) show_archived: bool,
    /// Every child listed, rather than the few that need a look.
    pub(super) show_all: bool,
    pub(super) collapsed_branches: HashSet<String>,
}

impl State {
    fn is_collapsed(&self, tree: &DescendantTree) -> bool {
        self.collapsed.unwrap_or_else(|| {
            tree.counts.running == 0 && tree.counts.attention == 0 && tree.counts.error == 0
        })
    }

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

fn deck_inset(below_shelves: usize) -> gpui::Pixels {
    match below_shelves {
        0 => px(8.),
        1 => px(20.),
        _ => px(28.),
    }
}

fn collapsed_preview(tree: &DescendantTree) -> Option<String> {
    // Only a child that needs a look (running, waiting or failed) is worth naming on the collapsed bar.
    fn live(nodes: &[DescendantNode]) -> Option<&DescendantNode> {
        nodes.iter().find_map(|node| {
            (!node.archived && matches!(node.status.as_str(), "running" | "attention" | "error"))
                .then_some(node)
                .or_else(|| live(&node.children))
        })
    }
    let title = live(&tree.children)?.title.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

struct FlatRow<'a> {
    node: &'a DescendantNode,
    depth: usize,
    branch_key: String,
    visible_children: usize,
    branch_collapsed: bool,
}

fn flatten_visible<'a>(
    nodes: &'a [DescendantNode],
    depth: usize,
    include_archived: bool,
    collapsed_branches: &HashSet<String>,
    out: &mut Vec<FlatRow<'a>>,
) {
    // The sidebar's rule: needing input, failed, needing a look, working, then
    // the most recent.
    let mut nodes: Vec<&DescendantNode> = nodes.iter().collect();
    nodes.sort_by_key(|n| (urgency(n), std::cmp::Reverse(n.updated_at)));
    for node in nodes {
        if node.archived && !include_archived {
            continue;
        }
        let branch_key = format!("{}:{}", node.server_id, node.agent_id);
        let visible_children = node
            .children
            .iter()
            .filter(|c| include_archived || !c.archived)
            .count();
        let branch_collapsed = collapsed_branches.contains(&branch_key);
        out.push(FlatRow {
            node,
            depth,
            branch_key: branch_key.clone(),
            visible_children,
            branch_collapsed,
        });
        if visible_children > 0 && !branch_collapsed {
            flatten_visible(
                &node.children,
                depth + 1,
                include_archived,
                collapsed_branches,
                out,
            );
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
/// under it ranks after every row that needs a look itself. Kept rows lose
/// their depth, branch toggle and tree line: with their parents folded away
/// an indent would hang them under nothing.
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
        .map(|row| FlatRow {
            depth: 0,
            visible_children: 0,
            branch_collapsed: false,
            ..row
        })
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

fn status_label(status: &str, archived: bool) -> &'static str {
    if archived {
        return "已归档";
    }
    match status {
        "running" => "运行中",
        "attention" => "待处理",
        "error" => "报错",
        "done" => "已完成",
        _ => "空闲",
    }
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

fn short_host_label(label: &str) -> String {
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

impl Conversation {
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
                    let changed = this.remote_state.descendants.tree.as_ref() != Some(&tree);
                    this.remote_state.descendants.tree = Some(tree);
                    if changed {
                        cx.emit(DescendantsChanged);
                        cx.notify();
                    }
                } else if force {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Unarchived direct children on other hosts whose labels name this parent and
    /// its host exactly, once per host and agent.
    pub(crate) fn cross_host_children(&self) -> Vec<CrossHostChild> {
        let Some(tree) = &self.remote_state.descendants.tree else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        tree.children
            .iter()
            .filter(|node| {
                !node.archived
                    && node.labeled_child
                    && !tree.root.server_id.is_empty()
                    && node.server_id != tree.root.server_id
                    && seen.insert((node.server_id.clone(), node.agent_id.clone()))
            })
            .map(|node| CrossHostChild {
                target: OpenPaseoAgent {
                    server_id: node.server_id.clone(),
                    host_label: node.host_label.clone(),
                    agent_id: node.agent_id.clone(),
                    cwd: node.cwd.clone(),
                    title: node.title.clone(),
                },
                status: node.status.clone(),
                needs_input: node.needs_input,
                updated_at: node.updated_at,
                host: short_host_label(&node.host_label),
                project: node.repo_name.clone(),
            })
            .collect()
    }
    #[cfg(test)]
    pub(crate) fn set_descendants_for_test(&mut self, tree: Value, cx: &mut Context<Self>) {
        self.remote_state.descendants.tree = Some(parse_tree(tree).unwrap());
        cx.emit(DescendantsChanged);
    }
    #[cfg(test)]
    pub(crate) fn set_panel_show_all_for_test(&mut self, show_all: bool, cx: &mut Context<Self>) {
        self.remote_state.descendants.collapsed = Some(false);
        self.remote_state.descendants.show_all = show_all;
        cx.notify();
    }

    pub(super) fn paseo_descendants_shelf(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tree = self.remote_state.descendants.tree.as_ref()?;
        let has_children = !tree.children.is_empty();
        let has_ancestors = !tree.ancestors.is_empty();
        if !has_children && !has_ancestors {
            return None;
        }

        let below_shelves = usize::from(!self.follow_ups.state.messages.is_empty())
            + usize::from(!self.background.tasks.is_empty())
            + usize::from(self.changes.open && !self.is_remote())
            + usize::from(!self.approvals.is_empty());
        let inset = deck_inset(below_shelves);
        let root_server = tree.root.server_id.clone();

        let mut card = composer_shelf::frame(self.classic_layout)
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col();

        // Top ancestor breadcrumb (e.g. `← 父对话 · 频道全栈需求总控 › 队长3`).
        if has_ancestors {
            // `ancestors` arrives nearest-first (`[parent, grandparent, ...]`); display root -> parent.
            let chain: Vec<&DescendantRef> = tree.ancestors.iter().rev().collect();
            let mut trail = div()
                .min_h(px(28.))
                .px(px(10.))
                .py(px(4.))
                .when(has_children, |d| d.border_b_1().border_color(content(0.06)))
                .flex()
                .items_center()
                .flex_wrap()
                .gap_1()
                .text_size(px(11.))
                .text_color(content(0.5))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(content(0.4))
                        .child("← 父对话"),
                );

            for (ix, anc) in chain.iter().enumerate() {
                if ix > 0 {
                    trail = trail.child(div().flex_shrink_0().text_color(content(0.28)).child("›"));
                }
                let target = OpenPaseoAgent {
                    server_id: anc.server_id.clone(),
                    host_label: anc.host_label.clone(),
                    agent_id: anc.agent_id.clone(),
                    cwd: anc.cwd.clone(),
                    title: anc.title.clone(),
                };
                let show_host = !anc.host_label.is_empty() && anc.server_id != root_server;
                let host_badge = short_host_label(&anc.host_label);
                let title = anc.title.clone();
                let dot_color = status_color(&anc.status, anc.archived);
                trail = trail.child(
                    div()
                        .id(("paseo-ancestor", ix))
                        .role(Role::Button)
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .bg(content(0.04))
                        .hover(|s| s.bg(content(0.1)))
                        .cursor(CursorStyle::PointingHand)
                        .flex()
                        .items_center()
                        .gap_1()
                        .max_w(px(260.))
                        .min_w_0()
                        .overflow_hidden()
                        .child(
                            div()
                                .size(px(6.))
                                .rounded_full()
                                .flex_shrink_0()
                                .bg(dot_color),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .truncate()
                                .text_color(content(0.8))
                                .child(title),
                        )
                        .when(show_host, |d| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(10.))
                                    .text_color(content(0.42))
                                    .child(host_badge),
                            )
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(target.clone());
                        })),
                );
            }
            card = card.child(trail);
        }

        if !has_children {
            return Some(
                composer_shelf::shelf("paseo-descendants-shelf")
                    .debug_selector(|| "paseo-descendants-shelf".into())
                    .px(inset)
                    .child(card)
                    .into_any_element(),
            );
        }

        let collapsed = self.remote_state.descendants.is_collapsed(tree);
        let loading = self.remote_state.descendants.loading;
        let include_archived =
            self.remote_state.descendants.show_archived || tree.counts.active == 0;
        let counts = &tree.counts;
        let preview = collapsed.then(|| collapsed_preview(tree)).flatten();

        // Compact header matching native `composer_shelf` cards (`background_shelf` / `message_queue`).
        let mut stats = Vec::new();
        if counts.running > 0 {
            stats.push(
                div()
                    .text_color(rgb(0x38bdf8))
                    .child(format!("{} 运行中", counts.running)),
            );
        }
        if counts.attention > 0 {
            stats.push(
                div()
                    .text_color(rgb(0xf59e0b))
                    .child(format!("{} 待处理", counts.attention)),
            );
        }
        if counts.error > 0 {
            stats.push(
                div()
                    .text_color(rgb(0xf43f5e))
                    .child(format!("{} 报错", counts.error)),
            );
        }
        if counts.done > 0 {
            stats.push(
                div()
                    .text_color(rgb(0x34d399))
                    .child(format!("{} 已完成", counts.done)),
            );
        }
        if counts.active == 0 && counts.archived > 0 {
            stats.push(div().text_color(content(0.38)).child("均已归档"));
        }
        // 「6 个子对话 · 均已归档」: a dim dot sets the stats apart from the title.
        let stats = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(11.))
            .text_color(content(0.45))
            .when(!stats.is_empty(), |d| {
                d.child(div().text_color(content(0.3)).child("·"))
            })
            .children(stats);

        let next_collapsed = !collapsed;
        let header = div()
            .id("paseo-descendants-header")
            .debug_selector(|| "paseo-descendants-header".into())
            .role(Role::Button)
            .aria_expanded(!collapsed)
            .h(px(30.))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(10.))
            .cursor(CursorStyle::PointingHand)
            .hover(|s| s.bg(content(0.03)))
            .flex()
            .items_center()
            .gap(px(6.))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.remote_state.descendants.collapsed = Some(next_collapsed);
                cx.notify();
            }))
            .child(
                icon(
                    if collapsed {
                        "chevron-right"
                    } else {
                        "chevron-down"
                    },
                    11.,
                )
                .text_color(content(0.45)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(content(0.8))
                    .child(format!("{} 个子对话", counts.total)),
            )
            .child(stats)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(content(0.35))
                    .when_some(preview, |d, text| d.child(format!("· {text}"))),
            )
            .when(!tree.unreachable_hosts.is_empty(), |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(tint(AMBER_400, 0.08))
                        .text_size(px(10.))
                        .text_color(rgb(0xf59e0b))
                        .child(format!("{} 台离线", tree.unreachable_hosts.len())),
                )
            })
            .when(counts.archived > 0 && counts.active > 0, |d| {
                let showing = self.remote_state.descendants.show_archived;
                d.child(
                    div()
                        .id("paseo-descendants-archived-toggle")
                        .role(Role::Button)
                        .flex_shrink_0()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(if showing { content(0.1) } else { content(0.04) })
                        .hover(|s| s.bg(content(0.1)))
                        .text_size(px(10.))
                        .text_color(content(0.5))
                        .cursor(CursorStyle::PointingHand)
                        .child(format!("已归档 {}", counts.archived))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.remote_state.descendants.show_archived =
                                !this.remote_state.descendants.show_archived;
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .id("paseo-descendants-refresh")
                    .role(Role::Button)
                    .aria_label("刷新子对话进度")
                    .flex_shrink_0()
                    .size(px(20.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(content(0.4))
                    .hover(|s| s.bg(content(0.08)).text_color(content(0.75)))
                    .cursor(CursorStyle::PointingHand)
                    .child(if loading {
                        crate::session_mark::spinner(
                            "paseo-descendants-spinner",
                            crate::pulse::Rate::Half,
                        )
                        .into_any_element()
                    } else {
                        icon("refresh-cw", 11.).into_any_element()
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.refresh_paseo_descendants(true, cx);
                    })),
            );

        card = card.child(header);

        if collapsed {
            return Some(
                composer_shelf::shelf("paseo-descendants-shelf")
                    .debug_selector(|| "paseo-descendants-shelf".into())
                    .px(inset)
                    .child(card)
                    .into_any_element(),
            );
        }

        let mut rows = Vec::new();
        flatten_visible(
            &tree.children,
            0,
            include_archived,
            &self.remote_state.descendants.collapsed_branches,
            &mut rows,
        );
        // Unless asked for, only what needs a look is listed; the rest folds
        // into one row.
        let show_all = self.remote_state.descendants.show_all;
        let compact = !show_all && !include_archived;
        // The same pick gives both the rows kept and the count folded away.
        let (rows, folded) = if compact {
            compact_rows(rows)
        } else {
            let folded = rows.len() - compact_pick(&rows).len();
            (rows, folded)
        };
        let more_label = more_label(compact, show_all, folded);

        let more_row = more_label.map(|label| {
            div()
                .id("paseo-descendants-more")
                .debug_selector(|| "paseo-descendants-more".into())
                .role(Role::Button)
                .flex_shrink_0()
                .w_full()
                .h(px(26.))
                .px(px(10.))
                .flex()
                .items_center()
                .border_t_1()
                .border_color(content(0.05))
                .text_size(px(11.))
                .text_color(content(0.45))
                .cursor(CursorStyle::PointingHand)
                .hover(|s| s.bg(content(0.05)).text_color(content(0.75)))
                .child(label)
                .on_click(cx.listener(|this, _, _, cx| {
                    let state = &mut this.remote_state.descendants;
                    state.show_all = !state.show_all;
                    cx.notify();
                }))
        });
        let body = div()
            .id("paseo-descendants-list")
            .w_full()
            .min_w_0()
            .max_h(px(220.))
            .overflow_y_scroll()
            .border_t_1()
            .border_color(content(0.06))
            .flex()
            .flex_col()
            .children(rows.into_iter().enumerate().map(|(ix, flat)| {
                let node = flat.node;
                let depth = flat.depth;
                let branch_key = flat.branch_key;
                let target = OpenPaseoAgent {
                    server_id: node.server_id.clone(),
                    host_label: node.host_label.clone(),
                    agent_id: node.agent_id.clone(),
                    cwd: node.cwd.clone(),
                    title: node.title.clone(),
                };
                let dot = status_color(&node.status, node.archived);
                let state_text = status_label(&node.status, node.archived);
                let age = format_relative_age(node.updated_at);
                let show_host = !node.host_label.is_empty()
                    && (node.server_id != root_server || node.is_remote);
                let host_text = short_host_label(&node.host_label);
                let repo_text = node.repo_name.clone();
                let title_text = node.title.clone();
                let summary_text = node.summary.clone();
                let summary_color = match node.summary_kind.as_deref() {
                    Some("permission") => gpui::Hsla::from(rgb(0xf59e0b)),
                    Some("error") => gpui::Hsla::from(rgb(0xf43f5e)),
                    Some("tool") => gpui::Hsla::from(rgb(0x7dd3fc)),
                    _ => content(0.45),
                };
                let title_color = if node.archived {
                    content(0.55)
                } else {
                    content(0.86)
                };

                let mut row_content = div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .when(depth > 0, |d| {
                        d.pl(px(10.)).border_l_1().border_color(content(0.1))
                    })
                    .flex()
                    .flex_col()
                    .gap(px(2.));

                let mut top = div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(6.));

                if flat.visible_children > 0 {
                    let toggle_key = branch_key.clone();
                    top = top.child(
                        div()
                            .id(("paseo-desc-branch", ix))
                            .role(Role::Button)
                            .size(px(16.))
                            .flex_shrink_0()
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(content(0.1)))
                            .cursor(CursorStyle::PointingHand)
                            .child(
                                icon(
                                    if flat.branch_collapsed {
                                        "chevron-right"
                                    } else {
                                        "chevron-down"
                                    },
                                    10.,
                                )
                                .text_color(content(0.48)),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let set = &mut this.remote_state.descendants.collapsed_branches;
                                if !set.remove(&toggle_key) {
                                    set.insert(toggle_key.clone());
                                }
                                cx.notify();
                            })),
                    );
                }

                top = top
                    .child(div().size(px(6.)).rounded_full().flex_shrink_0().bg(dot))
                    .child(
                        div()
                            .min_w_0()
                            .max_w(gpui::relative(0.55))
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(if node.archived {
                                gpui::FontWeight::NORMAL
                            } else {
                                gpui::FontWeight::MEDIUM
                            })
                            .text_color(title_color)
                            .child(title_text),
                    )
                    // The summary shares the title's line; it is what gives way
                    // first when the column is narrow.
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(summary_color)
                            .children(summary_text.filter(|s| !s.trim().is_empty())),
                    )
                    .when(flat.visible_children > 0, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px(px(4.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(content(0.05))
                                .text_size(px(10.))
                                .text_color(content(0.48))
                                .child(format!("{} 子", flat.visible_children)),
                        )
                    })
                    .when(show_host, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(content(0.05))
                                .text_size(px(10.))
                                .text_color(content(0.5))
                                .child(host_text),
                        )
                    })
                    .when(!repo_text.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(10.))
                                .text_color(content(0.38))
                                .child(repo_text),
                        )
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .text_color(dot)
                            .child(state_text),
                    )
                    .when(!age.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(10.))
                                .text_color(content(0.34))
                                .child(age),
                        )
                    });

                row_content = row_content.child(top);

                div()
                    .id(("paseo-desc-row", ix))
                    .debug_selector(move || format!("paseo-desc-row-{ix}"))
                    .role(Role::Button)
                    .flex_shrink_0()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .when(ix > 0, |d| d.border_t_1().border_color(content(0.05)))
                    .pl(px(10. + depth as f32 * 14.))
                    .pr(px(10.))
                    .py(px(6.))
                    .cursor(CursorStyle::PointingHand)
                    .hover(|s| s.bg(content(0.05)))
                    .child(row_content)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(target.clone());
                    }))
            }))
            .children(more_row);

        Some(
            composer_shelf::shelf("paseo-descendants-shelf")
                .debug_selector(|| "paseo-descendants-shelf".into())
                .px(inset)
                .child(card.child(body))
                .into_any_element(),
        )
    }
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
        flatten_visible(&tree.children, 0, false, &HashSet::new(), &mut rows);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (
                rows[0].node.agent_id.as_str(),
                rows[0].depth,
                rows[0].visible_children
            ),
            ("c3", 0, 1)
        );
        assert_eq!((rows[1].node.agent_id.as_str(), rows[1].depth), ("g3a", 1));

        let mut collapsed = HashSet::new();
        collapsed.insert("boe:c3".to_owned());
        rows.clear();
        flatten_visible(&tree.children, 0, true, &collapsed, &mut rows);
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
        flatten_visible(&tree.children, 0, false, &HashSet::new(), &mut rows);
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
        flatten_visible(&tree.children, 0, false, &HashSet::new(), &mut rows);
        let (kept, hidden) = compact_rows(rows);
        let ids: Vec<_> = kept.iter().map(|r| r.node.agent_id.as_str()).collect();
        assert_eq!(ids, ["ask", "failed", "g1", "g2"], "the sidebar's order, flat");
        assert!(
            kept.iter().all(|r| r.depth == 0 && r.visible_children == 0),
            "a child whose parent is folded away is not indented under nothing"
        );
        assert_eq!(hidden, 2, "the third working child and the finished one");
    }

    #[test]
    fn smart_collapse_defaults_and_stepped_deck_insets() {
        let mut state = State::default();
        let archived_only = parse_tree(json!({
            "children": [{ "serverId": "mac", "agentId": "a1", "title": "旧归档任务", "status": "done", "archived": true }],
            "counts": { "total": 1, "active": 0, "running": 0, "attention": 0, "error": 0, "done": 0, "archived": 1 }
        })).unwrap();
        assert!(state.is_collapsed(&archived_only));
        // An archived or finished child is not named on the collapsed bar; a running one is.
        assert_eq!(collapsed_preview(&archived_only), None);

        let running = parse_tree(json!({
            "children": [
                { "serverId": "mac", "agentId": "a1", "title": "已完成", "status": "done", "archived": false },
                { "serverId": "boe", "agentId": "a2", "title": "正在运行", "status": "running", "archived": false }
            ],
            "counts": { "total": 2, "active": 2, "running": 1, "done": 1 }
        })).unwrap();
        assert!(!state.is_collapsed(&running));
        assert_eq!(collapsed_preview(&running).as_deref(), Some("正在运行"));
        let finished = parse_tree(json!({
            "children": [{ "serverId": "mac", "agentId": "a1", "title": "已完成", "status": "done", "archived": false }],
            "counts": { "total": 1, "active": 1, "done": 1 }
        })).unwrap();
        assert_eq!(collapsed_preview(&finished), None);

        state.collapsed = Some(true);
        assert!(state.is_collapsed(&running));
        state.collapsed = Some(false);
        assert!(!state.is_collapsed(&archived_only));

        assert_eq!(deck_inset(0), px(8.));
        assert_eq!(deck_inset(1), px(20.));
        assert_eq!(deck_inset(2), px(28.));
    }
}
