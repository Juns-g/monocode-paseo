use super::*;
use crate::{
    i18n::t,
    search::{CommandItem, Event, SearchView, Sources},
};
use monocode_core::search::{Scope, Target};

pub(super) struct Open {
    pub(super) view: Entity<SearchView>,
    /// Floating command panel rather than a page with its own tab.
    pub(super) panel: bool,
    restore: Option<FocusHandle>,
    _events: Subscription,
}

impl Shell {
    /// Search is open as a page that replaces the workspace.
    pub(super) fn search_page(&self) -> bool {
        self.app_search.as_ref().is_some_and(|s| !s.panel)
    }
    /// The panel floats over whatever is open, like Quick Open, so nothing
    /// underneath is left or rearranged while searching.
    pub(super) fn search_modal(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.app_search.as_ref().filter(|s| s.panel)?;
        let viewport = window.viewport_size();
        let width = 680f32.min(viewport.width.as_f32() - 32.);
        let anchor = Anchor::Point(gpui::point(
            px((viewport.width.as_f32() - width) / 2.),
            px((viewport.height.as_f32() * 0.14).max(32.)),
        ));
        let weak = cx.weak_entity();
        Some(
            div()
                .absolute()
                .size_full()
                .child(crate::modal::scrim("app-search-scrim"))
                .child(
                    popover("app-search-modal", anchor)
                        .modal_surface(self.workspace.boxy_layout())
                        .width(width)
                        .gap(0.)
                        .priority(80)
                        .on_dismiss(move |window, cx| {
                            let _ = weak.update(cx, |this, cx| this.close_app_search(window, cx));
                        })
                        .child(open.view.clone()),
                )
                .into_any_element(),
        )
    }
    pub(super) fn leave_app_search(&mut self, cx: &mut Context<Self>) {
        if let Some(search) = self.app_search.take() {
            self.saved_search = Some(search.view.read(cx).draft(cx));
        }
    }
    pub(super) fn close_search_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_title_tabs(&[TitleTab::Search], None, window, cx);
    }
    pub(super) fn search_title_tab(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let active = self.app_search.is_some();
        let close = active || width >= TAB_CLOSE_MIN_WIDTH;
        div()
            .id("search-title-tab")
            .debug_selector(|| "search-title-tab".into())
            .group("search-title-tab")
            .role(Role::Tab)
            .aria_label("Search")
            .aria_selected(active)
            .cursor_pointer()
            .w(px(width))
            .h(px(TITLE_BAR_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .relative()
            .child(
                title_tab_plate(active, false)
                    .text_color(content(if active { 1. } else { 0.5 }))
                    .w_full()
                    .min_w_0()
                    .when(close && width >= TAB_CLOSE_MIN_WIDTH, |d| d.pr_7())
                    .when(width < NARROW_TAB, |d| {
                        d.px(px(((width - TAB_TILE.w) / 2.).max(0.)))
                    })
                    .gap(px(TAB_TILE_GAP))
                    .group_hover("search-title-tab", |s| {
                        s.text_color(content(1.)).bg(title_tab_fill(active, true))
                    })
                    .child(mark_tile(
                        &TAB_TILE,
                        Face::Neutral,
                        icon("search", 14.).text_color(crate::tab_tile::tile_ink()),
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(TITLE_TAB_TEXT_SIZE))
                            .child("Search"),
                    ),
            )
            .when(close, |d| {
                d.child(
                    div()
                        .id("close-search-tab")
                        .debug_selector(|| "close-search-tab".into())
                        .role(Role::Button)
                        .aria_label("Close Search")
                        .absolute()
                        .right_1()
                        .top(px(10.))
                        .size(px(20.))
                        .rounded_sm()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(0.)
                        .group_hover("search-title-tab", |s| s.opacity(1.))
                        .hover(|s| s.bg(content(0.1)))
                        .child(icon("close", 12.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_search_tab(window, cx);
                        })),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, _, cx| this.start_tab_drag(TitleTab::Search, event, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.open_menu(
                        MenuTarget::SearchTab,
                        Anchor::Point(event.position),
                        window,
                        cx,
                    )
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_search_tab(window, cx);
                }),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                if std::mem::take(&mut this.skip_tab_click) {
                    return;
                }
                this.open_app_search(window, cx);
            }))
    }
    pub(super) fn close_app_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = self.app_search.take() {
            self.saved_search = Some(search.view.read(cx).draft(cx));
            self.update_chat_visibility(cx);
            if let Some(restore) = search.restore {
                window.focus(&restore, cx);
            } else {
                self.focus_active(window, cx);
            }
            if let Some(tab) = self.active_title_tab(cx) {
                self.remember_title_tab(tab);
            }
            self.persist(cx);
            self.invalidate_chrome(cx);
            cx.notify();
        }
    }
    pub(super) fn open_app_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.workspace.preferences.search_panel
            || crate::paseo_host::project_ui(&self.workspace.preferences);
        self.open_search(panel, window, cx);
    }
    pub(super) fn open_app_search_with_query(
        &mut self,
        query: String,
        literal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search_page() {
            self.close_app_search(window, cx);
        }
        self.open_search(true, window, cx);
        let view = &self.app_search.as_ref().unwrap().view;
        let len = query.len();
        view.update(cx, |view, cx| {
            if literal {
                view.set_literal_query(query, cx);
            } else {
                view.restore_draft((query, Scope::All), cx);
            }
            view.input
                .update(cx, |input, cx| input.select_range(0..len, cx));
        });
    }
    fn open_search(&mut self, panel: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = &self.app_search {
            window.focus(&search.view.focus_handle(cx), cx);
            return;
        }
        self.close_menu(cx);
        self.global_agents_open = false;
        if panel {
            if self.quick_open.is_some() {
                self.close_quick_open(window, cx);
            }
        } else {
            self.close_preview(cx);
            self.leave_app_views(cx);
            if let Some(monos) = &self.monos {
                monos.update(cx, |m, cx| m.close(cx));
            }
            if self.settings.is_some() {
                self.close_settings(window, cx);
            }
        }
        self.navigation_revision += 1;
        let restore = window.focused(cx);
        let conversations = self
            .sessions
            .values()
            .cloned()
            .chain(
                self.monos
                    .as_ref()
                    .map(|m| m.read(cx).search_conversations())
                    .unwrap_or_default(),
            )
            .collect::<Vec<_>>();
        let mut summaries: HashMap<_, _> = self
            .order
            .iter()
            .map(|&id| (id, self.session_metadata(id, cx).summary.clone()))
            .collect();
        summaries.extend(
            conversations
                .iter()
                .map(|s| (s.read(cx).summary.id, s.read(cx).summary.clone())),
        );
        let summaries = summaries.into_values().collect();
        let live = conversations
            .iter()
            // A paged Mono's saved search covers turns not loaded yet.
            .filter(|s| {
                s.read(cx).history_loaded() && s.read(cx).transcript.read(cx).history_complete()
            })
            .map(|s| {
                (
                    s.read(cx).summary.id,
                    Arc::new(s.read(cx).transcript.read(cx).history_rows().to_vec()),
                )
            })
            .collect();
        let cwd = self.working_copy().to_owned();
        let store = self.store.clone();
        let projects = self.workspace.projects.clone();
        let recent = self
            .workspace
            .recent_files
            .get(&cwd)
            .cloned()
            .unwrap_or_default();
        let view = cx.new(|cx| {
            SearchView::new(
                cwd,
                store,
                Sources {
                    summaries,
                    live,
                    projects,
                    recent,
                    commands: self.search_commands(cx),
                    classic: self.workspace.boxy_layout(),
                    panel,
                    logos: self
                        .workspace
                        .project_appearance
                        .iter()
                        .filter_map(|(path, a)| a.logo.clone().map(|logo| (path.clone(), logo)))
                        .collect(),
                },
                cx,
            )
        });
        if let Some(draft) = self.saved_search.clone() {
            view.update(cx, |v, cx| v.restore_draft(draft, cx));
        }
        let events = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &Event, window, cx| match event {
                Event::Close => this.close_app_search(window, cx),
                Event::RunCommand(id) => {
                    this.close_app_search(window, cx);
                    this.run_search_command(id, window, cx);
                }
                Event::Open(target, query) => {
                    this.close_app_search(window, cx);
                    match target {
                        Target::Conversation(id) => this.open_search_session(*id, None, window, cx),
                        Target::Message { session, row } => this.open_search_session(
                            *session,
                            Some((*row, query.clone())),
                            window,
                            cx,
                        ),
                        Target::File { path, location } => {
                            let cwd = this.working_copy().to_owned();
                            this.open_review(
                                crate::review::ReviewTab::File {
                                    cwd,
                                    path: path.clone(),
                                },
                                window,
                                cx,
                            );
                            if let Some((line, column)) = location
                                && let Some(pane) = this.active_review(cx)
                            {
                                pane.update(cx, |p, cx| {
                                    p.navigate_file(*line as usize, *column as usize, cx)
                                });
                            }
                        }
                        Target::Project(path) => this.select_project(path.clone(), window, cx),
                    }
                }
            },
        );
        window.focus(&view.focus_handle(cx), cx);
        self.app_search = Some(Open {
            view,
            panel,
            restore,
            _events: events,
        });
        if panel {
            cx.notify();
            return;
        }
        self.remember_title_tab(TitleTab::Search);
        self.reveal_active_tab(cx);
        self.update_chat_visibility(cx);
        self.persist(cx);
        self.invalidate_chrome(cx);
        cx.notify();
    }
    fn search_commands(&self, cx: &App) -> Vec<CommandItem> {
        let paseo = crate::paseo_host::project_ui(&self.workspace.preferences);
        let (counts, _) = self.global_agent_entries(cx);
        #[rustfmt::skip]
        let entries = [
            ("new-chat", "New chat", "conversation session 新建对话 新建会话", Some("App: New Chat"), "plus"),
            ("switch-model", "Switch Model…", "provider 模型 切换模型", Some("App: Switch Model"), "sparkles"),
            ("global-agents", "Global agents", "active pending 全局 智能体 待处理", None, "bot"),
            ("find-in-conversation", "Find in conversation", "find search 查找 搜索 对话", Some("App: Find in Conversation"), "search"),
            ("toggle-sidebar", "Toggle Sidebar", "sidebar 侧边栏", Some("App: Toggle Sidebar"), "panel-left"),
            ("toggle-panel", "Toggle files and changes", "panel git diff 文件 改动 变更 面板", Some("App: Toggle Session Sidebar"), "panel-right"),
            ("toggle-terminal", "Toggle Terminal", "terminal shell 终端", Some("Terminal: Toggle Dock"), "terminal"),
            ("split-right", "Split right", "split pane 分屏 拆分 向右", Some("Pane: Split Right"), "panel-right"),
            ("split-down", "Split down", "split pane 分屏 拆分 向下", Some("Pane: Split Down"), "panel-bottom"),
            ("focus-other-pane", "Focus other split pane", "split pane focus switch 切换 分屏 焦点", None, "split-flip"),
            ("flip-split", "Flip split panes", "split flip swap reverse 翻转 互换 分屏", None, "split-flip"),
            ("toggle-split-orientation", "Toggle split orientation", "split orientation stack side by side 切换 分屏 方向 上下 左右", None, "split-down"),
            ("equalize-split", "Equalize split", "split resize equal 等宽 等高 等分 分屏", None, "split-equalize"),
            ("separate-split", "Separate split", "split unsplit detach separate 拆开 取消 分屏", None, "split-separate"),
            ("close-other-tabs", "Close Other Tabs", "close tabs 关闭 标签页", Some("Tab: Close Others"), "close"),
            ("copy-resume-command", "Copy CLI resume command", "copy session resume cli shell 复制 命令 续跑", None, "copy"),
            ("archive-chat", "Archive conversation", "archive chat 归档 对话", Some("Session: Archive"), "archive"),
            ("toggle-sounds", "Toggle sounds", "sound mute audio 声音 静音 提示音", None, "bell-off"),
            ("toggle-footer-actions", "Show footer actions", "footer actions 底栏 快捷命令", None, "zap"),
            ("refresh-usage", "Refresh usage", "usage quota refresh 用量 配额 刷新", None, "gauge"),
            ("refresh-hosts", "Refresh hosts", "host server refresh 宿主机 主机 刷新", None, "refresh-cw"),
            ("open-settings", "Open settings", "preferences 打开设置 偏好设置", Some("App: Settings"), "settings"),
            ("switch-layout", "Switch workspace layout", "layout classic focused 布局 工作区", Some("View: Switch Workspace Layout"), "dashboard"),
            ("switch-workspace-style", "Switch rounded or boxy workspace", "layout style 圆角 方角 工作区 样式", Some("View: Switch Workspace Style"), "app-window"),
        ];
        let can_resume = self
            .active_resume_session()
            .is_some_and(|id| self.resume_command(id, cx).is_ok());
        let in_split = self
            .workspace
            .active_tab()
            .is_some_and(|tab| self.workspace.layout(tab).is_split());
        let mut commands: Vec<_> = entries
            .into_iter()
            .filter(|(id, ..)| match *id {
                "refresh-hosts" => paseo,
                "copy-resume-command" => can_resume,
                "focus-other-pane"
                | "flip-split"
                | "toggle-split-orientation"
                | "equalize-split"
                | "separate-split" => in_split,
                _ => true,
            })
            .map(|(id, label, keywords, shortcut, icon)| CommandItem {
                id: id.into(),
                label: t(label),
                keywords: format!("{label} {keywords}"),
                shortcut: shortcut.and_then(|command| {
                    crate::settings::command_shortcut(&self.workspace.preferences, command)
                }),
                icon,
                command_only: matches!(id, "archive-chat" | "close-other-tabs"),
                detail: match id {
                    "global-agents" if counts.total() > 0 => Some(format!(
                        "{} {} · {} {}",
                        counts.working,
                        t("Working"),
                        counts.pending(),
                        t("Pending"),
                    )),
                    "toggle-sounds" => Some(t(if self.workspace.preferences.sounds {
                        "On"
                    } else {
                        "Off"
                    })),
                    "toggle-footer-actions" => Some(t(
                        if self.workspace.preferences.show_footer_actions {
                            "On"
                        } else {
                            "Off"
                        },
                    )),
                    _ => None,
                },
            })
            .collect();
        if paseo {
            commands.extend(self.paseo_hosts().into_iter().filter_map(|host| {
                let server_id = host.server_id.filter(|id| host.enabled && !id.is_empty())?;
                let name = if !host.is_remote && host.label == "Local Mac" {
                    t("Local Mac")
                } else {
                    host.label
                };
                let status = match host.status.as_str() {
                    _ if !host.is_remote => "Local",
                    _ if self.paseo_connecting_host.as_deref() == Some(server_id.as_str()) => {
                        "Connecting…"
                    }
                    "connecting" => "Connecting…",
                    _ if host.connected => "Connected",
                    "online" => "Online",
                    _ => "Offline",
                };
                Some(CommandItem {
                    id: format!("host:{server_id}"),
                    label: t("Switch host: {name}").replace("{name}", &name),
                    keywords: format!("switch host server 宿主机 主机 切换 {server_id}"),
                    shortcut: None,
                    icon: "globe",
                    command_only: false,
                    detail: Some(t(status)),
                })
            }));
        }
        commands
    }
    fn active_resume_session(&self) -> Option<i64> {
        self.workspace
            .active
            .map(|id| self.workspace.session_for_pane(id))
    }
    fn run_search_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let dispatch = |action: Box<dyn gpui::Action>, window: &mut Window, cx: &mut Context<Self>| {
            let focus = self.focus.clone();
            window.defer(cx, move |window, cx| {
                focus.dispatch_action(action.as_ref(), window, cx);
            });
        };
        match id {
            "new-chat" => self.new_chat(cx),
            "switch-model" => dispatch(Box::new(SwitchModel), window, cx),
            "global-agents" => {
                if self.settings.is_some() {
                    self.close_settings(window, cx);
                }
                if self.app_view_open() {
                    self.close_app_view(window, cx);
                }
                self.global_agents_open = true;
                cx.notify();
            }
            "find-in-conversation" => self.open_conversation_find(window, cx),
            "toggle-sidebar" => dispatch(Box::new(ToggleSidebar), window, cx),
            "toggle-panel" => dispatch(Box::new(ToggleRightPanel), window, cx),
            "toggle-terminal" => dispatch(Box::new(ToggleTerminal), window, cx),
            "split-right" => dispatch(Box::new(SplitRight), window, cx),
            "split-down" => dispatch(Box::new(SplitDown), window, cx),
            "focus-other-pane" => dispatch(Box::new(FocusOtherPane), window, cx),
            "flip-split" => dispatch(Box::new(FlipSplit), window, cx),
            "toggle-split-orientation" => dispatch(Box::new(ToggleSplitOrientation), window, cx),
            "equalize-split" => dispatch(Box::new(EqualizeSplit), window, cx),
            "separate-split" => dispatch(Box::new(SeparateSplit), window, cx),
            "close-other-tabs" => dispatch(Box::new(CloseOtherTabs), window, cx),
            "copy-resume-command" => {
                if let Some(id) = self.active_resume_session() {
                    self.copy_resume_command(id, cx);
                }
            }
            "archive-chat" => {
                self.archive_active_session(window, cx);
                self.archive_shortcut_held = false;
            }
            "toggle-sounds" | "toggle-footer-actions" => {
                let prefs = &mut self.workspace.preferences;
                if id == "toggle-sounds" {
                    prefs.sounds = !prefs.sounds;
                } else {
                    prefs.show_footer_actions = !prefs.show_footer_actions;
                }
                self.sync_settings(cx);
                self.persist(cx);
                cx.notify();
            }
            "refresh-usage" => self.usage_footer.update(cx, |f, cx| f.refresh(true, cx)),
            "refresh-hosts" => self.refresh_paseo_hosts(cx),
            "open-settings" => dispatch(Box::new(OpenSettings), window, cx),
            "switch-layout" => dispatch(Box::new(ToggleLayout), window, cx),
            "switch-workspace-style" => dispatch(Box::new(ToggleWorkspaceStyle), window, cx),
            _ if let Some(server_id) = id.strip_prefix("host:") => {
                self.switch_paseo_host(server_id.to_owned(), None, window, cx);
            }
            _ => {}
        }
    }
    fn open_search_session(
        &mut self,
        id: i64,
        jump: Option<(usize, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.ensure_session(id, cx) {
            self.open(id, window, cx);
            if let Some((row, query)) = jump {
                view.update(cx, |v, cx| v.reveal_search(row, query, cx));
            }
            return;
        }
        if let Some(monos) = &self.monos
            && let Some(view) = monos.update(cx, |m, cx| m.open_search_session(id, window, cx))
        {
            if let Some((row, query)) = jump {
                view.update(cx, |v, cx| v.reveal_search(row, query, cx));
            }
            return;
        }
        let store = self.store.clone();
        let revision = self.navigation_revision;
        let work = cx.background_executor().spawn(async move {
            locked(&store)?
                .sessions()?
                .into_iter()
                .find(|s| s.id == id)
                .ok_or_else(|| "Conversation no longer exists".to_owned())
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.navigation_revision != revision {
                    return;
                }
                match result {
                    Ok(summary) => {
                        this.add(summary, cx);
                        this.open(id, window, cx);
                        if let Some((row, query)) = jump {
                            this.sessions[&id].update(cx, |v, cx| v.reveal_search(row, query, cx));
                        }
                    }
                    Err(error) => {
                        this.error = Some(error);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
    pub(super) fn sync_mono_search(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &self.app_search else {
            return;
        };
        let views = self
            .monos
            .as_ref()
            .map(|m| m.read(cx).search_conversations())
            .unwrap_or_default();
        for view in views {
            let transcript = view.read(cx).transcript.read(cx);
            if !transcript.history_complete() {
                continue;
            }
            let rows = Arc::new(transcript.history_rows().to_vec());
            let summary = view.read(cx).summary.clone();
            search
                .view
                .update(cx, |v, cx| v.update_session(summary, rows, cx));
        }
    }
    pub(super) fn sync_search_session(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(search) = &self.app_search else {
            return;
        };
        let Some(session) = self.sessions.get(&id) else {
            return;
        };
        let session = session.read(cx);
        let transcript = session.transcript.read(cx);
        if !transcript.history_complete() {
            return;
        }
        let summary = session.summary.clone();
        let rows = Arc::new(transcript.history_rows().to_vec());
        search
            .view
            .update(cx, |v, cx| v.update_session(summary, rows, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    const MODIFIER: &str = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };

    #[gpui::test]
    fn command_center_shortcuts_and_resume_command(cx: &mut TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            super::super::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let (window, first, _) = crate::shell::tests::window(cx);
        window.update(cx, |shell, w, cx| {
            shell.open(first, w, cx);
            let prefs = &mut shell.workspace.preferences;
            prefs.keybindings.insert("App: New Chat".into(), Some(format!("{MODIFIER}-shift-y")));
            prefs.keybindings.insert("View: Switch Workspace Style".into(), None);
            let commands = shell.search_commands(cx);
            let shortcut = |id: &str| commands.iter().find(|c| c.id == id).unwrap().shortcut.as_deref();
            let default = if cfg!(target_os = "macos") { "⌘F" } else { "Ctrl+F" };
            let rebound = if cfg!(target_os = "macos") { "⌘⇧Y" } else { "Ctrl+Shift+Y" };
            assert_eq!(shortcut("find-in-conversation"), Some(default));
            assert_eq!(shortcut("new-chat"), Some(rebound));
            assert_eq!(shortcut("switch-workspace-style"), None);
            assert!(!commands.iter().any(|c| c.id == "copy-resume-command"));
            let mut stored = monocode_core::agent::Settings::default();
            stored.worktree_cwd = Some("/work/stored-tree".into());
            locked(&shell.store).unwrap().save_agent_settings(first, &stored).unwrap();
            shell.session_summaries.get_mut(&first).unwrap().provider_id = Some("test-id".into());
            let view = shell.sessions.remove(&first).unwrap();
            assert_eq!(shell.resume_command(first, cx).unwrap(),
                "cd '/work/stored-tree' && codex resume 'test-id'");
            shell.sessions.insert(first, view);
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |shell, w, cx| {
            shell.sessions[&first].update(cx, |chat, _| {
                chat.summary.provider_id = Some("test-id".into());
                chat.settings.worktree_cwd = Some("/work/live-tree".into());
            });
            assert!(shell.session_menu_items(first, cx).iter().any(|item| {
                matches!(item, MenuItem::Action(action) if action.id == "copy-resume-command" && !action.disabled)
            }));
            shell.open_app_search_with_query("> copy cli resume command".into(), false, w, cx);
        }).unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();
        assert_eq!(
            visual.read_from_clipboard().unwrap().text().as_deref(),
            Some("cd '/work/live-tree' && codex resume 'test-id'")
        );
        assert!(visual.debug_bounds("copy-resume-notice").is_some());
    }

    #[gpui::test]
    fn app_search_restores_draft_and_opens_cross_project_result(cx: &mut TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            super::super::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let (window, a, b) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, w, cx| {
                shell.open(b, w, cx);
                let input = shell.sessions[&b].read(cx).input.clone();
                input.update(cx, |i, cx| i.set_text("preserve this draft".into(), cx));
                w.focus(&input.focus_handle(cx), cx);
                shell.sessions[&a]
                    .update(cx, |v, _| v.summary.title = "Needle conversation".into());
                shell.focus_search(w, cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.refresh().unwrap();
        window
            .update(cx, |shell, w, cx| {
                let view = &shell.app_search.as_ref().unwrap().view;
                assert!(view.focus_handle(cx).is_focused(w));
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "escape");
        cx.run_until_parked();
        window
            .update(cx, |shell, w, cx| {
                assert!(shell.app_search.is_none());
                let input = &shell.sessions[&b].read(cx).input;
                assert_eq!(input.read(cx).content, "preserve this draft");
                assert!(input.focus_handle(cx).is_focused(w));
                shell.focus_search(w, cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_input(window.into(), "Needle");
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "enter");
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                assert!(shell.app_search.is_none());
                assert_eq!(shell.workspace.active, Some(a));
                assert_eq!(shell.workspace.project, "/work/another-project");
                assert_eq!(
                    shell.sessions[&b].read(cx).input.read(cx).content,
                    "preserve this draft"
                );
            })
            .unwrap();
    }
    #[gpui::test]
    fn app_search_shares_tab_sizing_order_cycle_and_close(cx: &mut TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            super::super::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let (window, _, _) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, w, cx| {
                shell.workspace.preferences.session_title_header = "tabs".into();
                for _ in 0..10 {
                    let summary = locked(&shell.store)
                        .unwrap()
                        .create("codex", &shell.workspace.project)
                        .unwrap();
                    let id = summary.id;
                    shell.add(summary, cx);
                    shell.open(id, w, cx);
                }
                shell.open_app_search(w, cx);
                assert_eq!(shell.visible_tabs(cx).last(), Some(&TitleTab::Search));
                assert_eq!(shell.active_title_tab(cx), Some(TitleTab::Search));
            })
            .unwrap();
        cx.run_until_parked();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        let strip = visual.debug_bounds("title-tab-strip").unwrap();
        let search = visual.debug_bounds("search-title-tab").unwrap();
        assert!(search.left() >= strip.left(), "Search sits in the strip");
        assert_eq!(search.size.width, px(SELECTED_TAB_MIN_WIDTH));
        window
            .update(visual, |shell, w, cx| {
                assert!(shell.tab_scroll.max_offset().x > px(0.), "overflow scrolls");
                shell.cycle(-1, w, cx);
                assert!(shell.app_search.is_none());
                assert!(matches!(
                    shell.active_title_tab(cx),
                    Some(TitleTab::Session(_))
                ));
                shell.cycle(1, w, cx);
                assert!(shell.app_search.is_some());
                shell.reorder_title_tab(&TitleTab::Search, 0, cx);
                assert_eq!(shell.visible_tabs(cx).first(), Some(&TitleTab::Search));
                shell.run_title_tab_menu(TitleTab::Search, "right", w, cx);
                assert_eq!(shell.visible_tabs(cx), vec![TitleTab::Search]);
                assert!(shell.app_search.is_some());
                shell.close_search_tab(w, cx);
                assert!(!shell.workspace.title_order.contains(&TitleTab::Search));
                assert!(shell.app_search.is_none() && shell.saved_search.is_none());
            })
            .unwrap();
        visual.run_until_parked();
    }
    #[gpui::test]
    fn search_panel_preference_floats_over_the_workspace_without_a_tab(cx: &mut TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            super::super::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let (window, _, active) = crate::shell::tests::window(cx);
        let tabs = window
            .update(cx, |shell, w, cx| {
                assert!(
                    !shell.workspace.preferences.search_panel,
                    "search opens as a page by default"
                );
                shell.workspace.preferences.search_panel = true;
                let tabs = shell.visible_tabs(cx);
                shell.open_app_search(w, cx);
                tabs
            })
            .unwrap();
        cx.run_until_parked();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("app-search").is_some());
        assert!(visual.debug_bounds("title-tab-strip").is_some());
        window
            .update(visual, |shell, _, cx| {
                assert!(!shell.search_page());
                assert_eq!(shell.visible_tabs(cx), tabs);
                assert!(!shell.workspace.title_order.contains(&TitleTab::Search));
                assert_eq!(shell.active_title_tab(cx), Some(TitleTab::Session(active)));
            })
            .unwrap();
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        window
            .update(visual, |shell, w, cx| {
                assert!(shell.app_search.is_none());
                assert!(shell.saved_search.is_some());
                // Switching back to the page style takes effect on the next open.
                shell.workspace.preferences.search_panel = false;
                shell.open_app_search(w, cx);
                assert!(shell.search_page());
                assert_eq!(shell.active_title_tab(cx), Some(TitleTab::Search));
            })
            .unwrap();
    }

    #[gpui::test]
    fn paseo_command_center_prefills_and_runs_commands(cx: &mut TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            super::super::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let (window, first, _) = crate::shell::tests::window(cx);
        let project = "remote://cmdk-local/work/project";
        window
            .update(cx, |shell, w, cx| {
                use serde_json::json;
                assert!(!shell.workspace.preferences.search_panel);
                shell.workspace.add_project(project);
                shell.remote_details.insert(first, json!({"bucket": "running"}));
                shell.workspace.preferences.extra.extend([
                    (crate::paseo_host::PROJECT_SELECTION.into(), json!({})),
                    ("paseo_environment".into(), json!("cmdk-local")),
                    (crate::paseo_host::PASEO_HOSTS.into(), json!([
                        {"serverId": "cmdk-local", "enabled": true, "label": "Test host"},
                        {"serverId": "disabled", "enabled": false}
                    ])),
                ]);
                let commands = shell.search_commands(cx);
                assert!(commands
                    .iter()
                    .any(|cmd| cmd.id == "global-agents" && cmd.detail.is_some()));
                assert!(!commands.iter().any(|cmd| cmd.id == "host:disabled"));
                shell.open_app_search(w, cx);
                assert!(shell.app_search.as_ref().unwrap().panel);
                assert!(!shell.visible_tabs(cx).contains(&TitleTab::Search));
                shell.close_app_search(w, cx);
                shell.open_app_search_with_query("Replace me".into(), false, w, cx);
                let search = shell.app_search.as_ref().unwrap();
                assert!(search.panel && search.view.focus_handle(cx).is_focused(w));
                assert_eq!(search.view.read(cx).draft(cx).0, "Replace me");
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_input(window.into(), "global agents");
        cx.simulate_keystrokes(window.into(), "enter");
        let original_sounds = window
            .update(cx, |shell, w, cx| {
                assert!(shell.global_agents_open && shell.app_search.is_none());
                shell.open_app_search_with_query("静音".into(), false, w, cx);
                shell.workspace.preferences.sounds
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "enter");
        window
            .update(cx, |shell, w, cx| {
                assert_ne!(shell.workspace.preferences.sounds, original_sounds);
                shell.open_app_search_with_query("> cmdk-local".into(), false, w, cx);
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "enter");
        window
            .update(cx, |shell, _, _| {
                assert!(shell.app_search.is_none());
                assert_eq!(shell.workspace.project, project);
            })
            .unwrap();
    }

    #[gpui::test]
    fn command_center_and_conversation_find_bridge_both_directions(cx: &mut TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            super::super::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let (window, first, _) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, w, cx| {
                shell.workspace.preferences.search_panel = true;
                shell.open(first, w, cx);
                shell.open_app_search_with_query("> find in conversation".into(), false, w, cx);
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();
        assert!(visual.debug_bounds("conversation-find-bar").is_some());
        visual.simulate_input("> TODO");
        visual.run_until_parked();
        let global = visual.debug_bounds("conversation-find-global").unwrap();
        visual.simulate_click(global.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("conversation-find-bar").is_none());
        window
            .update(visual, |shell, _, cx| {
                let search = shell.app_search.as_ref().expect("global search opened");
                assert!(search.panel);
                assert_eq!(search.view.read(cx).draft(cx).0, "> TODO");
                // Literal query from Cmd+F does NOT enter command-only mode.
                assert!(!search.view.read(cx).is_command_mode());
            })
            .unwrap();
    }

    #[gpui::test]
    fn full_page_search_runs_workspace_command_without_dropping_focus(cx: &mut TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            super::super::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let (window, first, _) = crate::shell::tests::window(cx);
        let before = window
            .update(cx, |shell, w, cx| {
                shell.workspace.preferences.search_panel = false;
                shell.open(first, w, cx);
                let visible = shell.workspace.sidebar_visible;
                shell.open_app_search(w, cx);
                assert!(!shell.app_search.as_ref().unwrap().panel);
                visible
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.simulate_input("> toggle sidebar");
        visual.run_until_parked();
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();
        window
            .update(visual, |shell, _, _| {
                assert!(shell.app_search.is_none());
                assert_ne!(shell.workspace.sidebar_visible, before);
            })
            .unwrap();
    }
}
