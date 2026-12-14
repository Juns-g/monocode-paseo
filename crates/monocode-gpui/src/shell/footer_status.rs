//! Footer status controls: Paseo host connection status and a global active/pending
//! agent summary chip with a quick-jump popover across all projects and hosts.
use super::*;
use crate::paseo_host::{RemoteHostInfo, StatusBucket};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

const GREEN: u32 = 0x4ade80;
const AMBER: u32 = 0xf59e0b;
const AMBER_SOFT: u32 = 0xfbbf24;
const RED: u32 = 0xf87171;
const TEAL: u32 = 0x34d399;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum GlobalAgentsTab {
    #[default]
    Main,
    Subagents,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum GlobalAgentsHost {
    Local,
    Remote(String),
}

impl GlobalAgentsHost {
    fn matches(&self, environment: Option<&str>) -> bool {
        match self {
            Self::Local => environment.is_none(),
            Self::Remote(id) => environment == Some(id),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GlobalAgentEntry {
    pub(super) id: i64,
    pub(super) bucket: StatusBucket,
    pub(super) title: String,
    pub(super) project: String,
    pub(super) host_label: Option<String>,
    pub(super) provider: String,
    pub(super) updated_at: u64,
    pub(super) active: bool,
    pub(super) is_subagent: bool,
    pub(super) parent_id: Option<i64>,
    pub(super) parent_title: Option<String>,
    pub(super) subagent_counts: GlobalAgentCounts,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct GlobalAgentCounts {
    pub(super) needs_input: usize,
    pub(super) failed: usize,
    pub(super) attention: usize,
    pub(super) working: usize,
}

impl GlobalAgentCounts {
    pub(super) fn pending(self) -> usize {
        self.needs_input + self.failed + self.attention
    }

    pub(super) fn total(self) -> usize {
        self.pending() + self.working
    }

    fn record(&mut self, bucket: StatusBucket) {
        match bucket {
            StatusBucket::NeedsInput => self.needs_input += 1,
            StatusBucket::Failed => self.failed += 1,
            StatusBucket::Attention => self.attention += 1,
            StatusBucket::Working => self.working += 1,
            StatusBucket::Done => {}
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct GlobalAgentsSnapshot {
    pub(super) main_counts: GlobalAgentCounts,
    pub(super) sub_counts: GlobalAgentCounts,
    pub(super) main_entries: Vec<GlobalAgentEntry>,
    pub(super) sub_entries: Vec<GlobalAgentEntry>,
}

pub(crate) fn host_display_name(host: &RemoteHostInfo) -> String {
    if !host.is_remote && host.label == "Local Mac" {
        crate::i18n::t("Local Mac")
    } else {
        host.label.clone()
    }
}

pub(crate) fn host_visual(
    host: &RemoteHostInfo,
    connecting_host: Option<&str>,
) -> (String, gpui::Hsla, bool, bool) {
    let is_connecting = host
        .server_id
        .as_deref()
        .is_some_and(|id| connecting_host == Some(id));
    let retry_direct = host.can_retry_direct && host.server_id.is_some();
    if !host.is_remote {
        (
            crate::i18n::t("Local"),
            rgb(GREEN).into(),
            host.server_id.is_some(),
            true,
        )
    } else if is_connecting {
        (
            crate::i18n::t("Connecting…"),
            rgb(AMBER_SOFT).into(),
            false,
            false,
        )
    } else if !host.enabled || host.status == "disabled" {
        (crate::i18n::t("Disabled"), content(0.35), false, false)
    } else if host.connected {
        (
            crate::i18n::t("Connected"),
            rgb(GREEN).into(),
            host.server_id.is_some(),
            true,
        )
    } else if host.status == "online" {
        (
            crate::i18n::t("Online"),
            rgb(GREEN).into(),
            host.server_id.is_some(),
            true,
        )
    } else if host.status == "connecting" {
        (
            crate::i18n::t("Connecting…"),
            rgb(AMBER_SOFT).into(),
            retry_direct,
            false,
        )
    } else if host.status == "error" {
        (
            crate::i18n::t("Offline"),
            rgb(RED).into(),
            retry_direct,
            false,
        )
    } else {
        (crate::i18n::t("Offline"), content(0.38), retry_direct, false)
    }
}

pub(crate) fn host_enabled(host: &RemoteHostInfo) -> bool {
    !host.is_remote || (host.enabled && host.status != "disabled")
}

pub(crate) fn host_online(host: &RemoteHostInfo) -> bool {
    !host.is_remote || (host.enabled && (host.connected || host.status == "online"))
}

pub(super) fn bucket_colors(bucket: StatusBucket) -> (gpui::Hsla, gpui::Hsla) {
    match bucket {
        StatusBucket::NeedsInput => (rgb(AMBER).into(), gpui::rgba(0xf59e0b24).into()),
        StatusBucket::Failed => (rgb(RED).into(), gpui::rgba(0xf8717124).into()),
        StatusBucket::Attention => (rgb(TEAL).into(), gpui::rgba(0x34d39924).into()),
        StatusBucket::Working => {
            let fg = accent_color();
            (fg, fg.opacity(0.16))
        }
        StatusBucket::Done => (content(0.5), content(0.08)),
    }
}

pub(super) fn host_short_name(host: &RemoteHostInfo) -> String {
    if !host.is_remote && host.label == "Local Mac" {
        "Mac".into()
    } else {
        host_display_name(host)
    }
}

fn subagent_bucket_rank(bucket: StatusBucket) -> u8 {
    match bucket {
        StatusBucket::NeedsInput => 0,
        StatusBucket::Working => 1,
        StatusBucket::Failed => 2,
        StatusBucket::Attention => 3,
        StatusBucket::Done => 4,
    }
}

fn count_template(count: usize, singular_key: &str, plural_key: &str) -> String {
    if count == 1 {
        crate::i18n::t(singular_key)
    } else {
        crate::i18n::t(plural_key).replace("{count}", &count.to_string())
    }
}

fn subagent_summary_suffix(counts: GlobalAgentCounts) -> Option<String> {
    let total = counts.total();
    if total == 0 {
        return None;
    }
    if counts.needs_input > 0 {
        Some(count_template(
            counts.needs_input,
            "1 subagent needs input",
            "{count} subagents need input",
        ))
    } else if counts.working > 0 {
        Some(count_template(
            counts.working,
            "1 subagent working",
            "{count} subagents working",
        ))
    } else {
        Some(count_template(total, "1 subagent", "{count} subagents"))
    }
}

pub(super) fn detail_subagent_parent(details: &serde_json::Value) -> Option<(&str, Option<&str>)> {
    let parent_id = details
        .get("paseoSubagentParentId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            details
                .get("paseoArchiveParentAgentId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        })?;
    let parent_server = details
        .get("paseoSubagentParentServerId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    Some((parent_id, parent_server))
}

pub(super) struct AgentLookup<'a> {
    by_env_and_agent: HashMap<(Option<String>, &'a str), i64>,
    by_bare_agent: HashMap<&'a str, Option<i64>>,
}

impl<'a> AgentLookup<'a> {
    pub(super) fn resolve(
        &self,
        child_env: Option<&str>,
        parent_agent_id: &str,
        explicit_parent_server: Option<&str>,
    ) -> Option<i64> {
        if let Some(server) = explicit_parent_server {
            return self
                .by_env_and_agent
                .get(&(Some(server.to_owned()), parent_agent_id))
                .copied();
        }
        if let Some(env) = child_env
            && let Some(&id) = self
                .by_env_and_agent
                .get(&(Some(env.to_owned()), parent_agent_id))
        {
            return Some(id);
        }
        self.by_bare_agent.get(parent_agent_id).copied().flatten()
    }
}

impl Shell {
    fn active_host_environment(&self) -> Option<String> {
        let cwd = self
            .workspace
            .active
            .and_then(|id| self.session_summaries.get(&id))
            .map(|s| s.cwd.as_str())
            .filter(|cwd| !cwd.is_empty())
            .unwrap_or(self.workspace.project.as_str());
        monocode_core::remote::parse_remote_path(cwd).map(|p| p.environment_id)
    }

    pub(super) fn session_env_id(&self, id: i64) -> Option<String> {
        self.session_summaries
            .get(&id)
            .and_then(|s| monocode_core::remote::parse_remote_path(&s.cwd))
            .map(|p| p.environment_id)
    }

    pub(super) fn build_agent_lookup(&self) -> AgentLookup<'_> {
        let mut by_env_and_agent: HashMap<(Option<String>, &str), i64> = HashMap::new();
        let mut by_bare_agent: HashMap<&str, Option<i64>> = HashMap::new();
        for (&id, details) in &self.remote_details {
            if let Some(agent_id) = details
                .get("paseoAgentId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                let env = self.session_env_id(id);
                let archived = self
                    .session_summaries
                    .get(&id)
                    .is_some_and(|s| s.archived);
                by_env_and_agent
                    .entry((env, agent_id))
                    .and_modify(|existing| {
                        let existing_archived = self
                            .session_summaries
                            .get(existing)
                            .is_some_and(|s| s.archived);
                        if existing_archived && !archived {
                            *existing = id;
                        }
                    })
                    .or_insert(id);
                by_bare_agent
                    .entry(agent_id)
                    .and_modify(|existing| {
                        if let Some(prev) = *existing {
                            if prev == id {
                                return;
                            }
                            let prev_archived = self
                                .session_summaries
                                .get(&prev)
                                .is_some_and(|s| s.archived);
                            if prev_archived && !archived {
                                *existing = Some(id);
                            } else if !prev_archived && !archived {
                                // Ambiguous bare ID across hosts: refuse bare match.
                                *existing = None;
                            }
                        }
                    })
                    .or_insert(Some(id));
            }
        }
        AgentLookup {
            by_env_and_agent,
            by_bare_agent,
        }
    }

    fn walk_to_root_parent(
        &self,
        start_child: i64,
        first_parent: i64,
        lookup: &AgentLookup<'_>,
    ) -> i64 {
        let mut seen = HashSet::from([start_child]);
        let mut current = first_parent;
        loop {
            if !seen.insert(current) {
                return current;
            }
            if let Some((parent_agent_id, explicit_server)) = self
                .remote_details
                .get(&current)
                .and_then(detail_subagent_parent)
            {
                if let Some(up) = lookup.resolve(
                    self.session_env_id(current).as_deref(),
                    parent_agent_id,
                    explicit_server,
                ) {
                    current = up;
                    continue;
                }
                if explicit_server.is_some() {
                    return current;
                }
            }
            if let Some(&up) = self.started_by.get(&current) {
                current = up;
                continue;
            }
            return current;
        }
    }

    /// Returns `None` for a main conversation, or `Some(root_parent_id)` for a subagent.
    fn classify_global_subagent(
        &self,
        id: i64,
        lookup: &AgentLookup<'_>,
    ) -> Option<Option<i64>> {
        if let Some(details) = self.remote_details.get(&id)
            && let Some((parent_agent_id, explicit_server)) = detail_subagent_parent(details)
        {
            let parent = lookup
                .resolve(
                    self.session_env_id(id).as_deref(),
                    parent_agent_id,
                    explicit_server,
                )
                .filter(|&p| p != id)
                .map(|p| self.walk_to_root_parent(id, p, lookup));
            if parent.is_some() || explicit_server.is_some() {
                return Some(parent);
            }
            // No explicit server and parent not loaded locally: still check started_by
            // before falling back to an ungrouped subagent.
            if let Some(&local_parent) = self.started_by.get(&id) {
                return Some(Some(self.walk_to_root_parent(id, local_parent, lookup)));
            }
            return Some(None);
        }
        if let Some(&parent) = self.started_by.get(&id) {
            return Some(Some(self.walk_to_root_parent(id, parent, lookup)));
        }
        if let Some(lead) = self.orchestration_summaries.iter().find_map(|(&lead, s)| {
            s.tasks
                .iter()
                .any(|t| t.session == Some(id))
                .then_some(lead)
        }) {
            return Some(Some(self.walk_to_root_parent(id, lead, lookup)));
        }
        if let Some(details) = self.remote_details.get(&id)
            && details.get("workspaceAnchor").and_then(|v| v.as_bool()) == Some(false)
        {
            return Some(None);
        }
        None
    }

    /// Footer chip showing current Paseo host connection status and overall host health.
    pub(super) fn footer_hosts_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.app_view_open() || !crate::paseo_host::project_ui(&self.workspace.preferences) {
            return None;
        }
        let hosts = self.paseo_hosts();
        if hosts.is_empty() {
            return None;
        }
        let active_env = self.active_host_environment();
        let current = hosts
            .iter()
            .find(|h| h.server_id.as_deref() == active_env.as_deref() && active_env.is_some())
            .or_else(|| hosts.iter().find(|h| !h.is_remote))
            .unwrap_or(&hosts[0]);
        let (status_label, dot_color, _, current_online) =
            host_visual(current, self.paseo_connecting_host.as_deref());
        let display_name = host_display_name(current);
        let enabled_total = hosts.iter().filter(|h| host_enabled(h)).count();
        let enabled_online = hosts
            .iter()
            .filter(|h| host_enabled(h) && host_online(h))
            .count();
        let degraded = enabled_total > 1 && enabled_online < enabled_total;
        let menu_open = self.menu_open(&MenuTarget::FooterHosts);
        let classic = self.workspace.boxy_layout();
        let summary_text = if enabled_total > 1 {
            format!("{enabled_online}/{enabled_total}")
        } else if !current_online {
            status_label.clone()
        } else {
            String::new()
        };
        let aria_label = format!(
            "{}: {} ({})",
            crate::i18n::t("Host status"),
            display_name,
            status_label
        );
        Some(
            div()
                .id("footer-hosts")
                .debug_selector(|| "footer-hosts".into())
                .role(Role::Button)
                .aria_label(aria_label)
                .aria_expanded(menu_open)
                .relative()
                .h(px(20.))
                .map(|d| {
                    if classic {
                        d.px(px(6.)).rounded_md()
                    } else {
                        d.px_2().rounded_full()
                    }
                })
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(5.))
                .whitespace_nowrap()
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(if menu_open {
                    content(1.)
                } else {
                    content(0.55)
                })
                .when(menu_open, |d| d.bg(content(0.1)))
                .hover(|s| s.bg(content(0.1)).text_color(content(1.)))
                .child(self.footer_hosts_anchor.probe())
                .child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(dot_color))
                .child(
                    div()
                        .max_w(px(120.))
                        .min_w_0()
                        .truncate()
                        .child(display_name),
                )
                .when(!summary_text.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .text_color(if degraded || !current_online {
                                rgb(AMBER_SOFT).into()
                            } else {
                                content(0.4)
                            })
                            .child(summary_text),
                    )
                })
                .child(icon("chevron-down", 11.).text_color(content(0.45)))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.global_agents_open = false;
                    if this.menu_open(&MenuTarget::FooterHosts) {
                        this.close_menu(cx);
                    } else {
                        let anchor = Anchor::Slot(this.footer_hosts_anchor.clone());
                        this.open_menu(MenuTarget::FooterHosts, anchor, window, cx);
                    }
                }))
                .into_any_element(),
        )
    }

    pub(super) fn footer_hosts_menu_items(&self) -> Vec<MenuItem> {
        let hosts = self.paseo_hosts();
        let active_env = self.active_host_environment();
        let default_host = self
            .workspace
            .preferences
            .default_new_chat_host
            .as_deref()
            .filter(|s| !s.is_empty());
        let mut items = Vec::with_capacity(hosts.len() * 2 + 6);
        items.push(MenuItem::Header(crate::i18n::t("Hosts").into()));
        for host in &hosts {
            let is_current = host
                .server_id
                .as_deref()
                .is_some_and(|id| active_env.as_deref() == Some(id));
            let is_default = host
                .server_id
                .as_deref()
                .is_some_and(|id| default_host == Some(id));
            let (status_label, dot_color, selectable, _) =
                host_visual(host, self.paseo_connecting_host.as_deref());
            let value = if is_default {
                format!("{status_label} · {}", crate::i18n::t("Default"))
            } else {
                status_label
            };
            let action_id = match &host.server_id {
                Some(id) => format!("paseo-host:{id}"),
                None => format!("paseo-host-unready:{}", host.registration_id),
            };
            items.push(
                MenuAction::new(action_id, host_display_name(host))
                    .icon(if host.is_remote {
                        "globe"
                    } else {
                        "circle-dot"
                    })
                    .icon_color(dot_color)
                    .value(value)
                    .checked(is_current)
                    .disabled(!selectable || self.paseo_connecting_host.is_some())
                    .into(),
            );
        }
        if hosts.len() > 1 {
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
                if !host_enabled(host) {
                    continue;
                }
                let Some(server_id) = host.server_id.as_deref() else {
                    continue;
                };
                items.push(
                    MenuAction::new(
                        format!("default-new-chat-host:{server_id}"),
                        host_display_name(host),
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
        }
        items.push(MenuItem::Separator);
        items.push(
            MenuAction::new("refresh-hosts", crate::i18n::t("Refresh hosts"))
                .icon("refresh")
                .disabled(self.paseo_hosts_refreshing)
                .into(),
        );
        items
    }

    pub(super) fn run_footer_hosts_menu(
        &mut self,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action == "refresh-hosts" {
            self.paseo_auto_connect_backoff.clear();
            self.refresh_paseo_hosts(cx);
        } else if action == "default-new-chat-host:follow" {
            self.set_default_new_chat_host(None, cx);
        } else if let Some(server_id) = action.strip_prefix("default-new-chat-host:") {
            self.set_default_new_chat_host(Some(server_id.to_owned()), cx);
        } else if let Some(server_id) = action.strip_prefix("paseo-host:") {
            self.switch_paseo_host(server_id.to_owned(), None, window, cx);
        }
    }

    pub(super) fn global_agents_snapshot(&self, cx: &App) -> GlobalAgentsSnapshot {
        self.global_agents_snapshot_for(None, cx)
    }

    fn global_agents_snapshot_for(
        &self,
        host_filter: Option<&GlobalAgentsHost>,
        cx: &App,
    ) -> GlobalAgentsSnapshot {
        let hosts = self.paseo_hosts();
        let multi_host = hosts.len() > 1;
        let host_by_env: HashMap<&str, String> = hosts
            .iter()
            .filter_map(|h| Some((h.server_id.as_deref()?, host_display_name(h))))
            .collect();
        let lookup = self.build_agent_lookup();
        let mut snap = GlobalAgentsSnapshot::default();
        let mut sub_counts_by_parent: HashMap<i64, GlobalAgentCounts> = HashMap::new();
        for id in &self.order {
            if !self.session_summaries.contains_key(id) && !self.sessions.contains_key(id) {
                continue;
            }
            let m = self.session_metadata(*id, cx);
            if m.summary.archived {
                continue;
            }
            let remote = monocode_core::remote::parse_remote_path(&m.summary.cwd);
            let environment = remote.as_ref().map(|p| p.environment_id.as_str());
            if host_filter.is_some_and(|host| !host.matches(environment)) {
                continue;
            }
            let bucket = self.global_agent_bucket(*id, &m);
            if bucket == StatusBucket::Done {
                continue;
            }
            let host_label = if multi_host {
                environment.and_then(|id| host_by_env.get(id).cloned())
            } else {
                None
            };
            let parent = self.classify_global_subagent(*id, &lookup);
            let is_subagent = parent.is_some();
            let parent_id = parent.flatten();
            let parent_title = parent_id.and_then(|pid| {
                (self.session_summaries.contains_key(&pid) || self.sessions.contains_key(&pid))
                    .then(|| self.session_metadata(pid, cx).display_title())
            });
            let entry = GlobalAgentEntry {
                id: *id,
                bucket,
                title: m.display_title(),
                project: self.project_label(&m.summary.cwd),
                host_label,
                provider: m.summary.provider.clone(),
                updated_at: m.summary.updated_at,
                active: self.workspace.active == Some(*id) && !self.mono_active(cx),
                is_subagent,
                parent_id,
                parent_title,
                subagent_counts: GlobalAgentCounts::default(),
            };
            if is_subagent {
                snap.sub_counts.record(bucket);
                if let Some(pid) = parent_id {
                    sub_counts_by_parent.entry(pid).or_default().record(bucket);
                }
                snap.sub_entries.push(entry);
            } else {
                snap.main_counts.record(bucket);
                snap.main_entries.push(entry);
            }
        }
        for entry in &mut snap.main_entries {
            if let Some(counts) = sub_counts_by_parent.remove(&entry.id) {
                entry.subagent_counts = counts;
            }
        }
        snap.main_entries
            .sort_by_key(|e| (e.bucket, Reverse(e.updated_at), e.id));
        snap.sub_entries
            .sort_by_key(|e| (subagent_bucket_rank(e.bucket), Reverse(e.updated_at), e.id));
        snap
    }

    pub(super) fn global_agent_bucket(
        &self,
        id: i64,
        metadata: &session_loading::Metadata<'_>,
    ) -> StatusBucket {
        let details = self
            .remote_details
            .get(&id)
            .unwrap_or(&serde_json::Value::Null);
        let bucket = StatusBucket::from_details(details, metadata.busy, metadata.needs_approval());
        let finished_at = match bucket {
            StatusBucket::Attention => details["enteredAt"]
                .as_u64()
                .unwrap_or(metadata.summary.updated_at),
            StatusBucket::Done if self.unseen_finished.contains(&id) => metadata.summary.updated_at,
            _ => return bucket,
        };
        if self
            .workspace
            .preferences
            .paseo_seen_finished_before_ms()
            .is_some_and(|seen| finished_at <= seen)
        {
            StatusBucket::Done
        } else {
            StatusBucket::Attention
        }
    }

    fn mark_global_agents_read(&mut self, cx: &mut Context<Self>) {
        self.workspace
            .preferences
            .mark_paseo_finished_seen(monocode_core::time::now_ms());
        let unseen: Vec<_> = self.unseen_finished.drain().collect();
        for id in unseen {
            self.refresh_session_mark(id, cx);
        }
        self.save_state(cx);
        self.invalidate_chrome(cx);
        cx.notify();
    }

    pub(super) fn global_agent_entries(
        &self,
        cx: &App,
    ) -> (GlobalAgentCounts, Vec<GlobalAgentEntry>) {
        let snap = self.global_agents_snapshot(cx);
        (snap.main_counts, snap.main_entries)
    }

    fn global_agents_chip_label(counts: GlobalAgentCounts) -> String {
        let pending = counts.pending();
        if pending > 0 && counts.working > 0 {
            format!(
                "{} {} · {} {}",
                pending,
                crate::i18n::t("Pending"),
                counts.working,
                crate::i18n::t("Working")
            )
        } else if pending > 0 {
            if counts.needs_input == pending {
                format!("{} {}", counts.needs_input, crate::i18n::t("Needs input"))
            } else if counts.failed == pending {
                format!("{} {}", counts.failed, crate::i18n::t("Failed"))
            } else if counts.attention == pending {
                format!("{} {}", counts.attention, crate::i18n::t("Attention"))
            } else {
                format!("{} {}", pending, crate::i18n::t("Pending"))
            }
        } else if counts.working > 0 {
            format!("{} {}", counts.working, crate::i18n::t("Working"))
        } else {
            crate::i18n::t("Idle")
        }
    }

    fn global_agents_chip_summary(snap: &GlobalAgentsSnapshot) -> String {
        Self::global_agents_chip_label(Self::global_agents_chip_counts(snap))
    }

    fn global_agents_chip_counts(snap: &GlobalAgentsSnapshot) -> GlobalAgentCounts {
        GlobalAgentCounts {
            needs_input: snap.main_counts.needs_input + snap.sub_counts.needs_input,
            failed: snap.main_counts.failed + snap.sub_counts.failed,
            working: snap.main_counts.working + snap.sub_counts.working,
            ..Default::default()
        }
    }

    /// Footer chip summarizing active and pending main agents across every project and host.
    pub(super) fn footer_agents_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.app_view_open() {
            return None;
        }
        let snap = self.global_agents_snapshot(cx);
        let counts = Self::global_agents_chip_counts(&snap);
        let open = self.global_agents_open;
        let classic = self.workspace.boxy_layout();
        let dot_color = if counts.failed > 0 {
            rgb(RED).into()
        } else if counts.needs_input > 0 {
            rgb(AMBER).into()
        } else if counts.working > 0 {
            accent_color()
        } else {
            content(0.32)
        };
        let label = Self::global_agents_chip_summary(&snap);
        let text_color = if open {
            content(1.)
        } else if counts.failed > 0 {
            rgb(RED).into()
        } else if counts.needs_input > 0 {
            rgb(AMBER_SOFT).into()
        } else if counts.working > 0 {
            content(0.72)
        } else {
            content(0.42)
        };
        let aria_label = format!("{}: {}", crate::i18n::t("Global agents"), label);
        Some(
            div()
                .id("footer-global-agents")
                .debug_selector(|| "footer-global-agents".into())
                .role(Role::Button)
                .aria_label(aria_label)
                .aria_expanded(open)
                .relative()
                .h(px(20.))
                .map(|d| {
                    if classic {
                        d.px(px(6.)).rounded_md()
                    } else {
                        d.px_2().rounded_full()
                    }
                })
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(5.))
                .whitespace_nowrap()
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(text_color)
                .when(open, |d| d.bg(content(0.1)))
                .hover(|s| s.bg(content(0.1)).text_color(content(1.)))
                .child(self.footer_agents_anchor.probe())
                .child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(dot_color))
                .child(label)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_menu(cx);
                    this.global_agents_open = !this.global_agents_open;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    fn render_global_agent_row(
        &self,
        ix: usize,
        entry: GlobalAgentEntry,
        selector_prefix: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = entry.id;
        let (badge_fg, badge_bg) = bucket_colors(entry.bucket);
        let badge_label = crate::i18n::t(entry.bucket.label());
        let mut meta = match &entry.host_label {
            Some(host) if !entry.project.is_empty() => format!("{} · {host}", entry.project),
            Some(host) => host.clone(),
            None => entry.project.clone(),
        };
        if !entry.is_subagent
            && let Some(sub_note) = subagent_summary_suffix(entry.subagent_counts)
        {
            if meta.is_empty() {
                meta = sub_note;
            } else {
                meta = format!("{meta} · {sub_note}");
            }
        }
        div()
            .id(("global-agent-row", id as usize))
            .debug_selector(move || format!("{selector_prefix}-{ix}"))
            .role(Role::Button)
            .aria_label(format!("{}, {}, {}", entry.title, meta, badge_label))
            .cursor_pointer()
            .w_full()
            .rounded_md()
            .px_2()
            .py_1p5()
            .flex()
            .items_center()
            .gap_2()
            .when(entry.active, |d| d.bg(content(0.1)))
            .when(!entry.active, |d| d.hover(|s| s.bg(content(0.08))))
            .child(provider_icon(&entry.provider, 12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(content(0.95))
                            .child(entry.title),
                    )
                    .when(!meta.is_empty(), |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(10.5))
                                .line_height(px(14.))
                                .text_color(content(0.45))
                                .child(meta),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded_full()
                    .bg(badge_bg)
                    .text_size(px(10.))
                    .line_height(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(badge_fg)
                    .child(badge_label),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.global_agents_open = false;
                this.selected_sessions.clear();
                this.selection_anchor = Some(id);
                this.open(id, window, cx);
                this.invalidate_chrome(cx);
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_global_subagent_groups(
        &self,
        entries: Vec<GlobalAgentEntry>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        struct SubGroup {
            parent_id: Option<i64>,
            parent_title: String,
            best_rank: u8,
            latest_updated: u64,
            entries: Vec<GlobalAgentEntry>,
        }
        let mut group_ix_by_key: HashMap<Option<i64>, usize> = HashMap::new();
        let mut groups: Vec<SubGroup> = Vec::new();
        let fallback_title = crate::i18n::t("Other subagents");
        for entry in entries {
            let key = entry.parent_id;
            let rank = subagent_bucket_rank(entry.bucket);
            if let Some(&ix) = group_ix_by_key.get(&key) {
                let g = &mut groups[ix];
                g.best_rank = g.best_rank.min(rank);
                g.latest_updated = g.latest_updated.max(entry.updated_at);
                g.entries.push(entry);
            } else {
                let title = entry
                    .parent_title
                    .clone()
                    .unwrap_or_else(|| fallback_title.clone());
                let ix = groups.len();
                group_ix_by_key.insert(key, ix);
                groups.push(SubGroup {
                    parent_id: key,
                    parent_title: title,
                    best_rank: rank,
                    latest_updated: entry.updated_at,
                    entries: vec![entry],
                });
            }
        }
        groups.sort_by_key(|g| {
            (
                g.best_rank,
                Reverse(g.latest_updated),
                g.parent_id.is_none(),
                g.parent_id.unwrap_or(i64::MAX),
            )
        });
        let mut out = Vec::with_capacity(groups.len());
        let mut row_ix = 0usize;
        for (group_ix, group) in groups.into_iter().enumerate() {
            let count = group.entries.len();
            let header: AnyElement = if let Some(pid) = group.parent_id {
                let title = group.parent_title;
                div()
                    .id(("global-subagent-group", pid as usize))
                    .debug_selector(move || format!("global-subagent-group-{group_ix}"))
                    .role(Role::Button)
                    .aria_label(title.clone())
                    .cursor_pointer()
                    .w_full()
                    .rounded_md()
                    .px_2()
                    .py(px(3.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .hover(|s| s.bg(content(0.06)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .line_height(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(content(0.62))
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .line_height(px(12.))
                            .text_color(content(0.4))
                            .child(count.to_string()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.global_agents_open = false;
                        this.selected_sessions.clear();
                        this.selection_anchor = Some(pid);
                        this.open(pid, window, cx);
                        this.invalidate_chrome(cx);
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                div()
                    .debug_selector(move || format!("global-subagent-group-{group_ix}"))
                    .w_full()
                    .px_2()
                    .py(px(3.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .line_height(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(content(0.5))
                            .child(group.parent_title),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .line_height(px(12.))
                            .text_color(content(0.4))
                            .child(count.to_string()),
                    )
                    .into_any_element()
            };
            let children: Vec<AnyElement> = group
                .entries
                .into_iter()
                .map(|entry| {
                    let ix = row_ix;
                    row_ix += 1;
                    self.render_global_agent_row(ix, entry, "global-subagent-row", cx)
                })
                .collect();
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .pb(px(4.))
                    .child(header)
                    .child(
                        div()
                            .ml(px(8.))
                            .pl(px(6.))
                            .border_l_2()
                            .border_color(content(0.08))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(children),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    fn global_agents_host_options(&self) -> Vec<(Option<GlobalAgentsHost>, String)> {
        let hosts = self.paseo_hosts();
        let local = hosts.iter().find(|host| !host.is_remote);
        let mut options = vec![
            (None, crate::i18n::t("All")),
            (
                Some(GlobalAgentsHost::Local),
                local.map_or_else(|| crate::i18n::t("Local"), host_short_name),
            ),
        ];
        options.extend(hosts.iter().filter(|host| host.is_remote).filter_map(|host| {
            Some((
                Some(GlobalAgentsHost::Remote(host.server_id.clone()?)),
                host_short_name(host),
            ))
        }));
        options
    }

    fn render_global_agents_hosts(
        &self,
        options: Vec<(Option<GlobalAgentsHost>, String)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(11.))
            .child(
                div()
                    .id("global-agents-hosts")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .overflow_x_scroll()
                    .children(options.into_iter().enumerate().map(|(ix, (host, label))| {
                        let selected = self.global_agents_host == host;
                        div()
                            .id(("global-agents-host", ix))
                            .debug_selector(move || format!("global-agents-host-{ix}"))
                            .role(Role::Tab)
                            .aria_selected(selected)
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .rounded_full()
                            .px(px(7.))
                            .py(px(3.))
                            .cursor_pointer()
                            .text_color(content(if selected { 0.95 } else { 0.62 }))
                            .when(selected, |d| d.bg(content(0.12)))
                            .hover(|s| s.bg(content(0.1)))
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.global_agents_host = host.clone();
                                cx.notify();
                            }))
                    })),
            )
            .child(
                div()
                    .id("global-agents-mark-read")
                    .debug_selector(|| "global-agents-mark-read".into())
                    .role(Role::Button)
                    .flex_shrink_0()
                    .rounded_md()
                    .px(px(5.))
                    .py(px(3.))
                    .cursor_pointer()
                    .text_color(content(0.72))
                    .hover(|s| s.bg(content(0.1)).text_color(content(1.)))
                    .child(crate::i18n::t("Mark all as read"))
                    .on_click(cx.listener(|this, _, _, cx| this.mark_global_agents_read(cx))),
            )
            .into_any_element()
    }

    /// Popover listing active and pending agents across all projects and hosts,
    /// cleanly separated into Main conversations and Child conversations.
    pub(super) fn global_agents_popover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.global_agents_open || self.app_view_open() || self.settings.is_some() {
            self.global_agents_open = false;
            return None;
        }
        let hosts = self.global_agents_host_options();
        if !hosts.iter().any(|(host, _)| host == &self.global_agents_host) {
            self.global_agents_host = None;
        }
        let snap = self.global_agents_snapshot_for(self.global_agents_host.as_ref(), cx);
        let tab = self.global_agents_tab;
        let viewport_h = f32::from(window.viewport_size().height);
        let max_h = if viewport_h > 0. {
            (viewport_h - 80.).clamp(240., 460.)
        } else {
            440.
        };
        let list_max_h = (max_h - 116.).max(110.);
        let active_counts = match tab {
            GlobalAgentsTab::Main => snap.main_counts,
            GlobalAgentsTab::Subagents => snap.sub_counts,
        };
        let summary = if active_counts.total() == 0 {
            crate::i18n::t("All idle")
        } else {
            Self::global_agents_chip_label(active_counts)
        };
        let make_tab_button = |id: &'static str,
                               selector: &'static str,
                               target: GlobalAgentsTab,
                               label_key: &'static str,
                               count: usize,
                               amber_dot: bool,
                               cx: &mut Context<Self>| {
            let selected = tab == target;
            let text = format!("{} ({count})", crate::i18n::t(label_key));
            div()
                .id(id)
                .debug_selector(move || selector.into())
                .role(Role::Tab)
                .aria_label(text.clone())
                .flex_1()
                .h(px(24.))
                .px_2()
                .rounded_md()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(5.))
                .text_size(px(11.))
                .line_height(px(14.))
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if selected {
                    content(0.95)
                } else {
                    content(0.55)
                })
                .when(selected, |d| d.bg(content(0.12)))
                .when(!selected, |d| {
                    d.hover(|s| s.bg(content(0.07)).text_color(content(0.85)))
                })
                .when(amber_dot, |d| {
                    d.child(div().size(px(5.)).rounded_full().bg(rgb(AMBER)))
                })
                .child(text)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.global_agents_tab = target;
                    cx.notify();
                }))
        };
        let main_tab_button = make_tab_button(
            "global-agents-tab-main",
            "global-agents-tab-main",
            GlobalAgentsTab::Main,
            "Main chats",
            snap.main_counts.total(),
            false,
            cx,
        );
        let sub_tab_button = make_tab_button(
            "global-agents-tab-subagents",
            "global-agents-tab-subagents",
            GlobalAgentsTab::Subagents,
            "Child chats",
            snap.sub_counts.total(),
            snap.sub_counts.needs_input > 0,
            cx,
        );
        let sub_needs_input_banner = (tab == GlobalAgentsTab::Main && snap.sub_counts.needs_input > 0)
            .then(|| {
                let text = count_template(
                    snap.sub_counts.needs_input,
                    "1 subagent needs input",
                    "{count} subagents need input",
                );
                div()
                    .id("global-agents-sub-needs-input")
                    .debug_selector(|| "global-agents-sub-needs-input".into())
                    .role(Role::Button)
                    .aria_label(text.clone())
                    .cursor_pointer()
                    .w_full()
                    .rounded_md()
                    .px_2()
                    .py(px(5.))
                    .bg(gpui::rgba(0xf59e0b20))
                    .hover(|s| s.bg(gpui::rgba(0xf59e0b30)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(px(11.))
                    .line_height(px(14.))
                    .text_color(rgb(AMBER_SOFT))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().size(px(6.)).rounded_full().bg(rgb(AMBER)))
                            .child(text),
                    )
                    .child(icon("chevron-right", 12.).text_color(rgb(AMBER_SOFT)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.global_agents_tab = GlobalAgentsTab::Subagents;
                        cx.notify();
                    }))
                    .into_any_element()
            });
        let rows: Vec<AnyElement> = match tab {
            GlobalAgentsTab::Main => snap
                .main_entries
                .into_iter()
                .enumerate()
                .map(|(ix, entry)| {
                    self.render_global_agent_row(ix, entry, "global-agent-row", cx)
                })
                .collect(),
            GlobalAgentsTab::Subagents => {
                self.render_global_subagent_groups(snap.sub_entries, cx)
            }
        };
        let empty_key = match tab {
            GlobalAgentsTab::Main => "No active or pending main conversations",
            GlobalAgentsTab::Subagents => "No active or pending subagents",
        };
        let body: AnyElement = if rows.is_empty() {
            div()
                .py_4()
                .px_2()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(content(0.45))
                .child(crate::i18n::t(empty_key))
                .into_any_element()
        } else {
            div()
                .id("global-agents-list")
                .overflow_y_scroll()
                .max_h(px(list_max_h))
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(rows)
                .into_any_element()
        };
        let weak = cx.weak_entity();
        Some(
            popover(
                "global-agents-popover",
                Anchor::Slot(self.footer_agents_anchor.clone()),
            )
            .side(Side::Top)
            .align(crate::popover::Align::End)
            .gap(7.)
            .width(360.)
            .max_height(max_h)
            .padding(10.)
            .priority(55)
            .on_dismiss(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.global_agents_open = false;
                    cx.notify();
                });
            })
            .child(
                div()
                    .debug_selector(|| "global-agents-popover".into())
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px(px(2.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(content(0.95))
                                    .child(crate::i18n::t("Global agents")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .line_height(px(14.))
                                    .text_color(content(0.5))
                                    .child(summary),
                            ),
                    )
                    .child(self.render_global_agents_hosts(hosts, cx))
                    .child(
                        div()
                            .p(px(2.))
                            .rounded_lg()
                            .bg(content(0.05))
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .child(main_tab_button)
                            .child(sub_tab_button),
                    )
                    .children(sub_needs_input_banner)
                    .child(body),
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paseo_host::RemoteHostInfo;

    #[gpui::test]
    fn footer_hides_actions_by_default_and_shows_hosts_and_global_agents(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, first, second) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                cx.set_reduce_motion(true);
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PROJECT_SELECTION.into(),
                    serde_json::json!({}),
                );
                shell.workspace.preferences.extra.insert(
                    crate::paseo_host::PASEO_HOSTS.into(),
                    serde_json::to_value(vec![
                        RemoteHostInfo {
                            registration_id: "self".into(),
                            server_id: Some("mac-1".into()),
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
                            registration_id: "devbox-1".into(),
                            server_id: Some("devbox-boe".into()),
                            label: "devbox-boe".into(),
                            enabled: true,
                            status: "error".into(),
                            target_description: "10.0.0.2".into(),
                            ssh_target: None,
                            is_remote: true,
                            connected: false,
                            can_retry_direct: true,
                        },
                    ])
                    .unwrap(),
                );
                shell.remote_marks.insert(first, (true, false));
                shell
                    .remote_details
                    .insert(first, serde_json::json!({ "bucket": "running" }));
                shell.remote_marks.insert(second, (false, true));
                shell
                    .remote_details
                    .insert(second, serde_json::json!({ "bucket": "needs_input" }));
                let (counts, entries) = shell.global_agent_entries(cx);
                assert_eq!(counts.needs_input, 1);
                assert_eq!(counts.working, 1);
                assert_eq!(entries.len(), 2);
                assert_eq!(entries[0].id, second);
                assert_eq!(entries[0].bucket, StatusBucket::NeedsInput);
                assert_eq!(entries[1].id, first);
                assert_eq!(entries[1].bucket, StatusBucket::Working);
                assert!(shell.actions_button(cx).is_none());
                cx.notify();
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("footer-actions").is_none());
        assert!(visual.debug_bounds("footer-hosts").is_some());
        assert!(visual.debug_bounds("footer-global-agents").is_some());
        assert!(visual.debug_bounds("global-agents-popover").is_none());

        window
            .update(cx, |shell, _, cx| {
                shell.global_agents_open = true;
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("global-agents-popover").is_some());
        assert!(visual.debug_bounds("global-agent-row-0").is_some());
        assert!(visual.debug_bounds("global-agent-row-1").is_some());
        let first_row = visual.debug_bounds("global-agent-row-0").unwrap();
        let second_row = visual.debug_bounds("global-agent-row-1").unwrap();
        assert!(first_row.bottom() <= second_row.top());
    }

    #[gpui::test]
    fn global_agents_separates_main_and_subagents_and_surfaces_blocked_children(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, parent, child) = crate::shell::tests::window(cx);
        let cross_host_child = window
            .update(cx, |shell, _, cx| {
                cx.set_reduce_motion(true);
                let cross = {
                    let store = locked(&shell.store).unwrap();
                    store
                        .create("codex", &shell.workspace.project)
                        .unwrap()
                };
                let cross_id = cross.id;
                shell.session_summaries.insert(cross_id, cross);
                shell.order.push(cross_id);

                shell.started_by.insert(child, parent);
                shell.remote_details.insert(
                    parent,
                    serde_json::json!({
                        "bucket": "attention",
                        "paseoAgentId": "agent-parent",
                        "workspaceAnchor": true,
                    }),
                );
                shell.remote_details.insert(
                    child,
                    serde_json::json!({
                        "bucket": "needs_input",
                        "paseoAgentId": "agent-child",
                        "paseoArchiveParentAgentId": "agent-parent",
                    }),
                );
                shell.remote_details.insert(
                    cross_id,
                    serde_json::json!({
                        "bucket": "attention",
                        "paseoAgentId": "agent-cross",
                        "workspaceAnchor": true,
                        "paseoArchiveParentAgentId": null,
                        "paseoSubagentParentId": "agent-parent",
                    }),
                );

                let snap = shell.global_agents_snapshot(cx);
                assert_eq!(snap.main_counts.attention, 1);
                assert_eq!(snap.main_counts.total(), 1);
                assert_eq!(snap.sub_counts.needs_input, 1);
                assert_eq!(snap.sub_counts.attention, 1);
                assert_eq!(snap.sub_counts.total(), 2);
                assert_eq!(snap.main_entries.len(), 1);
                assert_eq!(snap.main_entries[0].id, parent);
                assert_eq!(snap.main_entries[0].subagent_counts.needs_input, 1);
                assert_eq!(snap.main_entries[0].subagent_counts.attention, 1);
                assert_eq!(snap.sub_entries.len(), 2);
                assert_eq!(snap.sub_entries[0].id, child);
                assert_eq!(snap.sub_entries[0].parent_id, Some(parent));
                assert_eq!(snap.sub_entries[1].id, cross_id);
                assert_eq!(snap.sub_entries[1].parent_id, Some(parent));

                shell.global_agents_open = true;
                cx.notify();
                cross_id
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("global-agents-tab-main").is_some());
        assert!(visual.debug_bounds("global-agents-tab-subagents").is_some());
        assert!(visual.debug_bounds("global-agents-sub-needs-input").is_some());
        assert!(visual.debug_bounds("global-agent-row-0").is_some());
        assert!(visual.debug_bounds("global-agent-row-1").is_none());

        // Switch to Child chats tab and verify grouped subagent rendering.
        let sub_tab = visual
            .debug_bounds("global-agents-tab-subagents")
            .unwrap()
            .center();
        visual.simulate_click(sub_tab, gpui::Modifiers::none());
        visual.run_until_parked();
        assert!(visual.debug_bounds("global-subagent-group-0").is_some());
        assert!(visual.debug_bounds("global-subagent-row-0").is_some());
        assert!(visual.debug_bounds("global-subagent-row-1").is_some());

        // When only historical Attention subagents remain and main is Done, chip is Idle.
        window
            .update(cx, |shell, _, cx| {
                shell.remote_details.insert(
                    parent,
                    serde_json::json!({ "bucket": "done", "paseoAgentId": "agent-parent" }),
                );
                shell.remote_details.insert(
                    child,
                    serde_json::json!({
                        "bucket": "done",
                        "paseoAgentId": "agent-child",
                        "paseoArchiveParentAgentId": "agent-parent",
                    }),
                );
                shell.remote_details.insert(
                    cross_host_child,
                    serde_json::json!({
                        "bucket": "attention",
                        "paseoAgentId": "agent-cross",
                        "workspaceAnchor": true,
                        "paseoArchiveParentAgentId": null,
                        "paseoSubagentParentId": "agent-parent",
                    }),
                );
                let snap = shell.global_agents_snapshot(cx);
                assert_eq!(snap.main_counts.total(), 0);
                assert_eq!(snap.sub_counts.attention, 1);
                assert_eq!(
                    Shell::global_agents_chip_summary(&snap),
                    crate::i18n::t("Idle")
                );

                // A foreign-host parent server ID must NEVER attach to a colliding bare local ID,
                // even when same-workspace anchor inference populated `started_by`.
                shell.started_by.insert(cross_host_child, parent);
                shell.remote_details.insert(
                    cross_host_child,
                    serde_json::json!({
                        "bucket": "attention",
                        "paseoAgentId": "agent-cross",
                        "workspaceAnchor": false,
                        "paseoSubagentParentId": "agent-parent",
                        "paseoSubagentParentServerId": "other-unloaded-server",
                    }),
                );
                let snap = shell.global_agents_snapshot(cx);
                assert_eq!(snap.sub_entries.len(), 1);
                assert_eq!(snap.sub_entries[0].id, cross_host_child);
                assert_eq!(snap.sub_entries[0].parent_id, None);
            })
            .unwrap();
    }

    #[gpui::test]
    fn mark_all_read_persists_a_watermark_and_the_chip_only_counts_actionable_agents(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, first, second) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                cx.set_reduce_motion(true);
                shell.remote_details.insert(
                    first,
                    serde_json::json!({ "bucket": "attention", "enteredAt": 1_000u64 }),
                );
                shell.remote_details.insert(
                    second,
                    serde_json::json!({ "bucket": "needs_input" }),
                );
                let snap = shell.global_agents_snapshot(cx);
                assert_eq!(snap.main_counts.attention, 1);
                // History piles up in the list, never in the footer chip.
                let chip = Shell::global_agents_chip_counts(&snap);
                assert_eq!((chip.needs_input, chip.attention), (1, 0));
                assert_eq!(Shell::global_agents_chip_summary(&snap), "1 Needs input");

                shell.mark_global_agents_read(cx);
                let watermark = shell
                    .workspace
                    .preferences
                    .paseo_seen_finished_before_ms()
                    .expect("watermark saved");
                assert!(watermark > 1_000);
                assert!(shell.unseen_finished.is_empty());
                let snap = shell.global_agents_snapshot(cx);
                assert_eq!(snap.main_counts.attention, 0);
                assert_eq!(snap.main_counts.needs_input, 1);

                // Newer completions after the watermark are unread again.
                shell.remote_details.insert(
                    first,
                    serde_json::json!({ "bucket": "attention", "enteredAt": watermark + 5_000 }),
                );
                assert_eq!(shell.global_agents_snapshot(cx).main_counts.attention, 1);
            })
            .unwrap();
    }

    #[gpui::test]
    fn global_agents_host_filter_keeps_only_the_selected_host(cx: &mut gpui::TestAppContext) {
        let (window, first, second) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, _, cx| {
                for id in [first, second] {
                    shell.remote_details.insert(id, serde_json::json!({ "bucket": "needs_input" }));
                }
                let all = shell.global_agents_snapshot_for(None, cx);
                let local = shell.global_agents_snapshot_for(Some(&GlobalAgentsHost::Local), cx);
                let remote = shell.global_agents_snapshot_for(
                    Some(&GlobalAgentsHost::Remote("env-x".into())),
                    cx,
                );
                assert_eq!(all.main_counts.needs_input, 2);
                assert_eq!(local.main_counts.needs_input, 2);
                assert_eq!(remote.main_counts.total(), 0);
            })
            .unwrap();
    }
}
