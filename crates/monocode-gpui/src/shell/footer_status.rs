//! Footer status controls: Paseo host connection status and a global active/pending
//! agent summary chip with a quick-jump popover across all projects and hosts.
use super::*;
use crate::paseo_host::{RemoteHostInfo, StatusBucket};
use std::cmp::Reverse;

const GREEN: u32 = 0x4ade80;
const AMBER: u32 = 0xf59e0b;
const AMBER_SOFT: u32 = 0xfbbf24;
const RED: u32 = 0xf87171;
const TEAL: u32 = 0x34d399;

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
}

fn host_display_name(host: &RemoteHostInfo) -> String {
    if !host.is_remote && host.label == "Local Mac" {
        crate::i18n::t("Local Mac")
    } else {
        host.label.clone()
    }
}

fn host_visual(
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
        (crate::i18n::t("Connecting…"), rgb(AMBER_SOFT).into(), false, false)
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

fn host_enabled(host: &RemoteHostInfo) -> bool {
    !host.is_remote || (host.enabled && host.status != "disabled")
}

fn host_online(host: &RemoteHostInfo) -> bool {
    !host.is_remote || (host.enabled && (host.connected || host.status == "online"))
}

fn bucket_colors(bucket: StatusBucket) -> (gpui::Hsla, gpui::Hsla) {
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
        let mut items = Vec::with_capacity(hosts.len() + 3);
        items.push(MenuItem::Header(crate::i18n::t("Hosts").into()));
        for host in hosts {
            let is_current = host
                .server_id
                .as_deref()
                .is_some_and(|id| active_env.as_deref() == Some(id));
            let (status_label, dot_color, selectable, _) =
                host_visual(&host, self.paseo_connecting_host.as_deref());
            let action_id = match &host.server_id {
                Some(id) => format!("paseo-host:{id}"),
                None => format!("paseo-host-unready:{}", host.registration_id),
            };
            items.push(
                MenuAction::new(action_id, host_display_name(&host))
                    .icon(if host.is_remote {
                        "globe"
                    } else {
                        "circle-dot"
                    })
                    .icon_color(dot_color)
                    .value(status_label)
                    .checked(is_current)
                    .disabled(!selectable || self.paseo_connecting_host.is_some())
                    .into(),
            );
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
            self.refresh_paseo_hosts(cx);
        } else if let Some(server_id) = action.strip_prefix("paseo-host:") {
            self.switch_paseo_host(server_id.to_owned(), None, window, cx);
        }
    }

    pub(super) fn global_agent_entries(
        &self,
        cx: &App,
    ) -> (GlobalAgentCounts, Vec<GlobalAgentEntry>) {
        let hosts = self.paseo_hosts();
        let multi_host = hosts.len() > 1;
        let host_by_env: HashMap<&str, String> = hosts
            .iter()
            .filter_map(|h| Some((h.server_id.as_deref()?, host_display_name(h))))
            .collect();
        let mut counts = GlobalAgentCounts::default();
        let mut entries = Vec::new();
        for id in &self.order {
            if !self.session_summaries.contains_key(id) && !self.sessions.contains_key(id) {
                continue;
            }
            let m = self.session_metadata(*id, cx);
            if m.summary.archived {
                continue;
            }
            let details = self
                .remote_details
                .get(id)
                .unwrap_or(&serde_json::Value::Null);
            let mut bucket = StatusBucket::from_details(details, m.busy, m.needs_approval());
            if bucket == StatusBucket::Done && self.unseen_finished.contains(id) {
                bucket = StatusBucket::Attention;
            }
            match bucket {
                StatusBucket::NeedsInput => counts.needs_input += 1,
                StatusBucket::Failed => counts.failed += 1,
                StatusBucket::Attention => counts.attention += 1,
                StatusBucket::Working => counts.working += 1,
                StatusBucket::Done => continue,
            }
            let host_label = if multi_host {
                monocode_core::remote::parse_remote_path(&m.summary.cwd)
                    .and_then(|p| host_by_env.get(p.environment_id.as_str()).cloned())
            } else {
                None
            };
            entries.push(GlobalAgentEntry {
                id: *id,
                bucket,
                title: m.display_title(),
                project: self.project_label(&m.summary.cwd),
                host_label,
                provider: m.summary.provider.clone(),
                updated_at: m.summary.updated_at,
                active: self.workspace.active == Some(*id) && !self.mono_active(cx),
            });
        }
        entries.sort_by_key(|e| (e.bucket, Reverse(e.updated_at), e.id));
        (counts, entries)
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

    /// Footer chip summarizing active and pending agents across every project and host.
    pub(super) fn footer_agents_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.app_view_open() {
            return None;
        }
        let (counts, _) = self.global_agent_entries(cx);
        let open = self.global_agents_open;
        let classic = self.workspace.boxy_layout();
        let dot_color = if counts.needs_input > 0 {
            rgb(AMBER).into()
        } else if counts.failed > 0 {
            rgb(RED).into()
        } else if counts.attention > 0 {
            rgb(TEAL).into()
        } else if counts.working > 0 {
            accent_color()
        } else {
            content(0.32)
        };
        let label = Self::global_agents_chip_label(counts);
        let text_color = if open {
            content(1.)
        } else if counts.needs_input > 0 {
            rgb(AMBER_SOFT).into()
        } else if counts.failed > 0 {
            rgb(RED).into()
        } else if counts.total() > 0 {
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

    /// Popover listing active and pending agents across all projects and hosts.
    pub(super) fn global_agents_popover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.global_agents_open || self.app_view_open() || self.settings.is_some() {
            self.global_agents_open = false;
            return None;
        }
        let (counts, entries) = self.global_agent_entries(cx);
        let viewport_h = f32::from(window.viewport_size().height);
        let max_h = if viewport_h > 0. {
            (viewport_h - 80.).clamp(220., 440.)
        } else {
            420.
        };
        let list_max_h = (max_h - 54.).max(140.);
        let summary = if counts.total() == 0 {
            crate::i18n::t("All idle")
        } else {
            Self::global_agents_chip_label(counts)
        };
        let rows: Vec<AnyElement> = entries
            .into_iter()
            .enumerate()
            .map(|(ix, entry)| {
                let id = entry.id;
                let (badge_fg, badge_bg) = bucket_colors(entry.bucket);
                let badge_label = crate::i18n::t(entry.bucket.label());
                let meta = match &entry.host_label {
                    Some(host) if !entry.project.is_empty() => format!("{} · {host}", entry.project),
                    Some(host) => host.clone(),
                    None => entry.project.clone(),
                };
                div()
                    .id(("global-agent-row", id as usize))
                    .debug_selector(move || format!("global-agent-row-{ix}"))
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
            })
            .collect();
        let body: AnyElement = if rows.is_empty() {
            div()
                .py_4()
                .px_2()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(content(0.45))
                .child(crate::i18n::t("No active or pending agents"))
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
            .width(340.)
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
                            .pb(px(4.))
                            .border_b_1()
                            .border_color(content(0.08))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(content(0.95))
                                    .child(crate::i18n::t("Global agents")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(content(0.5))
                                    .child(summary),
                            ),
                    )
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
}
