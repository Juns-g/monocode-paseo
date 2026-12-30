//! Only construct and lay out sidebar cards near the viewport.
use super::*;
use gpui::{ListAlignment, ListState, list};
use monocode_core::session_groups::Entry;
use std::cell::{Cell, RefCell};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Row {
    Navigation,
    Monos,
    Pinned,
    Active(usize),
    Folders,
    Group(Entry),
    Gap,
    Heading {
        label: &'static str,
        first: bool,
    },
    Session(i64),
    SplitPair {
        tab: i64,
        first: i64,
        second: i64,
        dir: crate::pane_layout::SplitDir,
    },
    GroupedSession {
        id: i64,
        first: bool,
        last: bool,
    },
    ClassicGroupMember {
        entry: Entry,
        id: i64,
        first: bool,
        last: bool,
    },
    ClassicFolderNew(String),
    ClassicGap(usize),
    Status(crate::paseo_host::StatusBucket, usize),
    SubagentsHeader {
        count: usize,
        open: bool,
        alert: Option<(crate::paseo_host::StatusBucket, usize)>,
    },
    Subagent {
        id: i64,
        first: bool,
        last: bool,
    },
    Empty,
}

fn filtered_paseo_entry(entry: &Entry, excluded: &HashSet<i64>) -> Option<Entry> {
    let mut entry = entry.clone();
    let sessions = match &mut entry {
        Entry::Session(id) => return (!excluded.contains(id)).then_some(entry),
        Entry::Folder { sessions, .. }
        | Entry::Pinned { sessions }
        | Entry::Reminders { sessions, .. } => sessions,
    };
    sessions.retain(|id| !excluded.contains(id));
    (!sessions.is_empty()).then_some(entry)
}

pub(super) fn preview_active_header(count: usize) -> AnyElement {
    section_label("Active conversations").child(count.to_string()).into_any()
}

pub(super) fn preview_subagents_header(count: usize) -> AnyElement {
    section_label("External subagents")
        .child(count.to_string())
        .into_any()
}

pub(super) struct SidebarList {
    pub(super) state: ListState,
    pub(super) rows: Vec<Row>,
    scope: String,
    structure_dirty: Cell<bool>,
    indexed_minute: u64,
    #[cfg(test)]
    structural_rebuilds: usize,
    /// Only anchors constructed for the last viewport, including nested rails.
    visible_anchors: RefCell<Vec<AnchorSlot>>,
    visible_rows: RefCell<Vec<usize>>,
}

impl SidebarList {
    pub(super) fn new(cx: &mut Context<Shell>) -> Self {
        let state =
            ListState::new(0, ListAlignment::Top, px(96.)).with_uniform_item_height(px(33.));
        let owner = cx.weak_entity();
        state.set_scroll_handler(move |_, _, cx| {
            let _ = owner.update(cx, |shell, cx| {
                shell.sidebar_scrolled(cx);
                // Historical rows are retained as cheap IDs, but hit targets
                // only belong to the viewport that was actually laid out.
                shell.sidebar_list.clear_bounds();
                shell.sidebar_frame.update(cx, |_, cx| cx.notify());
            });
        });
        Self {
            state,
            rows: Vec::new(),
            scope: String::new(),
            structure_dirty: Cell::new(true),
            indexed_minute: 0,
            #[cfg(test)]
            structural_rebuilds: 0,
            visible_anchors: RefCell::new(Vec::new()),
            visible_rows: RefCell::new(Vec::new()),
        }
    }

    pub(super) fn invalidate_structure(&self) {
        self.structure_dirty.set(true);
    }

    pub(super) fn remeasure(&self) {
        self.state.remeasure_items(0..self.rows.len());
        self.clear_bounds();
    }

    pub(super) fn track_anchor(&self, anchor: AnchorSlot) {
        self.visible_anchors.borrow_mut().push(anchor);
    }

    fn clear_bounds(&self) {
        for anchor in self.visible_anchors.borrow_mut().drain(..) {
            anchor.set(None);
        }
    }

    fn update(&mut self, scope: String, rows: Vec<Row>) {
        if self.scope != scope {
            self.state.reset_with_uniform_height(rows.len(), px(33.));
            self.scope = scope;
        } else if self.rows != rows {
            // Keep the scroll anchor when sessions are added, regrouped or
            // reordered. Only replace the changed run of list items.
            let prefix = self
                .rows
                .iter()
                .zip(&rows)
                .take_while(|(a, b)| a == b)
                .count();
            let suffix = self.rows[prefix..]
                .iter()
                .rev()
                .zip(rows[prefix..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            self.state.splice(
                prefix..self.rows.len() - suffix,
                rows.len() - prefix - suffix,
            );
        }
        self.rows = rows;
        // Navigation and the Mono overview can change height independently.
        self.state.remeasure_items(0..self.rows.len().min(2));
    }
}

fn age_label(updated_at: u64, now: u64) -> &'static str {
    let today = chrono::DateTime::from_timestamp_millis(now.min(i64::MAX as u64) as i64)
        .map(|t| t.with_timezone(&chrono::Local).date_naive());
    let day = chrono::DateTime::from_timestamp_millis(updated_at.min(i64::MAX as u64) as i64)
        .map(|t| t.with_timezone(&chrono::Local).date_naive());
    match today.zip(day).map(|(today, day)| (today - day).num_days()) {
        Some(days) if days <= 0 => "Today",
        Some(1) => "Yesterday",
        Some(2..=6) => "Last 7 days",
        _ => "Older",
    }
}

// Match sidebar-session-scroll: 40px below, and 28px above scrolled Focused rows.
// Mask only the edge bands so the virtual list never needs a full-pane copy.
fn sidebar_edge_mask(
    state: ListState,
    top_fade: bool,
    #[cfg_attr(target_os = "macos", allow(unused_variables))] inset: bool,
    begin: bool,
) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let offset = state.logical_scroll_top();
            let bottom_height = px(40.).min(bounds.size.height);
            let top_height = if top_fade && (offset.item_ix > 0 || offset.offset_in_item > px(0.)) {
                px(28.).min((bounds.size.height - bottom_height).max(px(0.)))
            } else {
                px(0.)
            };
            for (at_top, height) in [(true, top_height), (false, bottom_height)] {
                if height <= px(0.) {
                    continue;
                }
                let band = gpui::Bounds::new(
                    gpui::point(
                        bounds.left(),
                        if at_top {
                            bounds.top()
                        } else {
                            bounds.bottom() - height
                        },
                    ),
                    gpui::size(bounds.size.width, height),
                );
                #[cfg(target_os = "macos")]
                window.paint_quad(gpui::fill(band, gpui::black()).border_color(
                    gpui_apple::metal_renderer::edge_fade_marker(
                        begin,
                        if at_top {
                            height.as_f32() * window.scale_factor()
                        } else {
                            0.
                        },
                        if at_top {
                            0.
                        } else {
                            height.as_f32() * window.scale_factor()
                        },
                    ),
                ));
                #[cfg(not(target_os = "macos"))]
                if !begin {
                    let background = if inset {
                        shell_fill().blend(inset_chrome_wash())
                    } else {
                        shell_fill()
                    };
                    // Without a mask the fade paints the background over the
                    // rows. Over Windows' glass that becomes an opaque band,
                    // so a translucent background keeps the list's hard edge.
                    if cfg!(target_os = "windows") && background.a < 1. {
                        continue;
                    }
                    for y in 0..height.as_f32().ceil() as usize {
                        let mut color = background;
                        color.a = (1. - (y as f32 + 0.5) / height.as_f32()).clamp(0., 1.);
                        let y = if at_top {
                            band.top() + px(y as f32)
                        } else {
                            band.bottom() - px(y as f32 + 1.)
                        };
                        window.paint_quad(gpui::fill(
                            gpui::Bounds::new(
                                gpui::point(band.left(), y),
                                gpui::size(band.size.width, px(1.)),
                            ),
                            color,
                        ));
                    }
                }
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

impl Shell {
    /// Session membership/order changes independently of scroll position and
    /// hover state. Keep the expensive project index until a data notification
    /// invalidates it; individual cards still read live metadata each render.
    pub(super) fn refresh_sidebar_structure(&mut self, cx: &mut Context<Self>) {
        // A project that was not listed at startup still shows its saved folders.
        self.ensure_project_groups();
        if self.rails.paseo_folded_query.as_ref().is_some_and(|query| query != &self.query) {
            self.rails.paseo_folded_query = None;
        }
        let scope = self.sidebar_scope();
        let minute = monocode_core::time::now_ms() / 60_000;
        if self.sidebar_list.structure_dirty.replace(false)
            || self.sidebar_list.scope != scope
            || self.sidebar_list.indexed_minute != minute
        {
            // Date/time expiry refreshes membership without resetting the
            // project scope or scroll anchor.
            self.sidebar_list.indexed_minute = minute;
            #[cfg(test)]
            {
                self.sidebar_list.structural_rebuilds += 1;
            }
            let ids = self.sidebar_session_ids(cx);
            self.sync_rails(&ids, cx);
            let entries = self.session_entries(&ids, cx);
            // Children another project's sessions hang under keep their anchors too.
            let rows: Vec<i64> = ids
                .iter()
                .chain(self.rails.started.values().flatten())
                .copied()
                .collect();
            let listed: HashSet<_> = rows.iter().copied().collect();
            self.session_row_bounds.retain(|id, _| listed.contains(id));
            for id in rows {
                self.session_row_bounds.entry(id).or_default();
            }
            let folders: HashSet<_> = entries
                .iter()
                .filter_map(|entry| match entry {
                    Entry::Folder { id, .. } => Some(id.clone()),
                    _ => None,
                })
                .collect();
            self.folder_bounds.retain(|id, _| folders.contains(id));
            for id in folders {
                self.folder_bounds.entry(id).or_default();
            }
            self.prepare_sidebar_list(&entries, cx);
        }
        self.sync_sidebar_list_visibility();
        self.sidebar_list.clear_bounds();
    }

    pub(super) fn sidebar_scope(&self) -> String {
        let mut projects = self.sidebar_scope_projects_for(&self.workspace.project);
        let worktree = if projects.len() > 1 {
            self.worktree_focus
                .get(&self.workspace.project)
                .map_or("", |focus| focus.path.as_str())
        } else {
            self.working_copy()
        };
        projects.sort();
        format!(
            "{}\0{}\0{}\0{}\0{:?}\0{}\0{}\0{}\0{:?}\0{:?}\0{:?}\0{}",
            projects.join("\x1f"),
            self.sidebar_aggregate_hosts_enabled(),
            worktree,
            self.query,
            self.workspace.session_filters,
            self.workspace.preferences.show_archived,
            self.workspace.boxy_layout(),
            self.workspace.classic_layout,
            self.workspace.preferences.extra.get("paseo_group"),
            self.workspace.preferences.extra.get("paseo_sort"),
            self.workspace.split_sidebar_style,
            self.sidebar_split_stacked(),
        )
    }

    pub(super) fn sidebar_split_stacked(&self) -> bool {
        use crate::workspace::SplitSidebarStyle;
        match self.workspace.split_sidebar_style {
            SplitSidebarStyle::SideBySide => false,
            SplitSidebarStyle::Stacked => true,
            SplitSidebarStyle::Auto => self.workspace.sidebar_width < 232.,
        }
    }

    /// Fold active 2-pane conversation splits into a single Ardia-style unified
    /// `Row::SplitPair` entry at the higher-priority half's slot, removing the
    /// duplicate partner row and keeping `Row::Status` counts accurate.
    fn fold_sidebar_split_pairs(&self, mut rows: Vec<Row>) -> Vec<Row> {
        let pairs: Vec<_> = self
            .workspace
            .conversation_split_pairs()
            .into_iter()
            .filter(|&(_, first, second, _)| {
                self.session_summaries.contains_key(&first)
                    && self.session_summaries.contains_key(&second)
            })
            .collect();
        if pairs.is_empty() {
            return rows;
        }
        let mut to_remove = HashSet::new();
        let mut replacements: HashMap<i64, Row> = HashMap::new();
        for (tab, first, second, dir) in pairs {
            let pos_first = rows.iter().position(|r| matches!(r, Row::Session(id) if *id == first));
            let pos_second = rows.iter().position(|r| matches!(r, Row::Session(id) if *id == second));
            let anchor = match (pos_first, pos_second) {
                (Some(a), Some(b)) => {
                    if a <= b {
                        to_remove.insert(second);
                        first
                    } else {
                        to_remove.insert(first);
                        second
                    }
                }
                (Some(_), None) => first,
                (None, Some(_)) => second,
                (None, None) => continue,
            };
            replacements.insert(
                anchor,
                Row::SplitPair {
                    tab,
                    first,
                    second,
                    dir,
                },
            );
        }
        if replacements.is_empty() {
            return rows;
        }
        rows.retain(|row| !matches!(row, Row::Session(id) if to_remove.contains(id)));
        for row in &mut rows {
            if let Row::Session(id) = row
                && let Some(split_row) = replacements.remove(id)
            {
                *row = split_row;
            }
        }
        // Recount status headers whose expanded members lost a folded partner row,
        // and drop any non-collapsed status section that became empty.
        let mut cleaned = Vec::with_capacity(rows.len());
        let mut i = 0;
        while i < rows.len() {
            if let Row::Status(bucket, orig_count) = rows[i] {
                let collapsed = self.paseo_group_collapsed(Some(bucket));
                if collapsed {
                    cleaned.push(Row::Status(bucket, orig_count));
                    i += 1;
                    continue;
                }
                let start = i + 1;
                let mut end = start;
                while end < rows.len()
                    && matches!(rows[end], Row::Session(_) | Row::SplitPair { .. })
                {
                    end += 1;
                }
                let member_count = end - start;
                if member_count > 0 {
                    cleaned.push(Row::Status(bucket, member_count));
                    cleaned.extend(rows[start..end].iter().cloned());
                }
                i = end;
            } else {
                cleaned.push(rows[i].clone());
                i += 1;
            }
        }
        cleaned
    }

    pub(super) fn prepare_sidebar_list(&mut self, entries: &[Entry], cx: &App) {
        let ids = self.sidebar_session_ids(cx);
        let rows = self.build_sidebar_rows_for(
            &self.workspace.project,
            &ids,
            entries,
            &self.rails.children,
            cx,
        );
        self.sidebar_list.update(self.sidebar_scope(), rows);
    }

    /// Pure sidebar row planner shared by both the live virtualized sidebar and
    /// the adjacent-project carousel preview so both render identical structure.
    pub(super) fn build_sidebar_rows_for(
        &self,
        project: &str,
        all_ids: &[i64],
        entries: &[Entry],
        children: &HashSet<i64>,
        cx: &App,
    ) -> Vec<Row> {
        use crate::paseo_host::StatusBucket;
        let groups = self.project_groups_for(project);
        let paseo = crate::paseo_host::project_ui(&self.workspace.preferences);
        let by_status = paseo && self.paseo_group_by_status();
        let mut active = Vec::new();
        let mut status_ids = Vec::new();
        let mut orphan_subagents = Vec::new();
        let filtered;
        let entries = if paseo {
            let main_only = self.paseo_main_only();
            let grouped_ids: HashSet<i64> = entries
                .iter()
                .flat_map(|entry| match entry {
                    Entry::Folder { sessions, .. }
                    | Entry::Pinned { sessions }
                    | Entry::Reminders { sessions, .. } => sessions.as_slice(),
                    Entry::Session(_) => &[],
                })
                .copied()
                .collect();
            let mut excluded = children.clone();
            for &id in all_ids {
                if excluded.contains(&id) {
                    continue;
                }
                if self.paseo_is_subagent(id) {
                    if main_only {
                        excluded.insert(id);
                    } else if !grouped_ids.contains(&id) {
                        orphan_subagents.push(id);
                        excluded.insert(id);
                    }
                } else if !by_status && self.paseo_active_first() {
                    let bucket = self.sidebar_status_bucket(id, cx);
                    if matches!(bucket, StatusBucket::NeedsInput | StatusBucket::Failed | StatusBucket::Working) {
                        active.push((bucket, id));
                        excluded.insert(id);
                    }
                }
            }
            active.sort_by_key(|&(bucket, _)| bucket);
            let created_sort = self
                .workspace
                .preferences
                .extra
                .get("paseo_sort")
                .and_then(|v| v.as_str())
                == Some("created");
            orphan_subagents.sort_by(|a, b| {
                let rank = |id: &i64| match self.sidebar_status_bucket(*id, cx) {
                    StatusBucket::NeedsInput => 0u8,
                    StatusBucket::Failed => 1,
                    StatusBucket::Working => 2,
                    StatusBucket::Attention | StatusBucket::Done => 3,
                };
                let stamp = |id: &i64| {
                    if created_sort {
                        self.remote_details
                            .get(id)
                            .and_then(|v| v["createdAt"].as_u64())
                            .unwrap_or(0)
                    } else {
                        self.remote_details
                            .get(id)
                            .and_then(|v| v["enteredAt"].as_u64())
                            .unwrap_or(self.session_metadata(*id, cx).summary.updated_at)
                    }
                };
                rank(a)
                    .cmp(&rank(b))
                    .then_with(|| stamp(b).cmp(&stamp(a)))
                    .then_with(|| {
                        self.session_metadata(*a, cx)
                            .summary
                            .title
                            .cmp(&self.session_metadata(*b, cx).summary.title)
                    })
            });
            if by_status {
                status_ids.extend(all_ids.iter().copied().filter(|id| !excluded.contains(id)));
            }
            filtered = entries
                .iter()
                .filter_map(|entry| filtered_paseo_entry(entry, &excluded))
                .collect::<Vec<_>>();
            filtered.as_slice()
        } else {
            entries
        };
        let orphan_alert = if orphan_subagents.is_empty() {
            None
        } else {
            let summary = self.child_rail_summary(&orphan_subagents, cx);
            let top = summary.highest_priority();
            matches!(
                top,
                StatusBucket::NeedsInput | StatusBucket::Failed | StatusBucket::Working
            )
            .then(|| (top, summary.top_count()))
        };
        let has_main = !active.is_empty() || !entries.is_empty();
        let subagents_open = !self.paseo_subagents_collapsed_for(has_main);
        let append_subagents = |rows: &mut Vec<Row>, gap: Option<Row>| {
            if orphan_subagents.is_empty() {
                return;
            }
            if let Some(gap) = gap {
                rows.push(gap);
            }
            rows.push(Row::SubagentsHeader {
                count: orphan_subagents.len(),
                open: subagents_open,
                alert: orphan_alert,
            });
            if subagents_open {
                let len = orphan_subagents.len();
                rows.extend(orphan_subagents.iter().enumerate().map(|(ix, id)| Row::Subagent {
                    id: *id,
                    first: ix == 0,
                    last: ix + 1 == len,
                }));
            }
        };
        if by_status {
            let mut rows = vec![Row::Navigation];
            let mut ids = status_ids;
            let empty = ids.is_empty() && orphan_subagents.is_empty();
            if let Some(entry @ Entry::Pinned { sessions }) = entries
                .iter()
                .find(|entry| matches!(entry, Entry::Pinned { .. }))
            {
                rows.push(if self.workspace.classic_layout {
                    Row::Group(entry.clone())
                } else {
                    Row::Pinned
                });
                if !groups.pinned_collapsed || self.sidebar_search_reveals_groups() {
                    rows.extend(sessions.iter().copied().map(Row::Session));
                }
                rows.push(Row::Gap);
                ids.retain(|id| !sessions.contains(id));
            }
            // Folders follow Pinned; their members leave the status buckets.
            let mut folders = false;
            for entry in entries {
                let Entry::Folder { id, sessions } = entry else {
                    continue;
                };
                let collapsed = groups.folder(id).is_some_and(|g| g.collapsed);
                if !self.workspace.classic_layout && !folders {
                    rows.push(Row::Folders);
                }
                folders = true;
                rows.push(Row::Group(entry.clone()));
                if !collapsed || self.sidebar_search_reveals_groups() {
                    rows.extend(sessions.iter().enumerate().map(|(ix, id)| {
                        if self.workspace.classic_layout {
                            Row::ClassicGroupMember {
                                entry: entry.clone(),
                                id: *id,
                                first: ix == 0,
                                last: ix + 1 == sessions.len(),
                            }
                        } else {
                            Row::GroupedSession {
                                id: *id,
                                first: ix == 0,
                                last: ix + 1 == sessions.len(),
                            }
                        }
                    }));
                    if self.workspace.classic_layout {
                        rows.push(Row::ClassicFolderNew(id.clone()));
                    }
                }
                rows.push(if self.workspace.classic_layout {
                    Row::ClassicGap(6)
                } else {
                    Row::Gap
                });
                ids.retain(|member| !sessions.contains(member));
            }
            let created = self
                .workspace
                .preferences
                .extra
                .get("paseo_sort")
                .and_then(|v| v.as_str())
                == Some("created");
            ids.sort_by(|a, b| {
                let key = |id: &i64| {
                    self.remote_details
                        .get(id)
                        .and_then(|v| v[if created { "createdAt" } else { "enteredAt" }].as_u64())
                        .unwrap_or(self.session_metadata(*id, cx).summary.updated_at)
                };
                key(b).cmp(&key(a)).then_with(|| {
                    self.session_metadata(*a, cx)
                        .summary
                        .title
                        .cmp(&self.session_metadata(*b, cx).summary.title)
                })
            });
            for bucket in StatusBucket::ALL {
                let members: Vec<_> = ids
                    .iter()
                    .copied()
                    .filter(|id| self.sidebar_status_bucket(*id, cx) == bucket)
                    .collect();
                if members.is_empty() {
                    continue;
                }
                rows.push(Row::Status(bucket, members.len()));
                if !self.paseo_group_collapsed(Some(bucket)) {
                    rows.extend(members.into_iter().map(Row::Session));
                }
            }
            if empty {
                rows.push(Row::Heading {
                    label: "Status",
                    first: true,
                });
                rows.push(Row::Empty);
            }
            let gap = (rows.len() > 1).then_some(Row::Gap);
            append_subagents(&mut rows, gap);
            return self.fold_sidebar_split_pairs(rows);
        }
        let mut top = Vec::new();
        if !active.is_empty() {
            top.push(Row::Active(active.len()));
            if !self.paseo_group_collapsed(None) {
                top.extend(active.into_iter().map(|(_, id)| Row::Session(id)));
            }
            top.push(Row::Gap);
        }
        if self.workspace.classic_layout {
            let mut rows = self.build_classic_sidebar_rows_for(&groups, entries, children);
            if !orphan_subagents.is_empty() && matches!(rows.get(rows.len().saturating_sub(2)), Some(Row::Empty)) {
                rows.remove(rows.len() - 2);
            }
            let trailing_gap = rows.pop();
            let has_items = rows.len() > 1;
            append_subagents(&mut rows, has_items.then_some(Row::ClassicGap(6)));
            if let Some(gap) = trailing_gap {
                rows.push(gap);
            }
            rows.splice(1..1, top);
            return rows;
        }
        let now = monocode_core::time::now_ms();
        let mut rows = vec![Row::Navigation, Row::Monos];
        let has_active = !top.is_empty();
        rows.extend(top);
        let mut folders = false;
        for entry in entries {
            let (members, collapsed) = match entry {
                Entry::Pinned { sessions } => {
                    // Pins sit between the folders and the dated sessions,
                    // as ordinary cards under a plain label.
                    if folders {
                        rows.push(Row::Gap);
                        folders = false;
                    }
                    rows.push(Row::Pinned);
                    if !paseo || !groups.pinned_collapsed || self.sidebar_search_reveals_groups() {
                        rows.extend(
                            sessions
                                .iter()
                                .filter(|id| !children.contains(id))
                                .map(|id| Row::Session(*id)),
                        );
                    }
                    rows.push(Row::Gap);
                    continue;
                }
                Entry::Reminders {
                    sessions,
                    collapsed,
                } => (sessions, *collapsed),
                Entry::Folder { id, sessions } => {
                    (sessions, groups.folder(id).is_some_and(|g| g.collapsed))
                }
                Entry::Session(_) => continue,
            };
            if !folders {
                rows.push(Row::Folders);
                folders = true;
            }
            rows.push(Row::Group(entry.clone()));
            if !collapsed || self.sidebar_search_reveals_groups() {
                let members: Vec<_> = members
                    .iter()
                    .copied()
                    .filter(|id| !children.contains(id))
                    .collect();
                rows.extend(
                    members
                        .iter()
                        .enumerate()
                        .map(|(ix, id)| Row::GroupedSession {
                            id: *id,
                            first: ix == 0,
                            last: ix + 1 == members.len(),
                        }),
                );
            }
        }
        if folders {
            rows.push(Row::Gap);
        }
        let mut previous = None;
        let mut first = true;
        for entry in entries {
            let Entry::Session(id) = entry else {
                continue;
            };
            if children.contains(id) {
                continue;
            }
            let created = crate::paseo_host::project_ui(&self.workspace.preferences)
                && self
                    .workspace
                    .preferences
                    .extra
                    .get("paseo_sort")
                    .and_then(|v| v.as_str())
                    == Some("created");
            let at = if created {
                self.remote_details
                    .get(id)
                    .and_then(|v| v["createdAt"].as_u64())
                    .unwrap_or(0)
            } else {
                self.session_metadata(*id, cx).summary.updated_at
            };
            let label = age_label(at, now);
            if previous != Some(label) {
                rows.push(Row::Heading { label, first });
                previous = Some(label);
                first = false;
            }
            rows.push(Row::Session(*id));
        }
        if first && orphan_subagents.is_empty() && (!entries.is_empty() || !has_active) {
            rows.push(Row::Heading {
                label: "Sessions",
                first: true,
            });
            if entries.is_empty() && !has_active {
                rows.push(Row::Empty);
            }
        }
        let gap = (rows.len() > 2).then_some(Row::Gap);
        append_subagents(&mut rows, gap);
        self.fold_sidebar_split_pairs(rows)
    }

    fn build_classic_sidebar_rows_for(
        &self,
        groups: &monocode_core::session_groups::Groups,
        entries: &[Entry],
        children: &HashSet<i64>,
    ) -> Vec<Row> {
        // Original Sidebar.tsx: the list has p-1.5, gap-0.5 and pb-10.
        // Its project navigation and Mono roster belong to the first rail.
        let mut rows = vec![Row::ClassicGap(6)];
        for (ix, entry) in entries.iter().enumerate() {
            if ix > 0 {
                rows.push(Row::ClassicGap(2));
            }
            let (members, collapsed) = match entry {
                Entry::Session(id) => {
                    if !children.contains(id) {
                        rows.push(Row::Session(*id));
                    }
                    continue;
                }
                Entry::Pinned { sessions } => (sessions, groups.pinned_collapsed),
                Entry::Reminders {
                    sessions,
                    collapsed,
                } => (sessions, *collapsed),
                Entry::Folder { id, sessions } => (
                    sessions,
                    groups.folder(id).is_some_and(|folder| folder.collapsed),
                ),
            };
            rows.push(Row::Group(entry.clone()));
            let expanded = !collapsed || self.sidebar_search_reveals_groups();
            if expanded {
                let members: Vec<_> = members
                    .iter()
                    .copied()
                    .filter(|id| !children.contains(id))
                    .collect();
                rows.extend(
                    members
                        .iter()
                        .enumerate()
                        .map(|(ix, id)| Row::ClassicGroupMember {
                            entry: entry.clone(),
                            id: *id,
                            first: ix == 0,
                            last: ix + 1 == members.len(),
                        }),
                );
                if let Entry::Folder { id, .. } = entry {
                    rows.push(Row::ClassicFolderNew(id.clone()));
                }
            }
            if expanded || matches!(entries.get(ix + 1), Some(Entry::Session(_))) {
                rows.push(Row::ClassicGap(6));
            }
        }
        if entries.is_empty() {
            rows.push(Row::Empty);
        }
        rows.push(Row::ClassicGap(40));
        rows
    }

    fn sync_sidebar_list_visibility(&mut self) {
        // Open rails have variable height. Remeasure only materialized rows,
        // rather than scanning every session in the project every frame.
        for ix in self.sidebar_list.visible_rows.borrow_mut().drain(..) {
            match self.sidebar_list.rows.get(ix) {
                Some(Row::SplitPair { .. }) => {
                    self.sidebar_list.state.remeasure_items(ix..ix + 1);
                }
                Some(
                    Row::Session(id)
                    | Row::GroupedSession { id, .. }
                    | Row::Subagent { id, .. }
                    | Row::ClassicGroupMember { id, .. },
                ) if self.rails.started.contains_key(id)
                    || self.orchestration_summaries.contains_key(id) =>
                {
                    self.sidebar_list.state.remeasure_items(ix..ix + 1);
                }
                _ => {}
            }
        }
    }

    pub(super) fn virtual_sidebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("sidebar-scroll")
            .debug_selector(|| "sidebar-sessions".into())
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .on_scroll_wheel(cx.listener(|this, _, _, cx| this.sidebar_scrolled(cx)))
            .child(sidebar_edge_mask(
                self.sidebar_list.state.clone(),
                !self.workspace.classic_layout,
                !self.workspace.boxy_layout(),
                true,
            ))
            .child(
                list(
                    self.sidebar_list.state.clone(),
                    cx.processor(|this, ix, _, cx| this.sidebar_list_row(ix, cx)),
                )
                .size_full(),
            )
            .child(sidebar_edge_mask(
                self.sidebar_list.state.clone(),
                !self.workspace.classic_layout,
                !self.workspace.boxy_layout(),
                false,
            ))
            .into_any()
    }

    fn sidebar_list_row(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.sidebar_list.rows.get(ix).cloned() else {
            return div().into_any();
        };
        self.sidebar_list.visible_rows.borrow_mut().push(ix);
        let paseo = crate::paseo_host::project_ui(&self.workspace.preferences);
        let group_header = |row: &Row| {
            matches!(
                row,
                Row::Active(_)
                    | Row::Pinned
                    | Row::Group(_)
                    | Row::Status(..)
                    | Row::SubagentsHeader { .. }
                    | Row::Heading { .. }
            )
        };
        let group_actions = paseo
            && group_header(&row)
            && self.sidebar_list.rows.iter().position(group_header) == Some(ix);
        let content = match row {
            Row::Navigation => return self.sidebar_navigation(cx),
            Row::Monos => {
                return self
                    .monos
                    .clone()
                    .map(|monos| {
                        monos.update(cx, |monos, cx| {
                            monos.rail(Some(self.workspace.project.clone()), cx)
                        })
                    })
                    .unwrap_or_else(|| div().into_any());
            }
            Row::Pinned if paseo => {
                let open = !self.project_groups().pinned_collapsed;
                section_label("Pinned")
                    .id("paseo-pinned-group")
                    .role(Role::Button)
                    .aria_expanded(open)
                    .cursor_pointer()
                    .child(icon(if open { "chevron-down" } else { "chevron-right" }, 12.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_groups(cx, |groups| groups.pinned_collapsed = open);
                        this.prune_hidden_selection(cx);
                    }))
                    .into_any()
            }
            Row::Pinned => section_label("Pinned").into_any(),
            Row::Active(count) => self.paseo_bucket_header(None, count, cx),
            Row::Folders => section_label("Folders").into_any(),
            Row::Group(entry) => {
                if let Entry::Folder { id, .. } = &entry
                    && let Some(anchor) = self.folder_bounds.get(id)
                {
                    self.sidebar_list.track_anchor(anchor.clone());
                }
                self.sidebar_group_header(&entry, cx)
            }
            Row::Gap => return div().h(px(12.)).into_any(),
            Row::Heading { label, first } => section_label(label)
                .when(!first, |d| d.mt_3())
                .when(first && !paseo, |d| d.child(self.sidebar_filter_button(cx)))
                .into_any(),
            Row::Session(id) => self.session_card(id, cx),
            Row::SplitPair {
                tab,
                first,
                second,
                dir,
            } => self.sidebar_split_pair_card(tab, first, second, dir, cx),
            Row::GroupedSession { id, first, last } => {
                return div()
                    .px_2()
                    .child(
                        div()
                            .ml(px(10.))
                            .when(first, |d| d.pt_1())
                            .child(rails::step(last, self.nested_session_card(id, cx))),
                    )
                    .into_any();
            }
            Row::ClassicGroupMember {
                entry,
                id,
                first,
                last,
            } => {
                return div()
                    .px(px(6.))
                    .child(self.classic_group_member(&entry, id, first, last, cx))
                    .into_any();
            }
            Row::ClassicFolderNew(id) => {
                return div()
                    .px(px(6.))
                    .child(self.classic_folder_new_session(&id, cx))
                    .into_any();
            }
            Row::ClassicGap(height) => return div().h(px(height as f32)).into_any(),
            Row::Status(bucket, count) => self.paseo_bucket_header(Some(bucket), count, cx),
            Row::SubagentsHeader { count, open, alert } => {
                self.paseo_subagents_header(count, open, alert, cx)
            }
            Row::Subagent { id, first, last } => {
                let classic = self.workspace.classic_layout;
                return div()
                    .when(classic, |d| d.px(px(6.)))
                    .when(!classic, |d| d.px_2())
                    .child(
                        div()
                            .ml(px(10.))
                            .when(first, |d| d.pt_1())
                            .child(rails::step(last, self.paseo_orphan_subagent_entry(id, cx))),
                    )
                    .into_any();
            }
            Row::Empty => div()
                .px_2()
                .py_2()
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .child(if self.query.is_empty() {
                    "No sessions yet"
                } else {
                    "No matching sessions"
                })
                .into_any(),
        };
        let content = if group_actions {
            div()
                .flex()
                .items_center()
                .child(div().flex_1().min_w_0().child(content))
                .child(self.paseo_group_actions(cx))
                .when(!self.workspace.classic_layout, |d| d.child(self.sidebar_filter_button(cx)))
                .into_any()
        } else {
            content
        };
        div()
            .when(self.workspace.classic_layout, |d| d.px(px(6.)))
            .when(!self.workspace.classic_layout, |d| d.px_2().pb_px())
            .child(content)
            .into_any()
    }

    fn paseo_bucket_header(
        &self,
        bucket: Option<crate::paseo_host::StatusBucket>,
        count: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let label = bucket.map_or("Active conversations", |b| b.label());
        let open = !self.paseo_group_collapsed(bucket);
        div()
            .id(bucket.map_or_else(
                || gpui::ElementId::from("paseo-active-group"),
                |bucket| gpui::ElementId::from(("paseo-status-group", bucket as usize)),
            ))
            .role(Role::Button)
            .aria_expanded(open)
            .cursor_pointer()
            .h(px(28.))
            .px_2()
            .flex()
            .items_center()
            .text_size(px(12.))
            .text_color(content(0.5))
            .child(div().flex_1().child(format!("{} · {count}", crate::i18n::t(label))))
            .child(icon(if open { "chevron-down" } else { "chevron-right" }, 12.))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_paseo_group_collapsed(bucket, open);
                this.refresh_paseo_session_visibility(cx);
            }))
            .into_any()
    }

    fn paseo_subagents_header(
        &self,
        count: usize,
        open: bool,
        alert: Option<(crate::paseo_host::StatusBucket, usize)>,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .id("paseo-subagents-group")
            .debug_selector(|| "paseo-subagents-group".into())
            .role(Role::Button)
            .aria_expanded(open)
            .cursor_pointer()
            .h(px(28.))
            .px_2()
            .flex()
            .items_center()
            .gap_1p5()
            .text_size(px(12.))
            .text_color(content(0.5))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!("{} · {count}", crate::i18n::t("External subagents"))),
            )
            .when(!open, |d| {
                d.when_some(alert, |d, (bucket, top_count)| {
                    let color = rails::status_bucket_color(bucket);
                    d.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(10.5))
                            .text_color(color)
                            .child(div().size(px(6.)).rounded_full().bg(color))
                            .child(format!("{top_count} {}", crate::i18n::t(bucket.label()))),
                    )
                })
            })
            .child(icon(if open { "chevron-down" } else { "chevron-right" }, 12.))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_paseo_subagents_collapsed(open);
                this.refresh_paseo_session_visibility(cx);
            }))
            .into_any_element()
    }

    fn paseo_group_actions(&self, cx: &Context<Self>) -> impl IntoElement {
        div().flex().items_center().children(
            [
                (true, "sidebar-collapse-all", "Collapse all", "fold-vertical"),
                (false, "sidebar-expand-all", "Expand all", "unfold-vertical"),
            ]
            .into_iter()
            .map(|(collapsed, id, label, glyph)| {
                crate::right_panel::icon_action(id, crate::i18n::t(label), glyph, true)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_paseo_sidebar_collapsed(collapsed, cx);
                    }))
            }),
        )
    }

    fn split_half_status_dot(&self, id: i64, cx: &App) -> Option<AnyElement> {
        use crate::paseo_host::StatusBucket;
        let bucket = self.sidebar_status_bucket(id, cx);
        if bucket == StatusBucket::Done {
            return None;
        }
        let color = rails::status_bucket_color(bucket);
        Some(
            div()
                .size(px(5.5))
                .flex_shrink_0()
                .rounded_full()
                .bg(color)
                .into_any_element(),
        )
    }

    /// Ardia-style unified 2-pane split item in the sidebar: renders compact side-by-side
    /// pills by default and switches to a stacked vertical grouped card on narrow sidebars
    /// or when the user chooses Stacked mode.
    fn sidebar_split_pair_card(
        &self,
        tab: i64,
        first: i64,
        second: i64,
        dir: crate::pane_layout::SplitDir,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stacked = self.sidebar_split_stacked();
        let active_pane = (!self.mono_active(cx) && !self.app_view_open())
            .then_some(self.workspace.active)
            .flatten();
        let tab_active = self.workspace.active_tab() == Some(tab)
            && !self.mono_active(cx)
            && !self.app_view_open();
        let card_group = SharedString::from(format!("sidebar-split-card-{tab}"));
        let flip_glyph = match dir {
            crate::pane_layout::SplitDir::Right => "split-flip",
            crate::pane_layout::SplitDir::Down => "split-flip-v",
        };
        let orient_glyph = match dir {
            crate::pane_layout::SplitDir::Right => "split-right",
            crate::pane_layout::SplitDir::Down => "split-down",
        };
        let border_col = if tab_active {
            accent_color().opacity(0.34)
        } else {
            content(0.11)
        };
        let card_bg = content(if tab_active { 0.06 } else { 0.03 });

        let build_half = |half_id: i64, is_stacked: bool| {
            let anchor = self
                .session_row_bounds
                .get(&half_id)
                .cloned()
                .unwrap_or_default();
            self.sidebar_list.track_anchor(anchor.clone());
            let meta = self.session_metadata(half_id, cx);
            let title = meta.display_title();
            let provider = meta.summary.provider.clone();
            let focused = active_pane == Some(half_id);
            let selected = self.selected_sessions.contains(&half_id);
            let dot = self.split_half_status_dot(half_id, cx);
            let row_bg = if focused || selected {
                content(0.11)
            } else {
                gpui::transparent_black()
            };
            div()
                .id(("sidebar-split-half", half_id as usize))
                .debug_selector(move || format!("sidebar-split-half-{half_id}"))
                .relative()
                .cursor_pointer()
                .when(!is_stacked, |d| d.flex_1().h_full().px(px(6.)).gap(px(4.)))
                .when(is_stacked, |d| d.w_full().h(px(26.)).px(px(7.)).gap(px(6.)))
                .min_w_0()
                .flex()
                .items_center()
                .bg(row_bg)
                .hover(|s| s.bg(content(0.08)))
                .child(provider_icon(&provider, if is_stacked { 13. } else { 12. }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(if is_stacked { 12. } else { 11.5 }))
                        .font_weight(if focused {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(content(if focused { 0.96 } else { 0.78 }))
                        .child(title),
                )
                .children(dot)
                .child(anchor.probe())
                .on_hover(cx.listener(move |this, hovered, window, cx| {
                    this.hover_session(half_id, anchor.clone(), *hovered, false, window, cx);
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open(half_id, window, cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.context_selection = true;
                        this.selected_sessions.clear();
                        this.selected_sessions.insert(half_id);
                        this.open_menu(
                            MenuTarget::Session(half_id),
                            Anchor::Point(event.position),
                            window,
                            cx,
                        );
                    }),
                )
        };

        let card = if stacked {
            let orient_label = match dir {
                crate::pane_layout::SplitDir::Right => crate::i18n::t("Side by side"),
                crate::pane_layout::SplitDir::Down => crate::i18n::t("Top & bottom"),
            };
            div()
                .id(("sidebar-split-pair", tab as usize))
                .debug_selector(move || format!("sidebar-split-pair-{tab}"))
                .group(card_group.clone())
                .w_full()
                .my(px(2.))
                .rounded_md()
                .border_1()
                .border_color(border_col)
                .bg(card_bg)
                .overflow_hidden()
                .flex()
                .child(
                    div()
                        .w(px(2.5))
                        .flex_shrink_0()
                        .bg(if tab_active {
                            accent_color().opacity(0.75)
                        } else {
                            content(0.18)
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(px(20.))
                                .px(px(6.))
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .border_b_1()
                                .border_color(content(0.06))
                                .child(icon(orient_glyph, 10.).text_color(content(0.45)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(10.))
                                        .text_color(content(0.45))
                                        .child(orient_label),
                                )
                                .child(
                                    div()
                                        .id(("sidebar-split-flip", tab as usize))
                                        .debug_selector(move || format!("sidebar-split-flip-{tab}"))
                                        .role(Role::Button)
                                        .aria_label(crate::i18n::t("Flip split panes"))
                                        .size(px(16.))
                                        .rounded(px(4.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(content(0.12)))
                                        .child(icon(flip_glyph, 10.).text_color(content(0.55)))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.flip_split_tab(tab, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .id(("sidebar-split-separate", tab as usize))
                                        .debug_selector(move || {
                                            format!("sidebar-split-separate-{tab}")
                                        })
                                        .role(Role::Button)
                                        .aria_label(crate::i18n::t("Separate split"))
                                        .size(px(16.))
                                        .rounded(px(4.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(content(0.12)))
                                        .child(icon("split-separate", 10.).text_color(content(0.55)))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.separate_split_tab(tab, window, cx);
                                        })),
                                ),
                        )
                        .child(build_half(first, true))
                        .child(div().h(px(1.)).w_full().bg(content(0.06)))
                        .child(build_half(second, true)),
                )
                .into_any_element()
        } else {
            div()
                .id(("sidebar-split-pair", tab as usize))
                .debug_selector(move || format!("sidebar-split-pair-{tab}"))
                .group(card_group.clone())
                .relative()
                .w_full()
                .h(px(34.))
                .my(px(1.))
                .rounded_md()
                .border_1()
                .border_color(border_col)
                .bg(card_bg)
                .overflow_hidden()
                .flex()
                .items_center()
                .child(build_half(first, false))
                .child(
                    div()
                        .w(px(1.))
                        .h(px(18.))
                        .flex_shrink_0()
                        .bg(if tab_active {
                            accent_color().opacity(0.36)
                        } else {
                            content(0.14)
                        }),
                )
                .child(build_half(second, false))
                .child(
                    div()
                        .id(("sidebar-split-separate", tab as usize))
                        .debug_selector(move || format!("sidebar-split-separate-{tab}"))
                        .role(Role::Button)
                        .aria_label(crate::i18n::t("Separate split"))
                        .size(px(18.))
                        .mr(px(3.))
                        .flex_shrink_0()
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .opacity(0.)
                        .group_hover(card_group, |s| s.opacity(1.))
                        .hover(|s| s.bg(content(0.14)))
                        .child(icon("split-separate", 11.).text_color(content(0.6)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.separate_split_tab(tab, window, cx);
                        })),
                )
                .into_any_element()
        };

        card
    }
}

/// The navigation rows' trailing column: centred 7px in from the row's
/// padding, on the same axis as the section headers' 24px icon buttons.
const TRAILING_SLOT: f32 = 14.;

pub(super) fn sidebar_nav_label(label: &'static str) -> String {
    // In zh-CN, global `"New": "新"` is meant for diff Old/New headers; the
    // sidebar's New row starts a new conversation and should read "新建对话".
    if label == "New" && crate::i18n::language() == "zh-CN" {
        crate::i18n::t("New chat")
    } else {
        crate::i18n::t(label)
    }
}

impl Shell {
    pub(super) fn sidebar_options_menu_items(&self) -> Vec<MenuItem> {
        let mut items = vec![
            MenuAction::new("sidebar-search", crate::i18n::t("Search"))
                .icon("search")
                .toggle(self.workspace.sidebar_search_visible)
                .into(),
            MenuAction::new("sidebar-notes", crate::i18n::t("Notes"))
                .icon("note")
                .toggle(self.workspace.sidebar_notes_visible)
                .disabled(!self.workspace.preferences.notes)
                .into(),
            MenuAction::new("sidebar-automations", crate::i18n::t("Automations"))
                .icon("zap")
                .toggle(self.workspace.sidebar_automations_visible)
                .into(),
            MenuAction::new("sidebar-inbox", crate::i18n::t("Inbox"))
                .icon("inbox")
                .toggle(self.workspace.sidebar_inbox_visible)
                .into(),
            MenuAction::new("sidebar-monos", crate::i18n::t("Monos"))
                .icon("ghost")
                .toggle(self.workspace.preferences.monos)
                .into(),
            MenuAction::new("sidebar-activity", crate::i18n::t("Activity"))
                .icon("response-activity")
                .toggle(self.workspace.sidebar_activity_visible)
                .disabled(!self.workspace.preferences.working_agents)
                .into(),
            MenuItem::Separator,
            MenuAction::new("compact-session-cards", crate::i18n::t("Compact view"))
                .icon("list-bullet")
                .toggle(self.workspace.compact_session_cards)
                .into(),
            MenuAction::new("split-view-style", crate::i18n::t("Split view style"))
                .icon("split-right")
                .submenu(vec![
                    MenuAction::new(
                        "split-style:auto",
                        crate::i18n::t("Auto (stack when narrow)"),
                    )
                    .checked(
                        self.workspace.split_sidebar_style
                            == crate::workspace::SplitSidebarStyle::Auto,
                    ),
                    MenuAction::new("split-style:side-by-side", crate::i18n::t("Side by side"))
                        .checked(
                            self.workspace.split_sidebar_style
                                == crate::workspace::SplitSidebarStyle::SideBySide,
                        ),
                    MenuAction::new("split-style:stacked", crate::i18n::t("Stacked card"))
                        .checked(
                            self.workspace.split_sidebar_style
                                == crate::workspace::SplitSidebarStyle::Stacked,
                        ),
                ])
                .into(),
        ];
        if crate::paseo_host::active() {
            items.retain(|item| !matches!(item, MenuItem::Action(action) if ["sidebar-automations","sidebar-inbox","sidebar-monos"].contains(&action.id.as_ref())));
        }
        items
    }

    pub(super) fn change_sidebar_option(&mut self, action: &str, cx: &mut Context<Self>) {
        if let Some(style) = match action {
            "split-style:auto" => Some(crate::workspace::SplitSidebarStyle::Auto),
            "split-style:side-by-side" => Some(crate::workspace::SplitSidebarStyle::SideBySide),
            "split-style:stacked" => Some(crate::workspace::SplitSidebarStyle::Stacked),
            _ => None,
        } {
            self.workspace.split_sidebar_style = style;
            self.close_preview(cx);
            self.invalidate_chrome(cx);
            self.sidebar_list.remeasure();
            self.persist(cx);
            cx.notify();
            return;
        }
        let value = match action {
            "sidebar-search" => &mut self.workspace.sidebar_search_visible,
            "sidebar-notes" => &mut self.workspace.sidebar_notes_visible,
            "sidebar-automations" => &mut self.workspace.sidebar_automations_visible,
            "sidebar-inbox" => &mut self.workspace.sidebar_inbox_visible,
            "sidebar-monos" => &mut self.workspace.preferences.monos,
            "sidebar-activity" => &mut self.workspace.sidebar_activity_visible,
            "compact-session-cards" => &mut self.workspace.compact_session_cards,
            _ => return,
        };
        *value = !*value;
        if action == "sidebar-monos" {
            self.apply_preferences(cx);
            self.sync_settings(cx);
        }
        self.close_preview(cx);
        self.sidebar_list.remeasure();
        self.persist(cx);
        cx.notify();
    }

    pub(super) fn sidebar_navigation(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // The Focused layout shows Search as an icon beside Sidebar options.
        let search_field = self.workspace.sidebar_search_visible && self.workspace.classic_layout;
        let focused = !self.workspace.classic_layout;
        let blank_session = focused && self.active_session_is_blank(cx);
        div()
            .w_full()
            .px_2()
            .pt(px(if self.workspace.classic_layout {
                2.
            } else {
                4.
            }))
            .pb(px(if self.workspace.classic_layout {
                8.
            } else {
                12.
            }))
            .flex()
            .flex_col()
            .gap_px()
            .when(search_field, |d| {
                d.child(
                    div()
                        .id("rail-search")
                        .debug_selector(|| "sidebar-search-field".into())
                        .group("rail-search")
                        .w_full()
                        .h(px(32.))
                        .mb(px(if self.workspace.classic_layout {
                            2.
                        } else {
                            4.
                        }))
                        .px_1p5()
                        .rounded_md()
                        .border_1()
                        .border_color(content(0.08))
                        // RailSearch's Tailwind shadow-sm, including
                        // its tighter second layer below the border.
                        // The vendored shader keeps it outside the
                        // box, as CSS does.
                        .shadow(vec![
                            BoxShadow::new(px(0.), px(1.), rgba(0x0000001a).into())
                                .blur_radius(px(3.)),
                            BoxShadow::new(px(0.), px(1.), rgba(0x0000001a).into())
                                .blur_radius(px(2.))
                                .spread_radius(px(-1.)),
                        ])
                        .text_color(content(if self.sidebar_hover == Some("Search") {
                            1.
                        } else {
                            0.5
                        }))
                        .font_weight(FontWeight::MEDIUM)
                        .hover(|s| s.bg(content(0.1)).text_color(content(1.)))
                        .on_hover(cx.listener(|this, hovered, _, cx| {
                            this.sidebar_hover = if *hovered { Some("Search") } else { None };
                            this.notify_navigation(cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.focus_search(window, cx);
                            }),
                        )
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(14.))
                        .child(
                            icon("search", 16.)
                                .text_color(content(0.35))
                                .group_hover("rail-search", |s| s.text_color(content(0.7))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h(px(20.))
                                .child(crate::i18n::t("Search")),
                        )
                        .child(
                            // The shortcut span sits outside the label's `font-medium`.
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(content(0.4))
                                .child(if cfg!(target_os = "macos") {
                                    "⌘K"
                                } else {
                                    "Ctrl K"
                                }),
                        ),
                )
            })
            .children(
                [
                    ("New", "square-plus"),
                    ("Inbox", "inbox"),
                    ("Notes", "note"),
                    ("Automations", "zap"),
                ]
                .into_iter()
                .filter(|(label, _)| match *label {
                    // Only the Focused layout lists New here.
                    "New" => focused && !crate::paseo_host::project_ui(&self.workspace.preferences),
                    "Notes" => {
                        self.workspace.preferences.notes && self.workspace.sidebar_notes_visible
                    }
                    "Automations" => self.workspace.sidebar_automations_visible,
                    "Inbox" => self.workspace.sidebar_inbox_visible,
                    _ => true,
                })
                .map(|(label, glyph)| {
                    let glyph = if self.workspace.classic_layout && label == "Notes" {
                        "file"
                    } else {
                        glyph
                    };
                    let selected = if label == "New" {
                        blank_session
                    } else {
                        self.app_view_label() == Some(label)
                    };
                    let unread = label == "Inbox"
                        && self
                            .inbox
                            .as_ref()
                            .is_some_and(|inbox| inbox.read(cx).unread_count() > 0);
                    div()
                        .id(label)
                        .debug_selector(move || format!("sidebar-navigation-{label}"))
                        .role(Role::Button)
                        .aria_label(if unread { "Inbox, new items" } else { label })
                        .aria_selected(selected)
                        .cursor_pointer()
                        .group("rail-action")
                        .h(px(32.))
                        .px_2()
                        .rounded_md()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(content(if selected || self.sidebar_hover == Some(label) {
                            1.
                        } else {
                            0.5
                        }))
                        .when(selected, |d| d.bg(content(0.1)))
                        .hover(|s| s.bg(content(0.1)).text_color(content(1.)))
                        .child(icon(glyph, 16.).text_color(content(if selected {
                            0.7
                        } else {
                            0.35
                        })))
                        .child(div().flex_1().child(sidebar_nav_label(label)))
                        .when_some(
                            match label {
                                "New" => Some(format!("{MOD}T").into_any_element()),
                                "Notes" => self
                                    .note_count
                                    .map(|count| count.to_string().into_any_element()),
                                "Inbox" if unread => Some(
                                    div()
                                        .flex_shrink_0()
                                        .size(px(if self.workspace.classic_layout {
                                            8.
                                        } else {
                                            6.
                                        }))
                                        .rounded_full()
                                        .bg(accent_color())
                                        .into_any_element(),
                                ),
                                _ => None,
                            },
                            // One column for hints, counts and the unread dot,
                            // centred under the section buttons' icons below.
                            |row, trailing| {
                                row.child(
                                    div()
                                        .debug_selector(move || {
                                            format!("sidebar-navigation-trailing-{label}")
                                        })
                                        .w(px(TRAILING_SLOT))
                                        .flex_shrink_0()
                                        .flex()
                                        .justify_center()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(content(0.35))
                                        .child(trailing),
                                )
                            },
                        )
                        .on_click(cx.listener(move |this, _, window, cx| match label {
                            "New" => this.new_chat(cx),
                            "Inbox" => this.open_inbox(window, cx),
                            "Notes" => this.open_notes(window, cx),
                            "Automations" => this.open_automations(window, cx),
                            _ => (),
                        }))
                        .on_hover(cx.listener(move |this, hovered, _, cx| {
                            if *hovered {
                                this.sidebar_hover = Some(label);
                            } else if this.sidebar_hover == Some(label) {
                                this.sidebar_hover = None;
                            }
                            this.notify_navigation(cx);
                        }))
                }),
            )
            .into_any()
    }
    /// Static pixel-identical navigation row for an adjacent project's carousel preview.
    pub(super) fn preview_sidebar_navigation(&self, blank_session: bool, cx: &App) -> AnyElement {
        let focused = !self.workspace.classic_layout;
        div()
            .w_full()
            .px_2()
            .pt(px(if self.workspace.classic_layout {
                2.
            } else {
                4.
            }))
            .pb(px(if self.workspace.classic_layout {
                8.
            } else {
                12.
            }))
            .flex()
            .flex_col()
            .gap_px()
            .children(
                [
                    ("New", "square-plus"),
                    ("Inbox", "inbox"),
                    ("Notes", "note"),
                    ("Automations", "zap"),
                ]
                .into_iter()
                .filter(|(label, _)| match *label {
                    "New" => focused && !crate::paseo_host::project_ui(&self.workspace.preferences),
                    "Notes" => {
                        self.workspace.preferences.notes && self.workspace.sidebar_notes_visible
                    }
                    "Automations" => self.workspace.sidebar_automations_visible,
                    "Inbox" => self.workspace.sidebar_inbox_visible,
                    _ => true,
                })
                .map(|(label, glyph)| {
                    let glyph = if self.workspace.classic_layout && label == "Notes" {
                        "file"
                    } else {
                        glyph
                    };
                    let selected = label == "New" && blank_session;
                    let unread = label == "Inbox"
                        && self
                            .inbox
                            .as_ref()
                            .is_some_and(|inbox| inbox.read(cx).unread_count() > 0);
                    div()
                        .h(px(32.))
                        .px_2()
                        .rounded_md()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(content(if selected { 1. } else { 0.5 }))
                        .when(selected, |d| d.bg(content(0.1)))
                        .child(icon(glyph, 16.).text_color(content(if selected {
                            0.7
                        } else {
                            0.35
                        })))
                        .child(div().flex_1().child(sidebar_nav_label(label)))
                        .when_some(
                            match label {
                                "New" => Some(format!("{MOD}T").into_any_element()),
                                "Notes" => self
                                    .note_count
                                    .map(|count| count.to_string().into_any_element()),
                                "Inbox" if unread => Some(
                                    div()
                                        .flex_shrink_0()
                                        .size(px(if self.workspace.classic_layout {
                                            8.
                                        } else {
                                            6.
                                        }))
                                        .rounded_full()
                                        .bg(accent_color())
                                        .into_any_element(),
                                ),
                                _ => None,
                            },
                            |row, trailing| {
                                row.child(
                                    div()
                                        .w(px(TRAILING_SLOT))
                                        .flex_shrink_0()
                                        .flex()
                                        .justify_center()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(content(0.35))
                                        .child(trailing),
                                )
                            },
                        )
                }),
            )
            .into_any()
    }
    /// The workspace shows an open session that has no messages yet.
    fn active_session_is_blank(&self, cx: &App) -> bool {
        !self.app_view_open()
            && self.app_search.is_none()
            && !self.mono_active(cx)
            && self.workspace.active.is_some_and(|id| {
                self.session_summaries.contains_key(&id)
                    && !self.session_metadata(id, cx).summary.has_messages
            })
    }
    fn notify_navigation(&self, cx: &mut Context<Self>) {
        if self.workspace.classic_layout {
            self.projects_frame.update(cx, |_, cx| cx.notify());
        } else {
            self.sidebar_frame.update(cx, |_, cx| cx.notify());
        }
    }
    pub(super) fn sidebar_filter_button(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self
            .workspace
            .session_filters
            .active(self.workspace.preferences.show_archived)
            || (crate::paseo_host::project_ui(&self.workspace.preferences) && self.paseo_main_only())
            || self.menu_open(&MenuTarget::SessionFilter);
        let button = if self.workspace.classic_layout {
            div()
                .id("filter-sessions")
                .role(Role::Button)
                .aria_label("Filter sessions")
                .aria_expanded(self.menu_open(&MenuTarget::SessionFilter))
                .cursor_pointer()
                .group("classic-filter")
                .size(px(24.))
                .flex_shrink_0()
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(content(0.1)))
                .child(
                    icon("filter", 12.)
                        .text_color(content(if active { 1. } else { 0.5 }))
                        .group_hover("classic-filter", |s| s.text_color(content(1.))),
                )
        } else {
            icon_button("filter-sessions", "Filter sessions", "filter")
        };
        button
            .debug_selector(|| "sidebar-filter-button".into())
            .mr(px(if self.workspace.classic_layout {
                0.
            } else {
                -5.
            }))
            .when(active, |d| d.bg(content(0.1)))
            .relative()
            .child(self.filter_anchor.probe())
            .on_click(cx.listener(|this, _, window, cx| {
                if this.menu_open(&MenuTarget::SessionFilter) {
                    this.close_menu(cx);
                } else {
                    this.open_menu(
                        MenuTarget::SessionFilter,
                        Anchor::Slot(this.filter_anchor.clone()),
                        window,
                        cx,
                    );
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{Entry, Row, age_label};
    use chrono::TimeZone;
    use gpui::TestAppContext;

    #[gpui::test]
    fn paseo_active_first_moves_main_rows_before_pins_in_both_layouts(cx: &mut TestAppContext) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let project = store.remember_remote_project("test-host", &serde_json::json!({"id":"p","cwd":"/test"})).unwrap();
        let registered = store.sync_remote_summaries(&project, &[
            serde_json::json!({"id":"pin","title":"Pinned","harness":"codex","pinned":true}),
            serde_json::json!({"id":"work","title":"Working","harness":"codex"}),
            serde_json::json!({"id":"failure","title":"Failed","harness":"codex","pinned":true}),
            serde_json::json!({"id":"input","title":"Needs input","harness":"codex"}),
            serde_json::json!({"id":"orphan","title":"Orphan","harness":"codex"}),
        ]).unwrap();
        let [pin, work, failed, input, orphan] = [0, 1, 2, 3, 4].map(|ix| registered[ix].summary.id);
        let window = paseo_shell(cx, store, &project.key, pin);
        window.update(cx, |shell, _, cx| {
            for (id, bucket) in [(work, "running"), (failed, "failed"), (input, "needs_input"), (orphan, "running")] {
                shell.remote_details.entry(id).or_default()["bucket"] = bucket.into();
            }
            shell.remote_details.get_mut(&orphan).unwrap()["isSubagent"] = true.into();
            shell.update_groups(cx, |groups| { groups.create_folder(&[work], "work".into()); });
            for classic in [false, true] {
                shell.workspace.classic_layout = classic;
                shell.change_session_filter("paseo-group:project", cx);
                let rows = &shell.sidebar_list.rows;
                let active = rows.iter().position(|row| *row == Row::Active(3)).unwrap();
                assert_eq!(&rows[active + 1..active + 4], &[Row::Session(input), Row::Session(failed), Row::Session(work)]);
                let pin_header = rows.iter().position(|row| matches!(row, Row::Pinned | Row::Group(Entry::Pinned { .. }))).unwrap();
                assert!(active < pin_header);
                assert_eq!(&shell.sidebar_navigation_ids(cx)[..3], &[input, failed, work]);
            }
            shell.change_session_filter("paseo-group:status", cx);
            assert!(!shell.sidebar_list.rows.iter().any(|row| matches!(row, Row::Active(_))));
            shell.change_session_filter("paseo-active-first", cx);
            shell.change_session_filter("paseo-group:project", cx);
            assert!(!shell.sidebar_list.rows.iter().any(|row| matches!(row, Row::Active(_))));
            assert!(
                shell.sidebar_list.rows.iter().any(|row| matches!(row, Row::ClassicGroupMember { id, .. } if *id == work))
            );
            let saved: Workspace = serde_json::from_str(&shell.latest_state.lock().unwrap()).unwrap();
            assert_eq!(saved.preferences.extra["paseo_active_first"], false);
        }).unwrap();
    }

    #[gpui::test]
    fn paseo_sidebar_hides_duplicate_new_conversation_action(cx: &mut TestAppContext) {
        let (window, _, _) = super::super::tests::window(cx);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        window.update(visual, |shell, _, cx| {
            shell.workspace.classic_layout = false;
            shell.invalidate_chrome(cx);
            cx.notify();
        }).unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("sidebar-navigation-New").is_some());
        window.update(visual, |shell, _, cx| {
            shell.workspace.preferences.extra.insert(crate::paseo_host::PROJECT_SELECTION.into(), serde_json::json!({}));
            shell.invalidate_chrome(cx);
            cx.notify();
        }).unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("sidebar-navigation-New").is_none());
    }

    #[gpui::test]
    fn paseo_status_groups_and_footer_use_live_ram_metadata(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::shell::bind_keys(cx);
            crate::popover::bind(cx);
        });
        let window = cx.add_window(|_, cx| crate::shell::paseo_shell_fixture(cx));
        window
            .update(cx, |shell, w, cx| {
                shell.paseo_fixture_r11b("en", true, true, w, cx);
                let entries = shell.session_entries(&shell.sidebar_session_ids(cx), cx);
                shell.prepare_sidebar_list(&entries, cx);
                let groups: Vec<_> = shell
                    .sidebar_list
                    .rows
                    .iter()
                    .filter_map(|r| {
                        if let Row::Status(bucket, _) = r {
                            Some(*bucket)
                        } else {
                            None
                        }
                    })
                    .collect();
                assert_eq!(groups, crate::paseo_host::StatusBucket::ALL);
                let before = locked(&shell.store).unwrap().ui_state().unwrap();
                let id = *shell.remote_details.keys().next().unwrap();
                shell.remote_details.get_mut(&id).unwrap()["enteredAt"] = serde_json::json!(9999);
                shell.invalidate_chrome(cx);
                shell.refresh_sidebar_structure(cx);
                assert_eq!(locked(&shell.store).unwrap().ui_state().unwrap(), before);
                shell.change_session_filter("paseo-sort:created", cx);
                assert_eq!(shell.workspace.preferences.extra["paseo_sort"], "created");
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("usage-footer").is_some());
        assert!(visual.debug_bounds("sidebar-filter-button").is_some());
        assert!(visual.debug_bounds("terminal-dock").is_some());
    }
    fn paseo_shell(
        cx: &mut TestAppContext,
        store: monocode_core::store::Store,
        project: &str,
        open: i64,
    ) -> gpui::WindowHandle<Shell> {
        cx.update(|cx| cx.set_reduce_motion(true));
        let summaries = store.sessions().unwrap();
        let mut state = Workspace::default();
        state.add_project(project);
        state.open(open);
        state.preferences.extra.insert(
            crate::paseo_host::PROJECT_SELECTION.into(),
            serde_json::json!({}),
        );
        crate::paseo_host::restrict_workspace(&mut state);
        let saved = serde_json::to_string(&state).unwrap();
        let store = Arc::new(Mutex::new(store));
        let project = project.to_owned();
        cx.add_window(move |_, cx| Shell::new(store, summaries, project, Some(saved), cx))
    }
    #[gpui::test]
    fn paseo_parent_lists_children_started_in_other_projects(cx: &mut TestAppContext) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let a = store
            .remember_remote_project("paseo-cross", &serde_json::json!({"id":"pa","cwd":"/a"}))
            .unwrap();
        let b = store
            .remember_remote_project("paseo-cross", &serde_json::json!({"id":"pb","cwd":"/b"}))
            .unwrap();
        let in_a = store
            .sync_remote_summaries(
                &a,
                &[
                    serde_json::json!({"id":"root","title":"Root","harness":"codex"}),
                    serde_json::json!({"id":"near","title":"Near","harness":"codex","paseoParentAgentId":"root"}),
                ],
            )
            .unwrap();
        let in_b = store
            .sync_remote_summaries(
                &b,
                &[
                    serde_json::json!({"id":"far","title":"Far","harness":"codex","paseoParentAgentId":"root"}),
                    serde_json::json!({"id":"old","title":"Old","harness":"codex","paseoParentAgentId":"root","archived":true}),
                    serde_json::json!({"id":"loner","title":"Loner","harness":"codex"}),
                ],
            )
            .unwrap();
        let (root, near) = (in_a[0].summary.id, in_a[1].summary.id);
        let (far, old, loner) = (
            in_b[0].summary.id,
            in_b[1].summary.id,
            in_b[2].summary.id,
        );
        let window = paseo_shell(cx, store, &a.key, root);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        window
            .update(visual, |shell, _, cx| {
                shell.refresh_sidebar_structure(cx);
                let kids = &shell.rails.started[&root];
                assert!(kids.contains(&near) && kids.contains(&far), "{kids:?}");
                assert!(!kids.contains(&old), "archived children stay out");
                assert!(!kids.contains(&loner));
                assert_eq!(shell.child_rail_summary(kids, cx).total, 2);
                let listed_a = shell.sidebar_session_ids_for(&a.key, cx);
                assert!(!listed_a.contains(&far), "not a row of its own in A");
                let listed_b = shell.sidebar_session_ids_for(&b.key, cx);
                assert!(listed_b.contains(&far) && listed_b.contains(&loner));
                let (groups, _) = shell.started_groups(&b.key, &listed_b, cx);
                assert!(groups.is_empty(), "B's own list keeps its rows as they were");
            })
            .unwrap();
    }
    #[gpui::test]
    fn cross_project_child_rows_open_hover_menu_and_step_like_any_other_row(
        cx: &mut TestAppContext,
    ) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let a = store
            .remember_remote_project("paseo-cross-ui", &serde_json::json!({"id":"pa","cwd":"/a"}))
            .unwrap();
        let b = store
            .remember_remote_project("paseo-cross-ui", &serde_json::json!({"id":"pb","cwd":"/b"}))
            .unwrap();
        let in_a = store
            .sync_remote_summaries(
                &a,
                &[
                    serde_json::json!({"id":"root","title":"Root","harness":"codex","updatedAt":3}),
                    serde_json::json!({"id":"next","title":"Next","harness":"codex","updatedAt":1}),
                ],
            )
            .unwrap();
        let in_b = store
            .sync_remote_summaries(
                &b,
                &[serde_json::json!({"id":"far","title":"Far","harness":"codex","paseoParentAgentId":"root","updatedAt":2})],
            )
            .unwrap();
        let (root, next, far) = (in_a[0].summary.id, in_a[1].summary.id, in_b[0].summary.id);
        let window = paseo_shell(cx, store, &a.key, root);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        let row = leak(format!("sidebar-session-{far}"));
        let project = leak(format!("session-project-{far}"));
        window
            .update(visual, |shell, _, cx| {
                shell.rails.paseo_disclosures.insert(root, true);
                shell.invalidate_chrome(cx);
                shell.refresh_sidebar_structure(cx);
                assert!(shell.session_row_bounds.contains_key(&far));
                assert_eq!(
                    shell.sidebar_navigation_ids(cx),
                    [root, far, next],
                    "the other project's child follows its parent when stepping"
                );
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds(project).is_some(), "names its project");
        let bounds = visual.debug_bounds(row).expect("child row is drawn");
        visual.simulate_mouse_move(bounds.center(), None, Default::default());
        visual.run_until_parked();
        visual.simulate_mouse_down(bounds.center(), MouseButton::Right, Default::default());
        visual.simulate_mouse_up(bounds.center(), MouseButton::Right, Default::default());
        visual.run_until_parked();
        window
            .read_with(visual, |shell, _| {
                assert!(shell.menu.is_some(), "right click opens the row's menu")
            })
            .unwrap();
        window
            .update(visual, |shell, _, cx| shell.close_menu(cx))
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        let bounds = visual.debug_bounds(row).unwrap();
        visual.simulate_click(bounds.center(), Default::default());
        visual.run_until_parked();
        window
            .read_with(visual, |shell, _| {
                assert_eq!(shell.workspace.active, Some(far), "click opens the child");
            })
            .unwrap();
    }
    #[gpui::test]
    fn open_parent_lists_children_its_tree_resolved_on_other_hosts(cx: &mut TestAppContext) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("mac", &serde_json::json!({"id":"p","cwd":"/a"}))
            .unwrap();
        let rows = [
            serde_json::json!({"id":"root","title":"Root","harness":"codex"}),
            serde_json::json!({"id":"same","title":"Same host","harness":"codex","paseoParentAgentId":"root"}),
        ];
        let registered = store.sync_remote_summaries(&project, &rows).unwrap();
        let root = registered[0].summary.id;
        let window = paseo_shell(cx, store, &project.key, root);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let node = |server: &str, agent: &str, status: &str, archived: bool, labeled: bool| {
            serde_json::json!({
                "serverId": server, "hostLabel": format!("Host {server}"), "agentId": agent,
                "title": format!("Child {agent}"), "cwd": "/work/e2e", "repoName": "e2e",
                "status": status, "archived": archived, "updatedAt": 5,
                "labeledChild": labeled,
            })
        };
        let tree = serde_json::json!({
            "root": {"serverId": "mac", "agentId": "root"},
            "children": [
                node("dev", "root", "running", false, true),
                node("dev", "root", "running", false, true),
                node("other", "root", "done", false, true),
                node("dev", "old", "done", true, true),
                node("mac", "same", "running", false, true),
                node("dev", "bare", "running", false, false),
            ],
            "counts": {"total": 5},
        });
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        let (first, second) = (
            leak(format!("sidebar-cross-host-{root}-dev-root")),
            leak(format!("sidebar-cross-host-{root}-other-root")),
        );
        let badge = leak(format!("sidebar-rail-badge-{root}"));
        window
            .update(visual, |shell, window, cx| {
                // No tree yet: only the real child, as before.
                shell.open(root, window, cx);
                shell.refresh_sidebar_structure(cx);
                assert!(shell.rails.virtuals.is_empty());
                let view = shell.sessions[&root].clone();
                view.update(cx, |view, cx| view.set_descendants_for_test(tree, cx));
                shell.rails.paseo_disclosures.insert(root, true);
            })
            .unwrap();
        // The tree's change reaches the sidebar as an event.
        window
            .update(visual, |shell, _, cx| {
                shell.refresh_sidebar_structure(cx);
                let kids = &shell.rails.virtuals[&root];
                assert_eq!(kids.len(), 2, "one per host and agent; same host, archived and unlabeled are not");
                assert_eq!(shell.rail_summary(root, &shell.rails.started[&root], cx).total, 3);
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        let row = visual.debug_bounds(first).expect("cross-host row is drawn");
        assert!(visual.debug_bounds(second).is_some());
        visual.simulate_mouse_move(row.center(), None, Default::default());
        visual.executor().advance_clock(std::time::Duration::from_millis(249));
        visual.run_until_parked();
        assert!(visual.debug_bounds("sidebar-cross-host-preview").is_none());
        visual.executor().advance_clock(std::time::Duration::from_millis(1));
        visual.run_until_parked();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("sidebar-cross-host-preview").is_some());
        visual.simulate_click(row.center(), Default::default());
        visual.run_until_parked();
        window
            .read_with(visual, |shell, _| {
                let target = &shell.paseo_agent_opens[0];
                assert_eq!(target.agent_id, "root", "the host's agent, not our session of that id");
                assert_eq!(target.server_id, "dev");
                assert_eq!(target.host_label, "Host dev");
            })
            .unwrap();
        // Collapsed, the badge counts them with the real child.
        window
            .update(visual, |shell, _, cx| {
                shell.rails.paseo_disclosures.insert(root, false);
                shell.invalidate_chrome(cx);
                shell.refresh_sidebar_structure(cx);
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds(badge).is_some());
    }
    #[gpui::test]
    fn paseo_parent_shows_three_urgent_first_children_and_folds_the_rest(cx: &mut TestAppContext) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("paseo-many", &serde_json::json!({"id":"p","cwd":"/many"}))
            .unwrap();
        let mut rows = vec![serde_json::json!({"id":"root","title":"Root","harness":"codex"})];
        for n in 0..7 {
            rows.push(serde_json::json!({
                "id": format!("kid{n}"),
                "title": format!("Kid {n}"),
                "harness": "codex",
                "paseoParentAgentId": "root",
                "updatedAt": 1_000 + n,
            }));
        }
        let registered = store.sync_remote_summaries(&project, &rows).unwrap();
        let root = registered[0].summary.id;
        let kids: Vec<i64> = registered[1..].iter().map(|r| r.summary.id).collect();
        let window = paseo_shell(cx, store, &project.key, root);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        let more = leak(format!("sidebar-rail-more-{root}"));
        let selectors: Vec<&'static str> = kids
            .iter()
            .map(|kid| leak(format!("sidebar-session-{kid}")))
            .collect();
        window
            .update(visual, |shell, _, cx| {
                // The oldest child is the one waiting on the user.
                shell
                    .remote_details
                    .insert(kids[0], serde_json::json!({"bucket":"needs_input"}));
                shell.rails.paseo_disclosures.insert(root, true);
                shell.invalidate_chrome(cx);
                shell.refresh_sidebar_structure(cx);
                let (shown, _) =
                    shell.paseo_rail_children(root, &shell.rails.started[&root], cx);
                let ordered: Vec<i64> = shown
                    .iter()
                    .filter_map(|entry| match entry {
                        rails::ChildEntry::Real(child) => Some(*child),
                        _ => None,
                    })
                    .collect();
                assert_eq!(ordered[0], kids[0], "needs-input first");
                assert_eq!(ordered[1], kids[6], "then the most recent");
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        let shown = |visual: &mut gpui::VisualTestContext| {
            selectors
                .iter()
                .filter(|s| visual.debug_bounds(*s).is_some())
                .count()
        };
        assert_eq!(shown(visual), 3);
        assert!(visual.debug_bounds(selectors[0]).is_some());
        assert!(visual.debug_bounds(selectors[1]).is_none(), "oldest done child folds");
        let row = visual.debug_bounds(more).expect("a row for the other four");
        visual.simulate_click(row.center(), Default::default());
        visual.run_until_parked();
        visual.refresh().unwrap();
        assert_eq!(shown(visual), 7);
        assert!(visual.debug_bounds(more).is_some(), "and a way back");
        let row = visual.debug_bounds(more).unwrap();
        visual.simulate_click(row.center(), Default::default());
        visual.run_until_parked();
        visual.refresh().unwrap();
        assert_eq!(shown(visual), 3);
    }
    fn name_of(text: String) -> &'static str {
        Box::leak(text.into_boxed_str())
    }
    fn archive_label(shell: &Shell, id: i64, cx: &gpui::App) -> String {
        shell
            .session_menu_items(id, cx)
            .into_iter()
            .find_map(|item| match item {
                crate::popover::MenuItem::Action(action) if action.id.as_ref() == "archive" => {
                    Some(action.label.to_string())
                }
                _ => None,
            })
            .expect("an archive item")
    }
    #[gpui::test]
    fn menu_actions_reach_a_cross_project_child_alone_and_in_a_mixed_selection(
        cx: &mut TestAppContext,
    ) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let a = store
            .remember_remote_project("paseo-menu", &serde_json::json!({"id":"pa","cwd":"/a"}))
            .unwrap();
        let b = store
            .remember_remote_project("paseo-menu", &serde_json::json!({"id":"pb","cwd":"/b"}))
            .unwrap();
        let in_a = store
            .sync_remote_summaries(
                &a,
                &[
                    serde_json::json!({"id":"root","title":"Root","harness":"codex","updatedAt":3}),
                    serde_json::json!({"id":"near","title":"Near","harness":"codex","paseoParentAgentId":"root","updatedAt":2}),
                ],
            )
            .unwrap();
        let in_b = store
            .sync_remote_summaries(
                &b,
                &[serde_json::json!({"id":"far","title":"Far","harness":"codex","paseoParentAgentId":"root","updatedAt":1})],
            )
            .unwrap();
        let (root, near, far) = (in_a[0].summary.id, in_a[1].summary.id, in_b[0].summary.id);
        let window = paseo_shell(cx, store, &a.key, root);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let row = name_of(format!("sidebar-session-{far}"));
        window
            .update(visual, |shell, _, cx| {
                shell.rails.paseo_disclosures.insert(root, true);
                shell.invalidate_chrome(cx);
                shell.refresh_sidebar_structure(cx);
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        let at = visual.debug_bounds(row).expect("child row is drawn").center();
        visual.simulate_mouse_down(at, MouseButton::Right, Default::default());
        visual.simulate_mouse_up(at, MouseButton::Right, Default::default());
        visual.run_until_parked();
        window
            .update(visual, |shell, _, cx| {
                assert!(shell.menu.is_some());
                assert_eq!(shell.session_menu_ids(far, cx), [far], "the row it was opened on");
                assert_eq!(archive_label(shell, far, cx), "Archive");
            })
            .unwrap();
        // A mixed selection: the child in this project and the one in another.
        window
            .update(visual, |shell, window, cx| {
                shell.close_menu(cx);
                shell.selected_sessions = HashSet::from([near, far]);
                let mut ids = shell.session_menu_ids(far, cx);
                ids.sort();
                assert_eq!(ids, [near.min(far), near.max(far)]);
                assert_eq!(archive_label(shell, far, cx), "Archive");
                shell.run_session_menu(far, "pin", window, cx);
                assert!(shell.session_summaries[&near].pinned);
                assert!(shell.session_summaries[&far].pinned, "pin reaches the other project's child");
                assert_eq!(shell.session_menu_ids(far, cx).len(), 2, "still both after pinning");
                shell.run_session_menu(far, "archive", window, cx);
                // Both, and only both, are on their way to the host.
                assert_eq!(shell.archiving, HashSet::from([near, far]));
            })
            .unwrap();
        let _ = root;
    }
    fn cross_pair(cx: &mut TestAppContext) -> (gpui::WindowHandle<Shell>, String, String, [i64; 3]) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let a = store
            .remember_remote_project("paseo-fold", &serde_json::json!({"id":"pa","cwd":"/a"}))
            .unwrap();
        let b = store
            .remember_remote_project("paseo-fold", &serde_json::json!({"id":"pb","cwd":"/b"}))
            .unwrap();
        let in_a = store
            .sync_remote_summaries(
                &a,
                &[
                    serde_json::json!({"id":"root","title":"Root","harness":"codex","updatedAt":3}),
                    serde_json::json!({"id":"other","title":"Other","harness":"codex","updatedAt":2}),
                ],
            )
            .unwrap();
        let in_b = store
            .sync_remote_summaries(
                &b,
                &[serde_json::json!({"id":"far","title":"Far","harness":"codex","paseoParentAgentId":"root","updatedAt":1})],
            )
            .unwrap();
        let ids = [in_a[0].summary.id, in_a[1].summary.id, in_b[0].summary.id];
        (paseo_shell(cx, store, &a.key, ids[0]), a.key, b.key, ids)
    }
    #[gpui::test]
    fn a_cross_project_child_never_joins_this_projects_folders(cx: &mut TestAppContext) {
        let (window, _, _, [root, other, far]) = cross_pair(cx);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let row = name_of(format!("sidebar-session-{far}"));
        window
            .update(visual, |shell, _, cx| {
                shell.rails.paseo_disclosures.insert(root, true);
                shell.update_groups(cx, |groups| {
                    groups.create_folder(&[other], "keep".into());
                });
                shell.invalidate_chrome(cx);
                shell.refresh_sidebar_structure(cx);
                assert!(shell.paseo_nested_child(far), "a row of its parent's rail, whichever project");
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        let groups_of = |shell: &Shell| -> Vec<(String, Vec<i64>)> {
            shell
                .project_groups()
                .folders
                .iter()
                .map(|f| (f.id.clone(), f.session_ids.clone()))
                .collect()
        };
        let before = window.read_with(visual, |shell, _| groups_of(shell)).unwrap();
        assert_eq!(before, [("keep".to_owned(), vec![other])]);
        // Its menu has no folder actions, and running them does nothing.
        let at = visual.debug_bounds(row).expect("child row").center();
        visual.simulate_mouse_down(at, MouseButton::Right, Default::default());
        visual.simulate_mouse_up(at, MouseButton::Right, Default::default());
        visual.run_until_parked();
        window
            .update(visual, |shell, window, cx| {
                let ids: Vec<String> = shell
                    .session_menu_items(far, cx)
                    .into_iter()
                    .filter_map(|item| match item {
                        crate::popover::MenuItem::Action(a) => Some(a.id.to_string()),
                        _ => None,
                    })
                    .collect();
                assert!(
                    !ids.iter().any(|id| id == "folder-new" || id.starts_with("folder-add:")),
                    "{ids:?}"
                );
                shell.run_session_menu(far, "folder-new", window, cx);
                shell.run_session_menu(far, "folder-add:keep", window, cx);
                // Nor can a drag put it, or something onto it, in a folder.
                shell.apply_sidebar_drop(
                    far,
                    session_groups::ListDrop::Folder("keep".into()),
                    window,
                    cx,
                );
                shell.apply_sidebar_drop(root, session_groups::ListDrop::Session(far), window, cx);
                assert_eq!(groups_of(shell), before, "this project's folders are as they were");
                assert!(shell.sidebar_drop_at(at, root, cx).is_none(), "no drop target on a child row");
            })
            .unwrap();
    }
    #[gpui::test]
    fn stepping_in_a_project_ignores_the_rails_of_the_one_before(cx: &mut TestAppContext) {
        let (window, a, b, [root, _, far]) = cross_pair(cx);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        window
            .update(visual, |shell, _, cx| {
                shell.rails.paseo_disclosures.insert(root, true);
                shell.invalidate_chrome(cx);
                shell.refresh_sidebar_structure(cx);
                assert!(shell.rails.started[&root].contains(&far));
                // The sidebar was hidden while the project changed: its rails
                // are still the previous project's.
                assert_eq!(shell.workspace.project, a);
                shell.workspace.project = b.clone();
                shell.ensure_project_groups();
                assert!(
                    shell.sidebar_navigation_ids(cx).contains(&far),
                    "B's own row is not another project's nested child"
                );
            })
            .unwrap();
    }
    fn many_children_shell(
        cx: &mut TestAppContext,
        kids: usize,
    ) -> (gpui::WindowHandle<Shell>, i64, Vec<i64>) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("paseo-rows", &serde_json::json!({"id":"p","cwd":"/many"}))
            .unwrap();
        let mut rows = vec![serde_json::json!({"id":"root","title":"Root","harness":"codex"})];
        for n in 0..kids {
            rows.push(serde_json::json!({
                "id": format!("kid{n}"), "title": format!("Kid {n}"), "harness": "codex",
                "paseoParentAgentId": "root", "updatedAt": 1_000 + n,
            }));
        }
        let registered = store.sync_remote_summaries(&project, &rows).unwrap();
        let root = registered[0].summary.id;
        let kids = registered[1..].iter().map(|r| r.summary.id).collect();
        (paseo_shell(cx, store, &project.key, root), root, kids)
    }
    #[gpui::test]
    fn range_selection_and_stepping_skip_children_folded_into_more(cx: &mut TestAppContext) {
        let (window, root, kids) = many_children_shell(cx, 7);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let more = name_of(format!("sidebar-rail-more-{root}"));
        window
            .update(visual, |shell, _, cx| {
                shell
                    .remote_details
                    .insert(kids[0], serde_json::json!({"bucket":"needs_input"}));
                shell.rails.paseo_disclosures.insert(root, true);
                shell.invalidate_chrome(cx);
                shell.refresh_sidebar_structure(cx);
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        // Rendered: needing input first, then the two most recent.
        let shown = [kids[0], kids[6], kids[5]];
        window
            .update(visual, |shell, window, cx| {
                assert_eq!(
                    shell.sidebar_navigation_ids(cx),
                    [root, shown[0], shown[1], shown[2]],
                    "stepping follows the rows as drawn, and not the folded ones"
                );
                shell.workspace.active = Some(root);
                shell.selection_anchor = Some(root);
                shell.select_sidebar_session_clicked(
                    shown[2],
                    gpui::Modifiers { shift: true, ..Default::default() },
                    1,
                    window,
                    cx,
                );
                let mut selected: Vec<_> = shell.selected_sessions.iter().copied().collect();
                selected.sort();
                let mut expected = vec![root, shown[0], shown[1], shown[2]];
                expected.sort();
                assert_eq!(selected, expected, "a range never takes a child that is folded away");
            })
            .unwrap();
        // Unfold, select down to the last child, then fold: only what is shown stays.
        let at = visual.debug_bounds(more).expect("the fold row").center();
        visual.simulate_click(at, Default::default());
        visual.run_until_parked();
        visual.refresh().unwrap();
        window
            .update(visual, |shell, window, cx| {
                let order = shell.sidebar_navigation_ids(cx);
                assert_eq!(order.len(), 8, "every child is a row once unfolded");
                let last = *order.last().unwrap();
                shell.select_sidebar_session_clicked(
                    last,
                    gpui::Modifiers { shift: true, ..Default::default() },
                    1,
                    window,
                    cx,
                );
                assert!(shell.selected_sessions.contains(&last));
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        let at = visual.debug_bounds(more).expect("the way back").center();
        visual.simulate_click(at, Default::default());
        visual.run_until_parked();
        window
            .read_with(visual, |shell, _| {
                let hidden: Vec<_> = kids.iter().filter(|k| !shown.contains(k)).collect();
                assert_eq!(hidden.len(), 4);
                for kid in hidden {
                    assert!(
                        !shell.selected_sessions.contains(kid),
                        "a row folded away leaves the selection"
                    );
                }
                assert!(shell.selected_sessions.contains(&shown[0]), "the rows still shown stay selected");
            })
            .unwrap();
    }
    #[gpui::test]
    fn a_cross_host_row_is_the_node_it_was_pressed_on_even_if_the_tree_reorders(
        cx: &mut TestAppContext,
    ) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("mac", &serde_json::json!({"id":"p","cwd":"/a"}))
            .unwrap();
        let registered = store
            .sync_remote_summaries(
                &project,
                &[serde_json::json!({"id":"root","title":"Root","harness":"codex"})],
            )
            .unwrap();
        let root = registered[0].summary.id;
        let window = paseo_shell(cx, store, &project.key, root);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        // The same agent id on two hosts; which is first depends on recency.
        let tree = |dev_at: u64, other_at: u64, swapped: bool| {
            let node = |server: &str, at: u64| {
                serde_json::json!({
                    "serverId": server, "hostLabel": format!("Host {server}"), "agentId": "x",
                    "title": format!("On {server}"), "cwd": "/w", "repoName": "w",
                    "status": "running", "updatedAt": at, "labeledChild": true,
                })
            };
            serde_json::json!({
                "root": {"serverId": "mac", "agentId": "root"},
                "children": if swapped {
                    vec![node("other", other_at), node("dev", dev_at)]
                } else {
                    vec![node("dev", dev_at), node("other", other_at)]
                },
                "counts": {"total": 2, "active": 2, "running": 2},
            })
        };
        let dev = name_of(format!("sidebar-cross-host-{root}-dev-x"));
        let other = name_of(format!("sidebar-cross-host-{root}-other-x"));
        let set = |visual: &mut gpui::VisualTestContext, tree: serde_json::Value| {
            window
                .update(visual, |shell, _, cx| {
                    let view = shell.sessions[&root].clone();
                    view.update(cx, |view, cx| view.set_descendants_for_test(tree, cx));
                })
                .unwrap();
            window
                .update(visual, |shell, _, cx| {
                    shell.rails.paseo_disclosures.insert(root, true);
                    shell.invalidate_chrome(cx);
                    shell.refresh_sidebar_structure(cx);
                })
                .unwrap();
            visual.run_until_parked();
            visual.refresh().unwrap();
        };
        set(visual, tree(9, 8, false));
        let pressed = visual.debug_bounds(dev).expect("dev row").center();
        assert!(visual.debug_bounds(other).unwrap().center().y > pressed.y, "dev first");
        visual.simulate_mouse_down(pressed, MouseButton::Left, Default::default());
        // The tree refreshes with the other host's node now first, in the
        // tree itself as well as by recency.
        set(visual, tree(8, 9, true));
        assert!(visual.debug_bounds(other).unwrap().center().y < visual.debug_bounds(dev).unwrap().center().y);
        visual.simulate_mouse_up(pressed, MouseButton::Left, Default::default());
        visual.run_until_parked();
        window
            .read_with(visual, |shell, _| {
                assert!(
                    shell.paseo_agent_opens.is_empty(),
                    "releasing over another node must not open it: {:?}",
                    shell.paseo_agent_opens.iter().map(|t| &t.server_id).collect::<Vec<_>>()
                );
            })
            .unwrap();
        // A click on a row opens that node's host, though its agent id is shared.
        let at = visual.debug_bounds(other).unwrap().center();
        visual.simulate_click(at, Default::default());
        visual.run_until_parked();
        window
            .read_with(visual, |shell, _| {
                let last = shell.paseo_agent_opens.last().expect("opened");
                assert_eq!((last.server_id.as_str(), last.agent_id.as_str()), ("other", "x"));
            })
            .unwrap();
    }
    #[gpui::test]
    fn cross_host_rows_go_with_the_parents_open_tab(cx: &mut TestAppContext) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("mac", &serde_json::json!({"id":"p","cwd":"/a"}))
            .unwrap();
        let registered = store
            .sync_remote_summaries(
                &project,
                &[
                    serde_json::json!({"id":"root","title":"Root","harness":"codex"}),
                    serde_json::json!({"id":"other","title":"Other","harness":"codex"}),
                ],
            )
            .unwrap();
        let (root, other) = (registered[0].summary.id, registered[1].summary.id);
        let window = paseo_shell(cx, store, &project.key, root);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let tree = serde_json::json!({
            "root": {"serverId": "mac", "agentId": "root"},
            "children": [{
                "serverId": "dev", "hostLabel": "Host dev", "agentId": "far", "title": "Far",
                "cwd": "/w", "repoName": "w", "status": "running", "updatedAt": 5, "labeledChild": true,
            }],
            "counts": {"total": 1, "active": 1, "running": 1},
        });
        window
            .update(visual, |shell, window, cx| {
                shell.open(root, window, cx);
                let view = shell.sessions[&root].clone();
                view.update(cx, |view, cx| view.set_descendants_for_test(tree, cx));
            })
            .unwrap();
        window
            .update(visual, |shell, _, cx| {
                shell.refresh_sidebar_structure(cx);
                assert_eq!(shell.rails.virtuals[&root].len(), 1);
            })
            .unwrap();
        // The parent's tab closes: its cached tree must not keep its rows.
        window
            .update(visual, |shell, window, cx| {
                shell.open(other, window, cx);
                shell.close_pane(root, window, cx);
                assert!(!shell.workspace.open_sessions().contains(&root));
                assert!(shell.sessions.contains_key(&root), "its view is still cached");
                shell.refresh_sidebar_structure(cx);
                assert!(shell.rails.virtuals.is_empty(), "no rows from a closed parent's old tree");
            })
            .unwrap();
    }
    #[gpui::test]
    fn the_panel_offers_to_fold_back_even_with_few_children(cx: &mut TestAppContext) {
        let (window, root, _) = many_children_shell(cx, 0);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let node = |agent: &str, status: &str, at: u64| {
            serde_json::json!({
                "serverId": "mac", "hostLabel": "Mac", "agentId": agent, "title": agent,
                "cwd": "/many", "repoName": "many", "status": status, "updatedAt": at,
            })
        };
        let tree = serde_json::json!({
            "root": {"serverId": "mac", "agentId": "root"},
            "children": [node("run", "running", 9), node("d1", "done", 3), node("d2", "done", 2), node("d3", "done", 1)],
            "counts": {"total": 4, "active": 4, "running": 1, "done": 3},
        });
        for show_all in [false, true] {
            window
                .update(visual, |shell, _, cx| {
                    shell.sessions[&root].update(cx, |view, cx| {
                        view.set_descendants_for_test(tree.clone(), cx);
                        view.set_panel_show_all_for_test(show_all, cx);
                    });
                })
                .unwrap();
            visual.run_until_parked();
            visual.refresh().unwrap();
            assert!(
                visual.debug_bounds("paseo-descendants-more").is_some(),
                "a way to fold and unfold, with show_all {show_all}"
            );
        }
    }
    #[gpui::test]
    fn paseo_remote_hierarchy_keeps_children_under_their_parent_in_every_layout(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project(
                "paseo-hierarchy",
                &serde_json::json!({"id":"p","cwd":"/fixture"}),
            )
            .unwrap();
        let rows = [
            serde_json::json!({"id":"child","title":"Research child","harness":"codex","paseoParentAgentId":"root","pinned":false}),
            serde_json::json!({"id":"root","title":"Workspace","harness":"codex","pinned":true}),
        ];
        let registered = store.sync_remote_summaries(&project, &rows).unwrap();
        let (child, root) = (registered[0].summary.id, registered[1].summary.id);
        let summaries = store.sessions().unwrap();
        let mut state = Workspace::default();
        state.add_project(&project.key);
        state.open(root);
        state.preferences.extra.insert(
            crate::paseo_host::PROJECT_SELECTION.into(),
            serde_json::json!({}),
        );
        crate::paseo_host::restrict_workspace(&mut state);
        let saved = serde_json::to_string(&state).unwrap();
        let store = Arc::new(Mutex::new(store));
        let window =
            cx.add_window(move |_, cx| Shell::new(store, summaries, project.key, Some(saved), cx));
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        static ROOT_SELECTOR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        static CHILD_SELECTOR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        static TOGGLE_SELECTOR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let root_selector = ROOT_SELECTOR
            .get_or_init(|| format!("sidebar-session-{root}"))
            .as_str();
        let child_selector = CHILD_SELECTOR
            .get_or_init(|| format!("sidebar-session-{child}"))
            .as_str();
        let toggle_selector = TOGGLE_SELECTOR
            .get_or_init(|| format!("sidebar-rail-toggle-{root}"))
            .as_str();
        for (classic, status, compact) in [
            (false, false, false),
            (false, false, true),
            (false, true, false),
            (true, false, false),
            (true, true, false),
        ] {
            window
                .update(visual, |shell, _, cx| {
                    shell.workspace.classic_layout = classic;
                    shell.workspace.compact_session_cards = compact;
                    shell.workspace.preferences.extra.insert(
                        "paseo_group".into(),
                        serde_json::json!(if status { "status" } else { "project" }),
                    );
                    shell.rails.paseo_disclosures.clear();
                    shell.invalidate_chrome(cx);
                    shell.refresh_sidebar_structure(cx);
                    assert_eq!(shell.started_by.get(&child), Some(&root));
                    assert!(shell.rails.children.contains(&child));
                    let top: Vec<_> = shell
                        .sidebar_list
                        .rows
                        .iter()
                        .filter_map(|row| match row {
                            Row::Session(id)
                            | Row::GroupedSession { id, .. }
                            | Row::ClassicGroupMember { id, .. } => Some(*id),
                            _ => None,
                        })
                        .collect();
                    assert!(top.contains(&root));
                    assert!(
                        !top.contains(&child),
                        "child must not be an independent sidebar row"
                    );
                })
                .unwrap();
            visual.run_until_parked();
            visual.refresh().unwrap();
            let parent_bounds = visual
                .debug_bounds(root_selector)
                .expect("workspace is visible");
            // Clicking or opening a parent must keep its children collapsed by default.
            assert!(
                visual.debug_bounds(child_selector).is_none(),
                "child rail must stay collapsed by default even when parent is active"
            );
            window
                .read_with(visual, |shell, cx| {
                    assert!(!shell.sidebar_navigation_ids(cx).contains(&child));
                })
                .unwrap();
            visual.simulate_click(parent_bounds.center(), Default::default());
            visual.run_until_parked();
            visual.refresh().unwrap();
            assert!(
                visual.debug_bounds(child_selector).is_none(),
                "clicking the parent row must not auto-expand children"
            );

            // Expanding explicitly via the chevron toggle reveals the child nested underneath.
            let toggle = visual
                .debug_bounds(toggle_selector)
                .expect("parent has a separate control to expand its children");
            visual.simulate_mouse_move(toggle.center(), None, Default::default());
            visual.refresh().unwrap();
            assert_eq!(visual.debug_bounds(toggle_selector), Some(toggle));
            visual.simulate_click(toggle.center(), Default::default());
            visual.run_until_parked();
            visual.refresh().unwrap();
            let parent_bounds = visual
                .debug_bounds(root_selector)
                .expect("workspace is visible");
            let child_bounds = visual
                .debug_bounds(child_selector)
                .expect("child rail is expanded after clicking toggle");
            assert!(child_bounds.left() > parent_bounds.left());
            assert!(child_bounds.top() >= parent_bounds.bottom());

            visual.simulate_click(child_bounds.center(), Default::default());
            visual.run_until_parked();
            let toggle = visual
                .debug_bounds(toggle_selector)
                .expect("parent has a separate control to collapse its children");
            visual.simulate_mouse_move(toggle.center(), None, Default::default());
            visual.refresh().unwrap();
            assert_eq!(visual.debug_bounds(toggle_selector), Some(toggle));
            visual.simulate_click(toggle.center(), Default::default());
            visual.run_until_parked();
            visual.refresh().unwrap();
            window
                .read_with(visual, |shell, cx| {
                    assert_eq!(shell.workspace.active, Some(child));
                    assert!(!shell.sidebar_navigation_ids(cx).contains(&child));
                })
                .unwrap();
            assert!(visual.debug_bounds(child_selector).is_none());

            let parent = visual.debug_bounds(root_selector).unwrap();
            visual.simulate_click(parent.center(), Default::default());
            visual.run_until_parked();
            visual.refresh().unwrap();
            assert!(visual.debug_bounds(child_selector).is_none());
            window
                .read_with(visual, |shell, _| {
                    assert_eq!(shell.workspace.active, Some(root));
                })
                .unwrap();

            let toggle = visual.debug_bounds(toggle_selector).unwrap();
            visual.simulate_click(toggle.center(), Default::default());
            visual.run_until_parked();
            visual.refresh().unwrap();
            assert!(visual.debug_bounds(child_selector).is_some());
        }
        window
            .update(visual, |shell, _, cx| {
                shell.workspace.classic_layout = false;
                shell
                    .workspace
                    .preferences
                    .extra
                    .insert("paseo_group".into(), serde_json::json!("project"));
                shell.query = "research child".into();
                shell.invalidate_chrome(cx);
                shell.refresh_sidebar_structure(cx);
                assert!(
                    !shell.rails.children.contains(&child),
                    "search must keep a matching child reachable when its parent is filtered out"
                );
                assert!(
                    shell
                        .sidebar_list
                        .rows
                        .iter()
                        .any(|row| matches!(row, Row::Subagent { id, .. } if *id == child))
                );
            })
            .unwrap();
    }
    #[gpui::test]
    fn paseo_status_grouping_keeps_pinned_sessions_visible_when_done_collapses(
        cx: &mut TestAppContext,
    ) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project(
                "paseo-pins",
                &serde_json::json!({"id":"p","cwd":"/fixture"}),
            )
            .unwrap();
        let registered = store.sync_remote_summaries(&project, &[
            serde_json::json!({"id":"root","title":"Pinned workspace","harness":"codex","pinned":true}),
            serde_json::json!({"id":"child","title":"Nested child","harness":"codex","paseoParentAgentId":"root"}),
            serde_json::json!({"id":"done","title":"Unpinned done","harness":"codex"}),
        ]).unwrap();
        let (root, child, done) = (
            registered[0].summary.id,
            registered[1].summary.id,
            registered[2].summary.id,
        );
        let summaries = store.sessions().unwrap();
        let mut state = Workspace::default();
        state.add_project(&project.key);
        state.open(root);
        state.preferences.extra.insert(
            crate::paseo_host::PROJECT_SELECTION.into(),
            serde_json::json!({}),
        );
        crate::paseo_host::restrict_workspace(&mut state);
        let saved = serde_json::to_string(&state).unwrap();
        let window = cx.add_window(move |_, cx| {
            Shell::new(
                Arc::new(Mutex::new(store)),
                summaries,
                project.key,
                Some(saved),
                cx,
            )
        });
        for classic in [false, true] {
            for collapsed in [true, false] {
                for grouping in ["status", "project", "status"] {
                    window
                        .update(cx, |shell, _, cx| {
                            shell.workspace.classic_layout = classic;
                            shell.workspace.preferences.extra.insert(
                                "paseo_done_collapsed".into(),
                                serde_json::json!(collapsed),
                            );
                            shell.change_session_filter(&format!("paseo-group:{grouping}"), cx);
                            shell.refresh_sidebar_structure(cx);
                            let rows = &shell.sidebar_list.rows;
                            let positions = |id| {
                                rows.iter()
                                    .enumerate()
                                    .filter_map(|(ix, row)| match row {
                                        Row::Session(value)
                                        | Row::GroupedSession { id: value, .. }
                                        | Row::ClassicGroupMember { id: value, .. }
                                            if *value == id =>
                                        {
                                            Some(ix)
                                        }
                                        _ => None,
                                    })
                                    .collect::<Vec<_>>()
                            };
                            assert_eq!(
                                positions(root).len(),
                                1,
                                "pins remain visible exactly once across grouping switches"
                            );
                            assert!(positions(child).is_empty(), "sub agents stay nested");
                            let pin_header = rows
                                .iter()
                                .position(|row| {
                                    matches!(row, Row::Pinned | Row::Group(Entry::Pinned { .. }))
                                })
                                .expect("pinned section remains available");
                            assert!(pin_header < positions(root)[0]);
                            if grouping == "status" {
                                assert_eq!(positions(done).is_empty(), collapsed);
                                assert!(rows.iter().any(|row| matches!(
                                    row,
                                    Row::Status(crate::paseo_host::StatusBucket::Done, 1)
                                )));
                            }
                        })
                        .unwrap();
                }
            }
        }
    }
    #[gpui::test]
    fn focused_navigation_trailing_items_share_the_filter_axis(cx: &mut TestAppContext) {
        let (window, _, _) = super::super::tests::window(cx);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        for count in [0, 128] {
            window
                .update(visual, |shell, _, cx| {
                    shell.note_count = Some(count);
                    shell.notify_sidebar(cx);
                })
                .unwrap();
            visual.run_until_parked();
            let axis = visual
                .debug_bounds("sidebar-filter-button")
                .unwrap()
                .center()
                .x;
            for selector in [
                "sidebar-navigation-trailing-New",
                "sidebar-navigation-trailing-Notes",
            ] {
                let trailing = visual.debug_bounds(selector).unwrap();
                assert_eq!(trailing.center().x, axis, "{selector} with {count} notes");
            }
        }
    }
    #[gpui::test]
    fn focused_search_sits_beside_sidebar_options(cx: &mut TestAppContext) {
        let (window, _, _) = super::super::tests::window(cx);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("sidebar-search-field").is_none());
        let search = visual.debug_bounds("sidebar-search-button").unwrap();
        let options = visual.debug_bounds("sidebar-options").unwrap();
        assert!(search.right() <= options.left());
        assert!((search.center().y - options.center().y).abs() <= px(1.));
        visual.simulate_click(search.center(), Default::default());
        visual.run_until_parked();
        window
            .update(visual, |shell, _, _| assert!(shell.app_search.is_some()))
            .unwrap();
    }

    #[gpui::test]
    fn focused_new_session_leads_navigation_and_marks_blank_sessions(cx: &mut TestAppContext) {
        let (window, _, active) = super::super::tests::window(cx);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        let new = visual.debug_bounds("sidebar-navigation-New").unwrap();
        let inbox = visual.debug_bounds("sidebar-navigation-Inbox").unwrap();
        assert!(new.bottom() <= inbox.top());
        let selected = |visual: &mut gpui::VisualTestContext| {
            window
                .update(visual, |shell, _, cx| shell.active_session_is_blank(cx))
                .unwrap()
        };
        window
            .update(visual, |shell, _, cx| {
                assert_eq!(shell.workspace.active, Some(active));
                assert!(!shell.session_metadata(active, cx).summary.has_messages);
            })
            .unwrap();
        assert!(selected(visual));
        visual.simulate_click(inbox.center(), Default::default());
        visual.run_until_parked();
        assert!(!selected(visual), "Inbox takes the highlight");
        window
            .update(visual, |shell, w, cx| {
                shell.close_app_view(w, cx);
                shell.sessions[&active]
                    .update(cx, |session, _| session.summary.has_messages = true);
            })
            .unwrap();
        visual.run_until_parked();
        assert!(!selected(visual), "a conversation is not a new session");
        window
            .update(visual, |shell, _, cx| {
                shell.workspace.classic_layout = true;
                shell.invalidate_chrome(cx);
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("sidebar-navigation-New").is_none());
    }

    #[gpui::test]
    fn sidebar_options_switch_card_heights_and_persist_without_loading_history(
        cx: &mut TestAppContext,
    ) {
        let (window, _, _) = super::super::tests::window(cx);
        let (id, loaded) = window
            .update(cx, |shell, _, cx| {
                let mut summary = locked(&shell.store)
                    .unwrap()
                    .create("codex", "/work/monocode")
                    .unwrap();
                summary.has_messages = true;
                summary.title =
                    "A detailed session with a long title that must stay inside its card".into();
                let id = summary.id;
                shell.session_details.insert(
                    id,
                    monocode_core::store::MobileSessionMetadata {
                        model: Some("gpt-6.1-sol".into()),
                        branch: Some("feature/session-cards".into()),
                        ..Default::default()
                    },
                );
                shell.session_summaries.insert(id, summary);
                shell.order.insert(0, id);
                shell.notify_sidebar(cx);
                (id, shell.sessions.len())
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let selector: &'static str = Box::leak(format!("sidebar-session-{id}").into_boxed_str());
        let model_selector: &'static str =
            Box::leak(format!("session-model-{id}").into_boxed_str());
        let workspace_selector: &'static str =
            Box::leak(format!("session-workspace-{id}").into_boxed_str());
        let title_selector: &'static str =
            Box::leak(format!("session-title-{id}").into_boxed_str());
        for boxy in [false, true] {
            window
                .update(visual, |shell, _, cx| {
                    shell.workspace.new_layout_boxy = boxy;
                    shell.layout_changed(cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert_eq!(visual.debug_bounds(selector).unwrap().size.height, px(32.));
            let options = visual.debug_bounds("sidebar-options").unwrap();
            visual.simulate_click(options.center(), Default::default());
            visual.run_until_parked();
            let compact = visual
                .debug_bounds("menu-action-compact-session-cards")
                .unwrap();
            visual.simulate_click(compact.center(), Default::default());
            visual.run_until_parked();
            let row = visual.debug_bounds(selector).unwrap();
            assert_eq!(row.size.height, px(60.));
            let model = visual.debug_bounds(model_selector).unwrap();
            let workspace = visual.debug_bounds(workspace_selector).unwrap();
            let title = visual.debug_bounds(title_selector).unwrap();
            assert!(row.top() <= title.top() && title.bottom() <= workspace.top());
            assert_eq!(model.center().y, workspace.center().y);
            assert!(workspace.right() <= model.left());
            assert!(workspace.bottom() <= row.bottom());
            assert!(
                model.right() <= row.right()
                    && workspace.right() <= row.right()
                    && title.right() <= row.right()
            );
            window
                .update(visual, |shell, _, _| {
                    assert_eq!(shell.sessions.len(), loaded);
                    assert!(!shell.sessions.contains_key(&id));
                    let saved = shell.latest_state.lock().unwrap().clone();
                    let restored = Workspace::restore(Some(&saved), &[], "/work/monocode");
                    assert!(!restored.compact_session_cards);
                })
                .unwrap();
            // Switches keep the popover open for more choices.
            let compact = visual
                .debug_bounds("menu-action-compact-session-cards")
                .unwrap();
            visual.simulate_click(compact.center(), Default::default());
            visual.run_until_parked();
            assert_eq!(visual.debug_bounds(selector).unwrap().size.height, px(32.));
            assert!(visual.debug_bounds(model_selector).is_none());
            visual.simulate_click(options.center(), Default::default());
            visual.run_until_parked();
        }
    }

    #[gpui::test]
    fn sidebar_visibility_switches_stay_open_preserve_notes_and_survive_restart(
        cx: &mut TestAppContext,
    ) {
        let (window, _, _) = super::super::tests::window(cx);
        window
            .update(cx, |shell, w, cx| shell.open_notes(w, cx))
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        let options = visual.debug_bounds("sidebar-options").unwrap();
        visual.simulate_click(options.center(), Default::default());
        visual.run_until_parked();
        window
            .update(visual, |shell, _, cx| {
                let menu = shell.menu.as_ref().unwrap().menu.read(cx);
                let bounds = menu.surface_region().get().unwrap();
                assert_eq!(bounds.left(), options.left());
                assert_eq!(bounds.size.width, px(184.));
            })
            .unwrap();
        let search = visual.debug_bounds("menu-action-sidebar-search").unwrap();
        let notes = visual.debug_bounds("menu-action-sidebar-notes").unwrap();
        assert!(search.bottom() <= notes.top());
        let automations = visual
            .debug_bounds("menu-action-sidebar-automations")
            .unwrap();
        let inbox = visual.debug_bounds("menu-action-sidebar-inbox").unwrap();
        let monos = visual.debug_bounds("menu-action-sidebar-monos").unwrap();
        let activity = visual.debug_bounds("menu-action-sidebar-activity").unwrap();
        let compact = visual
            .debug_bounds("menu-action-compact-session-cards")
            .unwrap();
        assert!(notes.bottom() <= automations.top() && automations.bottom() <= inbox.top());
        assert!(inbox.bottom() <= monos.top() && monos.bottom() <= activity.top());
        assert!(
            activity.bottom() < compact.top(),
            "a divider separates Compact view"
        );
        for (action, navigation) in [
            ("menu-action-sidebar-search", "sidebar-search-button"),
            ("menu-action-sidebar-notes", "sidebar-navigation-Notes"),
            (
                "menu-action-sidebar-automations",
                "sidebar-navigation-Automations",
            ),
            ("menu-action-sidebar-inbox", "sidebar-navigation-Inbox"),
            ("menu-action-sidebar-monos", "new-mono"),
        ] {
            assert!(visual.debug_bounds(navigation).is_some());
            let row = visual.debug_bounds(action).unwrap();
            visual.simulate_click(row.center(), Default::default());
            visual.run_until_parked();
            assert!(visual.debug_bounds(navigation).is_none());
            assert!(
                visual
                    .debug_bounds("menu-action-compact-session-cards")
                    .is_some()
            );
        }
        window
            .update(visual, |shell, _, cx| {
                assert_eq!(shell.active_app_view, Some(app_views::AppView::Notes));
                assert!(shell.notes.is_some());
                assert!(
                    shell.workspace.preferences.notes,
                    "hiding the shortcut leaves Notes enabled"
                );
                let menu = shell.menu.as_ref().unwrap().menu.read(cx);
                for id in [
                    "sidebar-search",
                    "sidebar-notes",
                    "sidebar-automations",
                    "sidebar-inbox",
                    "sidebar-monos",
                ] {
                    assert_eq!(menu.toggle_state(id), Some(false));
                }
                assert!(!cx.global::<crate::settings::Preferences>().monos);
                let saved = shell.latest_state.lock().unwrap().clone();
                let restored = Workspace::restore(Some(&saved), &[], "/work/monocode");
                assert!(!restored.sidebar_search_visible);
                assert!(!restored.sidebar_notes_visible);
                assert!(!restored.sidebar_automations_visible);
                assert!(!restored.sidebar_inbox_visible);
                assert!(!restored.preferences.monos);
            })
            .unwrap();
        for (action, navigation) in [
            ("menu-action-sidebar-search", "sidebar-search-button"),
            ("menu-action-sidebar-notes", "sidebar-navigation-Notes"),
            (
                "menu-action-sidebar-automations",
                "sidebar-navigation-Automations",
            ),
            ("menu-action-sidebar-inbox", "sidebar-navigation-Inbox"),
            ("menu-action-sidebar-monos", "new-mono"),
        ] {
            let row = visual.debug_bounds(action).unwrap();
            visual.simulate_click(row.center(), Default::default());
            visual.run_until_parked();
            assert!(visual.debug_bounds(navigation).is_some());
        }
        visual.simulate_click(options.center(), Default::default());
        visual.run_until_parked();
        window
            .update(visual, |shell, w, cx| {
                shell.open_settings(crate::settings::Section::Monos, w, cx)
            })
            .unwrap();
        visual.run_until_parked();
        let toggle = visual
            .debug_bounds("settings-toggle-monos-enabled")
            .unwrap();
        visual.simulate_click(toggle.center(), Default::default());
        visual.run_until_parked();
        window
            .update(visual, |shell, w, cx| {
                assert!(!shell.workspace.preferences.monos);
                shell.close_settings(w, cx);
            })
            .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("new-mono").is_none());
        let options = visual.debug_bounds("sidebar-options").unwrap();
        visual.simulate_click(options.center(), Default::default());
        visual.run_until_parked();
        window
            .update(visual, |shell, _, cx| {
                let menu = shell.menu.as_ref().unwrap().menu.read(cx);
                assert_eq!(menu.toggle_state("sidebar-monos"), Some(false));
            })
            .unwrap();
    }

    #[gpui::test]
    fn activity_visibility_switch_preserves_agents_and_survives_restart(cx: &mut TestAppContext) {
        let (window, a, b) = super::super::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                for id in [a, b] {
                    shell.sessions[&id].update(cx, |session, _| session.busy = true);
                }
                shell.invalidate_chrome(cx);
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        for boxy in [false, true] {
            window
                .update(visual, |shell, _, cx| {
                    shell.workspace.new_layout_boxy = boxy;
                    shell.layout_changed(cx);
                })
                .unwrap();
            visual.run_until_parked();
            assert!(visual.debug_bounds("sidebar-activity-card").is_some());
            let options = visual.debug_bounds("sidebar-options").unwrap();
            visual.simulate_click(options.center(), Default::default());
            visual.run_until_parked();
            let activity = visual.debug_bounds("menu-action-sidebar-activity").unwrap();
            visual.simulate_click(activity.center(), Default::default());
            visual.run_until_parked();
            assert!(visual.debug_bounds("sidebar-activity-card").is_none());
            window
                .update(visual, |shell, _, cx| {
                    assert!(shell.workspace.preferences.working_agents);
                    for id in [a, b] {
                        assert!(shell.sessions[&id].read(cx).responding());
                    }
                    let menu = shell.menu.as_ref().unwrap().menu.read(cx);
                    assert_eq!(menu.toggle_state("sidebar-activity"), Some(false));
                    let saved = shell.latest_state.lock().unwrap().clone();
                    let restored = Workspace::restore(Some(&saved), &[], "/work/monocode");
                    assert!(!restored.sidebar_activity_visible);
                })
                .unwrap();
            let activity = visual.debug_bounds("menu-action-sidebar-activity").unwrap();
            visual.simulate_click(activity.center(), Default::default());
            visual.run_until_parked();
            assert!(visual.debug_bounds("sidebar-activity-card").is_some());
            window
                .update(visual, |shell, _, _| {
                    let saved = shell.latest_state.lock().unwrap().clone();
                    let restored = Workspace::restore(Some(&saved), &[], "/work/monocode");
                    assert!(restored.sidebar_activity_visible);
                })
                .unwrap();
            visual.simulate_click(options.center(), Default::default());
            visual.run_until_parked();
        }
        window
            .update(visual, |shell, _, cx| {
                shell.workspace.preferences.working_agents = false;
                shell.invalidate_chrome(cx);
            })
            .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("sidebar-activity-card").is_none());
    }

    #[gpui::test]
    fn scroll_and_hover_redraws_reuse_the_sidebar_index(cx: &mut TestAppContext) {
        let (window, _, _) = super::super::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                shell.refresh_sidebar_structure(cx);
                let rebuilds = shell.sidebar_list.structural_rebuilds;
                for _ in 0..100 {
                    // This is the path used by scroll/hover redraws: visible
                    // cards refresh, while membership/order stays cached.
                    shell.refresh_sidebar_structure(cx);
                }
                assert_eq!(shell.sidebar_list.structural_rebuilds, rebuilds);
                shell.sidebar_list.invalidate_structure();
                shell.refresh_sidebar_structure(cx);
                assert_eq!(shell.sidebar_list.structural_rebuilds, rebuilds + 1);
                // Time expiry is a content refresh, not navigation: retain
                // the user's position instead of snapping back to the active row.
                shell.sidebar_list.state.scroll_to(gpui::ListOffset {
                    item_ix: 1,
                    offset_in_item: px(5.),
                });
                let offset = shell.sidebar_list.state.logical_scroll_top();
                shell.sidebar_list.indexed_minute = 0;
                shell.refresh_sidebar_structure(cx);
                let refreshed = shell.sidebar_list.state.logical_scroll_top();
                assert_eq!(refreshed.item_ix, offset.item_ix);
                assert_eq!(refreshed.offset_in_item, offset.offset_in_item);
                assert_eq!(shell.sidebar_list.structural_rebuilds, rebuilds + 2);
                // Scope changes are also detected without a notification hook.
                shell.query.push_str("unmatched-session-query");
                shell.refresh_sidebar_structure(cx);
                assert_eq!(shell.sidebar_list.structural_rebuilds, rebuilds + 3);
                assert!(shell.sidebar_list.rows.contains(&super::Row::Empty));
            })
            .unwrap();
    }

    #[gpui::test]
    fn large_project_only_lays_out_nearby_session_cards(cx: &mut TestAppContext) {
        let (window, _, _) = super::super::tests::window(cx);
        let started = std::time::Instant::now();
        let (first, last) = window
            .update(cx, |shell, window, cx| {
                let mut summaries = Vec::new();
                {
                    let store = locked(&shell.store).unwrap();
                    for i in 0..1000 {
                        let mut summary = store.create("codex", "/work/many-sessions").unwrap();
                        summary.title =
                            format!("Session {i}: {}", "A long conversation title 🙂 ".repeat(4));
                        summary.has_messages = true;
                        summaries.push(summary);
                    }
                }
                let first = summaries.last().unwrap().id;
                let last = summaries[0].id;
                for summary in summaries {
                    shell.order.push(summary.id);
                    shell.session_summaries.insert(summary.id, summary);
                }
                shell.workspace.open(first);
                shell.select_project("/work/many-sessions".into(), window, cx);
                (first, last)
            })
            .unwrap();
        cx.refresh().unwrap();
        window
            .update(cx, |shell, _, cx| {
                let laid_out = shell
                    .session_row_bounds
                    .values()
                    .filter(|slot| slot.get().is_some())
                    .count();
                eprintln!(
                    "1,000-session project: {laid_out} laid-out cards, {:?} setup + first frame",
                    started.elapsed()
                );
                assert!(laid_out > 0);
                assert!(
                    shell.sessions.len() < 10,
                    "scrolling the sidebar must not construct off-screen conversations"
                );
                assert!(
                    laid_out < 80,
                    "off-screen session cards should not be laid out: {laid_out}"
                );
                assert!(shell.session_row_bounds[&first].get().is_some());
                assert!(shell.session_row_bounds[&last].get().is_none());
                shell.sidebar_list.state.scroll_to_end();
                shell.sidebar_frame.update(cx, |_, cx| cx.notify());
            })
            .unwrap();
        cx.refresh().unwrap();
        window
            .update(cx, |shell, _, cx| {
                assert!(
                    shell.session_row_bounds[&first].get().is_none(),
                    "scrolled-away cards cannot remain hit targets"
                );
                assert!(
                    shell.session_row_bounds[&last].get().is_some(),
                    "the oldest conversation is reachable"
                );
                let members = shell.sidebar_session_ids(cx);
                shell.groups.insert(
                    "/work/many-sessions".into(),
                    monocode_core::session_groups::Groups {
                        folders: vec![monocode_core::session_groups::Folder {
                            id: "large-folder".into(),
                            name: "All history".into(),
                            session_ids: members,
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                );
                shell.notify_sidebar(cx);
            })
            .unwrap();
        cx.refresh().unwrap();
        window
            .update(cx, |shell, _, _| {
                let laid_out = shell
                    .session_row_bounds
                    .values()
                    .filter(|slot| slot.get().is_some())
                    .count();
                assert!(
                    laid_out > 0 && laid_out < 80,
                    "expanded folders must also be virtualized: {laid_out}"
                );
                shell.sidebar_list.state.scroll_to_end();
            })
            .unwrap();
        cx.refresh().unwrap();
        let offset = window
            .update(cx, |shell, window, cx| {
                // Resolve scroll_to_end's end sentinel before checking selection.
                let offset = shell.sidebar_list.state.logical_scroll_top();
                shell.open(first - 1, window, cx);
                offset
            })
            .unwrap();
        cx.refresh().unwrap();
        window
            .update(cx, |shell, _, _| {
                // Like the Tauri sidebar, selecting a session (e.g. from a
                // title tab) leaves the user's scroll position alone.
                let after = shell.sidebar_list.state.logical_scroll_top();
                assert_eq!(
                    (after.item_ix, after.offset_in_item),
                    (offset.item_ix, offset.offset_in_item)
                );
                assert!(shell.session_row_bounds[&(first - 1)].get().is_none());
            })
            .unwrap();
    }

    #[test]
    fn sidebar_dates_use_local_calendar_days_and_match_the_tauri_sections() {
        let ms = |day, hour, minute| {
            chrono::Local
                .with_ymd_and_hms(2026, 10, day, hour, minute, 0)
                .single()
                .unwrap()
                .timestamp_millis() as u64
        };
        let now = ms(20, 0, 5);
        assert_eq!(age_label(ms(20, 0, 1), now), "Today");
        assert_eq!(age_label(ms(19, 23, 59), now), "Yesterday");
        assert_eq!(age_label(ms(14, 0, 0), now), "Last 7 days");
        assert_eq!(age_label(ms(13, 23, 59), now), "Older");
        assert_eq!(age_label(0, now), "Older");
        // A local calendar day remains Yesterday across daylight-saving changes.
        assert_eq!(age_label(ms(25, 0, 1), ms(26, 0, 5)), "Yesterday");
    }

    #[gpui::test]
    fn paseo_collapsed_parent_shows_child_status_badge_in_every_layout(cx: &mut TestAppContext) {
        use crate::paseo_host::StatusBucket;
        cx.update(|cx| cx.set_reduce_motion(true));
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project(
                "paseo-badges",
                &serde_json::json!({"id":"p","cwd":"/fixture"}),
            )
            .unwrap();
        let rows = [
            serde_json::json!({"id":"c1","title":"Child one","harness":"codex","paseoParentAgentId":"root"}),
            serde_json::json!({"id":"c2","title":"Child two","harness":"codex","paseoParentAgentId":"root"}),
            serde_json::json!({"id":"c3","title":"Child three","harness":"codex","paseoParentAgentId":"root"}),
            serde_json::json!({"id":"root","title":"Workspace","harness":"codex","pinned":false}),
        ];
        let registered = store.sync_remote_summaries(&project, &rows).unwrap();
        let kids = [
            registered[0].summary.id,
            registered[1].summary.id,
            registered[2].summary.id,
        ];
        let root = registered[3].summary.id;
        let summaries = store.sessions().unwrap();
        let mut state = Workspace::default();
        state.add_project(&project.key);
        state.open(root);
        state.preferences.extra.insert(
            crate::paseo_host::PROJECT_SELECTION.into(),
            serde_json::json!({}),
        );
        crate::paseo_host::restrict_workspace(&mut state);
        let saved = serde_json::to_string(&state).unwrap();
        let store = Arc::new(Mutex::new(store));
        let window =
            cx.add_window(move |_, cx| Shell::new(store, summaries, project.key, Some(saved), cx));
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        let badge_selector = leak(format!("sidebar-rail-badge-{root}"));
        let toggle_selector = leak(format!("sidebar-rail-toggle-{root}"));
        let title_selector = leak(format!("session-title-{root}"));
        let child_selector = leak(format!("sidebar-session-{}", kids[0]));
        // (classic, status grouping, compact, parent inside a folder)
        for (classic, status, compact, folder) in [
            (false, false, false, false),
            (false, false, true, false),
            (false, true, false, false),
            (false, true, true, false),
            (true, false, false, false),
            (true, true, false, false),
            (false, false, false, true),
            (true, false, false, true),
        ] {
            window
                .update(visual, |shell, _, cx| {
                    shell.workspace.classic_layout = classic;
                    shell.workspace.compact_session_cards = compact;
                    shell.workspace.preferences.extra.insert(
                        "paseo_group".into(),
                        serde_json::json!(if status { "status" } else { "project" }),
                    );
                    shell.groups.remove(&shell.workspace.project);
                    if folder {
                        shell.groups.insert(
                            shell.workspace.project.clone(),
                            monocode_core::session_groups::Groups {
                                folders: vec![monocode_core::session_groups::Folder {
                                    id: "badge-folder".into(),
                                    name: "Folder".into(),
                                    session_ids: vec![root],
                                    ..Default::default()
                                }],
                                ..Default::default()
                            },
                        );
                    }
                    shell.rails.paseo_disclosures.clear();
                    for kid in kids {
                        shell
                            .remote_details
                            .insert(kid, serde_json::json!({"bucket":"done"}));
                    }
                    shell.invalidate_chrome(cx);
                    shell.refresh_sidebar_structure(cx);
                })
                .unwrap();
            visual.run_until_parked();
            visual.refresh().unwrap();
            let layout =
                format!("classic={classic} status={status} compact={compact} folder={folder}");
            // Active parent starts collapsed by default, showing the status badge right away.
            assert!(visual.debug_bounds(child_selector).is_none(), "{layout}");
            assert!(
                visual.debug_bounds(badge_selector).is_some(),
                "collapsed-by-default parent shows badge immediately: {layout}"
            );
            // Expanding via toggle hides the badge and reveals children; collapsing restores badge.
            let toggle = visual
                .debug_bounds(toggle_selector)
                .unwrap_or_else(|| panic!("toggle present: {layout}"));
            visual.simulate_click(toggle.center(), Default::default());
            visual.run_until_parked();
            visual.refresh().unwrap();
            assert!(
                visual.debug_bounds(badge_selector).is_none(),
                "expanded parent shows no badge: {layout}"
            );
            let toggle = visual
                .debug_bounds(toggle_selector)
                .unwrap_or_else(|| panic!("toggle present while expanded: {layout}"));
            visual.simulate_click(toggle.center(), Default::default());
            visual.run_until_parked();
            visual.refresh().unwrap();
            assert!(visual.debug_bounds(child_selector).is_none(), "{layout}");
            let badge = visual
                .debug_bounds(badge_selector)
                .unwrap_or_else(|| panic!("badge shown when collapsed: {layout}"));
            let toggle = visual
                .debug_bounds(toggle_selector)
                .unwrap_or_else(|| panic!("toggle still present: {layout}"));
            let title = visual
                .debug_bounds(title_selector)
                .unwrap_or_else(|| panic!("title still present: {layout}"));
            assert!(badge.right() <= toggle.left(), "{layout}");
            assert!(title.size.width > px(20.), "{layout}");
            // The chevron stays pinned when hover swaps the row's suffix.
            visual.simulate_mouse_move(toggle.center(), None, Default::default());
            visual.refresh().unwrap();
            assert_eq!(
                visual.debug_bounds(toggle_selector),
                Some(toggle),
                "{layout}"
            );
            visual.simulate_mouse_move(gpui::point(px(900.), px(900.)), None, Default::default());
            visual.refresh().unwrap();

            let amber: gpui::Hsla = rgb(0xfbbf24).into();
            let red: gpui::Hsla = rgb(0xf87171).into();
            let teal: gpui::Hsla = rgb(0x2dd4bf).into();
            let accent = crate::theme::accent_color();
            let steps: [(&str, usize, &str, StatusBucket, gpui::Hsla, &str); 5] = [
                ("done", 0, "done", StatusBucket::Done, content(0.08), "3"),
                (
                    "running",
                    0,
                    "running",
                    StatusBucket::Working,
                    accent.opacity(0.15),
                    "1/3",
                ),
                (
                    "attention",
                    1,
                    "attention",
                    StatusBucket::Attention,
                    teal.opacity(0.14),
                    "1/3",
                ),
                (
                    "failed",
                    2,
                    "failed",
                    StatusBucket::Failed,
                    red.opacity(0.16),
                    "1/3",
                ),
                (
                    "needs_input",
                    0,
                    "needs_input",
                    StatusBucket::NeedsInput,
                    amber.opacity(0.16),
                    "1/3",
                ),
            ];
            for (_, kid, value, expected, fill, text) in steps {
                window
                    .update(visual, |shell, _, cx| {
                        shell
                            .remote_details
                            .insert(kids[kid], serde_json::json!({"bucket":value}));
                        shell.invalidate_chrome(cx);
                        shell.refresh_sidebar_structure(cx);
                    })
                    .unwrap();
                visual.run_until_parked();
                visual.refresh().unwrap();
                let badge = visual.debug_bounds(badge_selector).expect("badge repaints");
                window
                    .update(visual, |shell, window, cx| {
                        let summary = shell.child_rail_summary(&kids, cx);
                        assert_eq!(summary.total, 3, "{layout}");
                        assert_eq!(summary.highest_priority(), expected, "{layout} {value}");
                        assert_eq!(summary.compact_text(), text, "{layout} {value}");
                        let scale = window.scale_factor();
                        assert!(
                            window.painted_quads().iter().any(|quad| {
                                quad.background.as_solid() == Some(fill)
                                    && (quad.bounds.origin.x.0 / scale - f32::from(badge.origin.x))
                                        .abs()
                                        < 1.5
                                    && (quad.bounds.size.width.0 / scale
                                        - f32::from(badge.size.width))
                                    .abs()
                                        < 1.5
                            }),
                            "badge paints the {value} tint: {layout}"
                        );
                    })
                    .unwrap();
            }
            let active = window
                .read_with(visual, |shell, _| shell.workspace.active)
                .unwrap();
            let badge = visual.debug_bounds(badge_selector).unwrap();
            visual.simulate_click(badge.center(), Default::default());
            visual.run_until_parked();
            visual.refresh().unwrap();
            assert!(
                visual.debug_bounds(child_selector).is_some(),
                "badge click expands children: {layout}"
            );
            assert!(visual.debug_bounds(badge_selector).is_none(), "{layout}");
            assert_eq!(
                window
                    .read_with(visual, |shell, _| shell.workspace.active)
                    .unwrap(),
                active,
                "{layout}"
            );
        }
    }

    #[gpui::test]
    fn sidebar_horizontal_swipe_switches_projects_once_per_gesture(cx: &mut TestAppContext) {
        use gpui::{ScrollDelta, ScrollWheelEvent, TouchPhase, point};
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let summaries = store.sessions().unwrap();
        let mut state = Workspace::default();
        state.add_project("/work/proj-a");
        state.add_project("/work/proj-b");
        state.add_project("/work/proj-c");
        state.project = "/work/proj-a".into();
        let saved = serde_json::to_string(&state).unwrap();
        let store = Arc::new(Mutex::new(store));
        let window = cx.add_window(move |_, cx| {
            Shell::new(store, summaries, "/work/proj-a".into(), Some(saved), cx)
        });
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.refresh().unwrap();
        let sidebar = visual
            .debug_bounds("sidebar-content")
            .map(|bounds| bounds.center())
            .unwrap_or_else(|| point(px(120.), px(200.)));

        let wheel = |visual: &mut gpui::VisualTestContext, phase: TouchPhase, dx: f32, dy: f32| {
            visual.simulate_event(ScrollWheelEvent {
                position: sidebar,
                delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                modifiers: Default::default(),
                touch_phase: phase,
            });
            visual.run_until_parked();
        };

        // Vertical scroll with slight horizontal drift must NOT switch projects.
        wheel(visual, TouchPhase::Started, -6., -24.);
        wheel(visual, TouchPhase::Moved, -35., -40.);
        assert_eq!(
            window
                .read_with(visual, |s, _| s.workspace.project.clone())
                .unwrap(),
            "/work/proj-a"
        );

        // 1. Live 1:1 finger tracking left reveals proj-b right beside proj-a without committing yet.
        wheel(visual, TouchPhase::Started, -16., 0.);
        wheel(visual, TouchPhase::Moved, -70., 0.);
        window
            .read_with(visual, |s, cx| {
                assert_eq!(s.workspace.project, "/work/proj-a");
                let (offset, neighbor) = s.sidebar_carousel_layout(cx);
                assert!(
                    (offset - (-86.)).abs() < 1.,
                    "live 1:1 finger tracking offset={offset}"
                );
                let (path, nx) = neighbor.expect("adjacent project preview rendered beside active");
                assert_eq!(path, "/work/proj-b");
                assert!(nx > 0.);
            })
            .unwrap();

        // 2. Lifting fingers past 25% starts critically damped commit spring to proj-b,
        //    highlighting proj-b immediately and ignoring post-lift macOS momentum tail.
        wheel(visual, TouchPhase::Ended, 0., 0.);
        wheel(visual, TouchPhase::Moved, -90., 0.);
        wheel(visual, TouchPhase::Moved, -80., 0.);
        window
            .read_with(visual, |s, _| {
                assert_eq!(
                    s.project_slide
                        .as_ref()
                        .and_then(|sl| sl.commit_target.as_deref()),
                    Some("/work/proj-b")
                );
                assert_eq!(s.carousel_active_project(), "/work/proj-b");
            })
            .unwrap();
        // Fast-forward spring start and tick frame -> keeps proj-b pinned at x=0 (zero 1-frame
        // flash back to proj-a!) until deferred commit atomically swaps to proj-b (never proj-c!).
        window
            .update(visual, |s, w, cx| {
                if let Some(sl) = &mut s.project_slide {
                    sl.start = std::time::Instant::now() - std::time::Duration::from_secs(1);
                }
                let target = s
                    .tick_sidebar_carousel(cx)
                    .expect("settled commit spring returns target once");
                assert_eq!(target, "/work/proj-b");
                // Before deferred commit fires, preview MUST stay pinned at x = 0 (no flash back).
                let (_, pinned_neighbor) = s.sidebar_carousel_layout(cx);
                let (pinned_path, pinned_x) =
                    pinned_neighbor.expect("incoming preview stays pinned until deferred commit");
                assert_eq!(pinned_path, "/work/proj-b");
                assert!(
                    pinned_x.abs() < 0.5,
                    "incoming preview must sit at x=0 before commit, got {pinned_x}"
                );
                // Second tick before defer must not double-dispatch.
                assert!(s.tick_sidebar_carousel(cx).is_none());
                // Preview cache shares the exact real sidebar row structure (starts with Navigation).
                s.ensure_sidebar_preview_cache("/work/proj-b", cx);
                let cached = s
                    .sidebar_swipe
                    .preview_cache
                    .as_ref()
                    .expect("preview cache populated");
                assert_eq!(cached.project, "/work/proj-b");
                assert!(matches!(cached.rows.first(), Some(Row::Navigation)));
                s.commit_sidebar_carousel_project(target, w, cx);
                assert!(s.project_slide.is_none());
            })
            .unwrap();
        assert_eq!(
            window
                .read_with(visual, |s, _| s.workspace.project.clone())
                .unwrap(),
            "/work/proj-b"
        );

        // 3. New gesture dragging right >25% commits back proj-b -> proj-a.
        wheel(visual, TouchPhase::Started, 20., 0.);
        wheel(visual, TouchPhase::Moved, 70., 0.);
        wheel(visual, TouchPhase::Ended, 0., 0.);
        window
            .update(visual, |s, w, cx| {
                if let Some(sl) = &mut s.project_slide {
                    sl.start = std::time::Instant::now() - std::time::Duration::from_secs(1);
                }
                if let Some(target) = s.tick_sidebar_carousel(cx) {
                    s.commit_sidebar_carousel_project(target, w, cx);
                }
            })
            .unwrap();
        assert_eq!(
            window
                .read_with(visual, |s, _| s.workspace.project.clone())
                .unwrap(),
            "/work/proj-a"
        );

        // 4. Over-scrolling past the leftmost boundary applies Apple rubber-band resistance
        //    and springs back cleanly on release without switching.
        wheel(visual, TouchPhase::Started, 80., 0.);
        window
            .read_with(visual, |s, _| {
                assert_eq!(s.workspace.project, "/work/proj-a");
                assert!(
                    s.sidebar_swipe.drag_offset > 0. && s.sidebar_swipe.drag_offset < 80.,
                    "boundary swipe should apply rubber-band damping: {}",
                    s.sidebar_swipe.drag_offset
                );
            })
            .unwrap();
        wheel(visual, TouchPhase::Ended, 0., 0.);
        window
            .read_with(visual, |s, _| {
                assert_eq!(s.sidebar_swipe.drag_offset, 0.);
                assert!(
                    s.project_slide
                        .as_ref()
                        .is_some_and(|sl| sl.commit_target.is_none())
                );
            })
            .unwrap();
    }

    #[test]
    fn sidebar_new_nav_label_uses_new_chat_in_zh_cn() {
        let mut prefs = crate::settings::Preferences {
            native_locale: Some("zh-CN".into()),
            ..Default::default()
        };
        prefs.extra.insert(
            crate::paseo_host::PROJECT_SELECTION.into(),
            serde_json::json!({}),
        );
        crate::i18n::configure(&prefs);
        assert_eq!(super::sidebar_nav_label("New"), "新建对话");
        // Diff headers still keep `"New" -> "新"` via global i18n.
        assert_eq!(crate::i18n::t("New"), "新");

        prefs.native_locale = Some("en".into());
        crate::i18n::configure(&prefs);
        assert_eq!(super::sidebar_nav_label("New"), "New");
    }

    #[gpui::test]
    fn paseo_cross_host_orphan_subagents_fold_by_default_and_expand_with_parent_jump(
        cx: &mut TestAppContext,
    ) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let host_a_proj = store
            .remember_remote_project(
                "srv-mac",
                &serde_json::json!({"id":"p-mac","cwd":"/work/canal"}),
            )
            .unwrap();
        let host_b_proj = store
            .remember_remote_project(
                "srv-ai",
                &serde_json::json!({"id":"p-ai","cwd":"/work/ai_scope"}),
            )
            .unwrap();
        let mac_rows = store
            .sync_remote_summaries(
                &host_a_proj,
                &[serde_json::json!({"id":"mac-parent","title":"Canal Lead","harness":"claude"})],
            )
            .unwrap();
        let ai_rows = store
            .sync_remote_summaries(
                &host_b_proj,
                &[
                    serde_json::json!({"id":"ai-main","title":"Main Task","harness":"codex"}),
                    serde_json::json!({"id":"ai-sub","title":"Sub Research","harness":"claude"}),
                ],
            )
            .unwrap();
        let mac_parent = mac_rows[0].summary.id;
        let ai_main = ai_rows[0].summary.id;
        let ai_sub = ai_rows[1].summary.id;
        let window = paseo_shell(cx, store, &host_b_proj.key, ai_main);
        window
            .update(cx, |shell, _, cx| {
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::json!([
                        {"serverId": "srv-mac", "enabled": true, "label": "Mac"},
                        {"serverId": "srv-ai", "enabled": true, "label": "Devbox AI"}
                    ]),
                );
                shell.remote_details.insert(
                    mac_parent,
                    serde_json::json!({"paseoAgentId": "mac-parent", "bucket": "done"}),
                );
                shell.remote_details.insert(
                    ai_main,
                    serde_json::json!({"paseoAgentId": "ai-main", "bucket": "done"}),
                );
                shell.remote_details.insert(
                    ai_sub,
                    serde_json::json!({
                        "paseoAgentId": "ai-sub",
                        "paseoSubagentParentId": "mac-parent",
                        "paseoSubagentParentServerId": "srv-mac",
                        "bucket": "running"
                    }),
                );

                // Default collapsed in both Focused and Classic layouts and in both project/status groupings.
                for classic in [false, true] {
                    shell.workspace.classic_layout = classic;
                    for grouping in ["project", "status"] {
                        shell.change_session_filter(&format!("paseo-group:{grouping}"), cx);
                        let rows = &shell.sidebar_list.rows;
                        assert!(
                            !rows.iter().any(|row| matches!(row, Row::Session(id) if *id == ai_sub)),
                            "orphan subagent must not render as a top-level main session (classic={classic}, grouping={grouping})"
                        );
                        assert!(
                            rows.iter().any(|row| matches!(
                                row,
                                Row::SubagentsHeader {
                                    count: 1,
                                    open: false,
                                    alert: Some((crate::paseo_host::StatusBucket::Working, 1))
                                }
                            )),
                            "classic={classic}, grouping={grouping}, rows={rows:?}"
                        );
                        assert!(
                            !rows.iter().any(|row| matches!(row, Row::Subagent { .. })),
                            "subagent group starts collapsed by default"
                        );
                        assert!(!shell.sidebar_navigation_ids(cx).contains(&ai_sub));
                    }
                }
                shell.workspace.classic_layout = false;
                shell.change_session_filter("paseo-group:project", cx);
            })
            .unwrap();

        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.refresh().unwrap();

        // Clicking header expands subagents into compact child-rail rows with parent jump pill.
        let header_bounds = visual.debug_bounds("paseo-subagents-group").unwrap();
        visual.simulate_click(header_bounds.center(), Default::default());
        visual.run_until_parked();
        visual.refresh().unwrap();

        let provider_selector: &'static str =
            Box::leak(format!("sidebar-child-provider-{ai_sub}").into_boxed_str());
        assert!(
            visual.debug_bounds(provider_selector).is_some(),
            "expanded subagent row shows its harness icon"
        );

        window
            .read_with(visual, |shell, cx| {
                assert!(shell.sidebar_list.rows.iter().any(|row| matches!(
                    row,
                    Row::Subagent { id, first: true, last: true } if *id == ai_sub
                )));
                assert!(shell.sidebar_navigation_ids(cx).contains(&ai_sub));
            })
            .unwrap();

        // Clicking parent origin badge jumps straight to Mac parent conversation
        // without adding an unlisted project space or switching workspace.project.
        let badge_selector: &'static str =
            Box::leak(format!("sidebar-subagent-parent-{ai_sub}").into_boxed_str());
        let badge_bounds = visual.debug_bounds(badge_selector).unwrap();
        visual.simulate_click(badge_bounds.center(), Default::default());
        visual.run_until_parked();
        window
            .read_with(visual, |shell, _| {
                assert_eq!(shell.workspace.active, Some(mac_parent));
                assert_eq!(shell.workspace.project, host_b_proj.key);
                assert_eq!(shell.workspace.projects, vec![host_b_proj.key.clone()]);
            })
            .unwrap();

        // Re-open host_b_proj and confirm Main-only completely hides the section.
        window
            .update(visual, |shell, w, cx| {
                shell.activate_session(ai_main, w, cx);
                shell.change_session_filter("paseo-main-only", cx);
                assert!(!shell.sidebar_list.rows.iter().any(|row| matches!(
                    row,
                    Row::SubagentsHeader { .. } | Row::Subagent { .. }
                )));
            })
            .unwrap();
    }

    #[gpui::test]
    fn ardia_split_pair_renders_compact_and_stacked_modes_and_separates_cleanly(
        cx: &mut TestAppContext,
    ) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("srv-split", &serde_json::json!({"id":"p","cwd":"/work"}))
            .unwrap();
        let rows = [
            serde_json::json!({"id":"a","title":"Alpha","harness":"codex","updatedAt":3000,"pinned":true}),
            serde_json::json!({"id":"b","title":"Beta","harness":"claude","updatedAt":2000}),
            serde_json::json!({"id":"c","title":"Gamma","harness":"codex","updatedAt":1000}),
        ];
        let registered = store.sync_remote_summaries(&project, &rows).unwrap();
        let (a, b, c) = (
            registered[0].summary.id,
            registered[1].summary.id,
            registered[2].summary.id,
        );
        let window = paseo_shell(cx, store, &project.key, a);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };

        window
            .update(visual, |shell, w, cx| {
                shell.workspace.sidebar_width = 260.;
                shell.workspace.preferences.session_title_header = "compact".into();
                shell.merge_sessions_into_split(a, b, crate::pane_layout::SplitDir::Right, w, cx);
                shell.refresh_sidebar_structure(cx);
                assert!(!shell.sidebar_split_stacked());
                assert!(shell.sidebar_list.rows.iter().any(|r| matches!(
                    r,
                    Row::SplitPair { first, second, dir: crate::pane_layout::SplitDir::Right, .. }
                        if *first == a && *second == b
                )));
                // Neither half appears as a redundant loose Row::Session.
                assert!(!shell.sidebar_list.rows.contains(&Row::Session(a)));
                assert!(!shell.sidebar_list.rows.contains(&Row::Session(b)));
                assert!(shell.sidebar_list.rows.contains(&Row::Session(c)));
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();

        // Compact header displays the 2-half split switcher pill and quick controls.
        assert!(visual.debug_bounds("compact-split-switcher").is_some());
        assert!(visual.debug_bounds("compact-split-flip").is_some());
        assert!(visual.debug_bounds("compact-split-orient").is_some());
        assert!(visual.debug_bounds("compact-split-separate").is_some());

        // Clicking left half in sidebar focuses `a` while preserving the split.
        let half_a = visual
            .debug_bounds(leak(format!("sidebar-split-half-{a}")))
            .expect("left half in compact split card");
        visual.simulate_click(half_a.center(), Default::default());
        visual.run_until_parked();
        window
            .read_with(visual, |shell, _| {
                assert_eq!(shell.workspace.active, Some(a));
                assert!(shell.workspace.split_pair_for_session(a).is_some());
            })
            .unwrap();

        // Narrowing sidebar below 232px automatically switches Auto mode to stacked card.
        window
            .update(visual, |shell, _, cx| {
                shell.workspace.sidebar_width = 210.;
                assert!(shell.sidebar_split_stacked());
                shell.invalidate_chrome(cx);
                shell.refresh_sidebar_structure(cx);
            })
            .unwrap();
        visual.run_until_parked();
        visual.refresh().unwrap();
        let tab = window
            .read_with(visual, |shell, _| shell.workspace.tab_of(a).unwrap())
            .unwrap();
        assert!(
            visual
                .debug_bounds(leak(format!("sidebar-split-flip-{tab}")))
                .is_some(),
            "stacked mode exposes flip button in split card header"
        );

        // Explicit SideBySide overrides narrow auto-stacking; Stacked forces stacked on wide width.
        window
            .update(visual, |shell, _, cx| {
                shell.change_sidebar_option("split-style:side-by-side", cx);
                assert!(!shell.sidebar_split_stacked());
                shell.workspace.sidebar_width = 280.;
                shell.change_sidebar_option("split-style:stacked", cx);
                assert!(shell.sidebar_split_stacked());
            })
            .unwrap();

        // Separating restores both sessions as standalone rows in the sidebar.
        window
            .update(visual, |shell, w, cx| {
                let tab = shell.workspace.tab_of(a).unwrap();
                shell.separate_split_tab(tab, w, cx);
                shell.refresh_sidebar_structure(cx);
                assert!(!shell.sidebar_list.rows.iter().any(|r| matches!(r, Row::SplitPair { .. })));
                assert!(shell.sidebar_list.rows.contains(&Row::Session(a)));
                assert!(shell.sidebar_list.rows.contains(&Row::Session(b)));
            })
            .unwrap();
    }

    #[gpui::test]
    fn same_host_descendants_surface_as_virtual_children_until_sessions_list_arrives(
        cx: &mut TestAppContext,
    ) {
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("srv-ai", &serde_json::json!({"id":"p","cwd":"/work"}))
            .unwrap();
        let registered = store
            .sync_remote_summaries(
                &project,
                &[serde_json::json!({"id":"root","title":"Q1规划","harness":"antigravity"})],
            )
            .unwrap();
        let root = registered[0].summary.id;
        let window = paseo_shell(cx, store, &project.key, root);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let tree = serde_json::json!({
            "root": {"serverId": "srv-ai", "agentId": "root"},
            "children": [
                {
                    "serverId": "srv-ai", "hostLabel": "Devbox AI", "agentId": "kid-1",
                    "title": "子对话 1", "cwd": "/work", "repoName": "work",
                    "status": "running", "archived": false, "updatedAt": 10,
                    "labeledChild": true
                },
                {
                    "serverId": "srv-ai", "hostLabel": "Devbox AI", "agentId": "kid-2",
                    "title": "子对话 2", "cwd": "/work", "repoName": "work",
                    "status": "attention", "archived": false, "updatedAt": 11,
                    "labeledChild": true
                }
            ],
            "counts": {"total": 2, "active": 2, "running": 1, "attention": 1}
        });
        window
            .update(visual, |shell, w, cx| {
                shell.open(root, w, cx);
                shell
                    .remote_details
                    .insert(root, serde_json::json!({"paseoAgentId": "root"}));
                let view = shell.sessions[&root].clone();
                view.update(cx, |view, cx| view.set_descendants_for_test(tree, cx));
                shell.refresh_sidebar_structure(cx);
                let virtuals = shell
                    .rails
                    .virtuals
                    .get(&root)
                    .expect("same-host children appear immediately via virtual fallback");
                assert_eq!(virtuals.len(), 2);
                assert_eq!(
                    shell.rail_summary(root, &shell.rails.started[&root], cx).total,
                    2
                );
            })
            .unwrap();
    }
}
