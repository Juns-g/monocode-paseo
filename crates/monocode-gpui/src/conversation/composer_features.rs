use super::*;
use std::path::PathBuf;

pub(super) const LARGE_PASTE_BYTES: usize = 32 * 1024;
pub(super) const PASEO_MAX_TEXT_ATTACHMENT_BYTES: u64 = 2 * 1024 * 1024;
const PASEO_TEXT_ATTACHMENT_SIZE_ERROR: &str = "Paseo text attachments must be 2 MB or smaller.";

pub(super) fn has_txt_extension(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
}


pub(crate) struct StartOrchestration(pub monocode_core::orchestration::Plan);
pub(crate) struct StopOrchestration;

impl Conversation {
    pub(super) fn busy_enter_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.busy {
            return None;
        }
        let steer = self.steers_follow_up(false, cx);
        let label = if steer { "Enter: Steer" } else { "Enter: Queue" };
        let enabled = self.can_steer_follow_up();
        Some(paseo_capsule("composer-enter-follow-up")
            .role(Role::Button)
            .aria_label(crate::i18n::t(label))
            .when(enabled, |d| d.cursor_pointer().hover(|style| style.bg(content(0.11))))
            .child(icon(if steer { "queue-steer" } else { "queue-list" }, 12.))
            .child(crate::i18n::t(label))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.busy && enabled {
                    this.follow_ups.enter_steers = Some(!steer);
                    cx.notify();
                }
            }))
            .into_any_element())
    }

    pub(crate) fn request_folder(&mut self, cx: &mut Context<Self>) {
        if self.settings.mono.is_none() {
            self.completion
                .update(cx, |completion, cx| completion.dismiss(cx));
            cx.emit(ChooseFolder(self.composer_anchor.clone()));
            cx.notify();
        }
    }
    pub(crate) fn folder_chosen(&mut self, cx: &mut Context<Self>) {
        self.folder_selected = true;
        let text = self.input.read(cx).content.clone();
        if text.trim().eq_ignore_ascii_case("/add-to-folder") {
            self.input
                .update(cx, |input, cx| input.set_text(format!("{text} "), cx));
        }
    }
    pub(crate) fn set_app_environment(
        &mut self,
        environment: std::collections::HashMap<String, String>,
    ) {
        self.app_environment = environment;
    }
    pub(crate) fn enable_mode(&mut self, id: &str, cx: &mut Context<Self>) {
        let enabled = match id {
            "draft" => self.follow_ups.draft_selected,
            "plan" => self.settings.plan,
            "operator" => self.settings.operator,
            "orchestrator" => self.settings.orchestrator,
            _ => true,
        };
        if !enabled {
            self.toggle_mode(id, cx);
        }
    }
    pub(crate) fn clear_mode(&mut self, id: &str, cx: &mut Context<Self>) {
        let enabled = match id {
            "draft" => &mut self.follow_ups.draft_selected,
            "plan" => &mut self.settings.plan,
            "operator" => &mut self.settings.operator,
            "orchestrator" => &mut self.settings.orchestrator,
            _ => return,
        };
        if *enabled {
            // The input has already been edited. Clearing its old mode must
            // preserve the replacement text and the user's caret position.
            *enabled = false;
            self.save_settings(cx);
            cx.notify();
        }
    }
    pub(super) fn clear_submitted_mode(&mut self, cx: &mut Context<Self>) {
        // The accepted turn or queue item already owns its mode. The empty
        // composer starts a fresh draft, matching Composer.tsx's submit reset.
        self.settings.plan = false;
        self.settings.operator = false;
        self.settings.orchestrator = false;
        self.input
            .update(cx, |input, cx| input.selected_command(None, cx));
        self.save_settings(cx);
        cx.notify();
    }
    pub(crate) fn toggle_mode(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.is_remote() && matches!(id, "operator" | "orchestrator") {
            self.status = "This mode is not available on remote projects.".into();
            cx.notify();
            return;
        }
        if id != "draft" {
            self.follow_ups.draft_selected = false;
        }
        match id {
            "draft" => {
                self.follow_ups.draft_selected = !self.follow_ups.draft_selected;
                self.settings.plan = false;
                self.settings.operator = false;
                self.settings.orchestrator = false;
            }
            "plan" => {
                self.settings.plan = !self.settings.plan;
                self.settings.orchestrator = false;
                self.settings.operator = false;
            }
            "operator" => {
                self.settings.operator = !self.settings.operator;
                self.settings.plan = false;
                self.settings.orchestrator = false;
            }
            "orchestrator" => {
                self.settings.orchestrator = !self.settings.orchestrator;
                self.settings.plan = false;
                self.settings.operator = false;
            }
            _ => return,
        }
        let selected = if self.follow_ups.draft_selected {
            Some("draft")
        } else if self.settings.orchestrator {
            Some("orchestrator")
        } else if self.settings.plan {
            Some("plan")
        } else if self.settings.operator {
            Some("operator")
        } else {
            None
        };
        self.input.update(cx, |input, cx| {
            let leading = input::Command::leading(&input.content);
            if leading.map(input::Command::name) != selected {
                let body = leading.map_or(input.content.as_ref(), |mode| {
                    input.content[mode.name().len() + 1..].trim_start()
                });
                let next =
                    selected.map_or_else(|| body.to_owned(), |name| format!("/{name} {body}"));
                input.set_text(next, cx);
            }
        });
        self.save_settings(cx);
        cx.notify();
    }
    pub(super) fn consume_mode_command(
        &mut self,
        mut text: String,
        cx: &mut Context<Self>,
    ) -> String {
        for mode in ["plan", "operator", "orchestrator"] {
            if let Some(rest) = monocode_core::composer::consume_command(&text, mode) {
                let rest = rest.to_owned();
                match mode {
                    "plan" => {
                        self.settings.plan = true;
                        self.settings.orchestrator = false;
                        self.settings.operator = false;
                    }
                    "operator" => {
                        self.settings.operator = true;
                        self.settings.plan = false;
                        self.settings.orchestrator = false;
                    }
                    _ => {
                        self.settings.orchestrator = true;
                        self.settings.plan = false;
                        self.settings.operator = false;
                    }
                }
                self.save_settings(cx);
                text = if rest.is_empty() && mode == "operator" {
                    "Explain what you can do in MonoCode with the app CLI.".into()
                } else {
                    rest
                };
                break;
            }
        }
        text
    }
    pub(super) fn paseo_allows_text_attachments(&self) -> bool {
        self.remote_state.capabilities.contains("paseo.text-attachments")
    }
    pub(super) fn choose_attachments(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(
                if self.paseo_controls() && !self.paseo_allows_text_attachments() {
                    "Attach images"
                } else {
                    "Attach files"
                }
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                let _ = this.update(cx, |this, cx| this.add_attachments(paths, cx));
            }
        })
        .detach();
    }
    pub(super) fn paste_attachments(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(clipboard) = cx.read_from_clipboard() else {
            return false;
        };
        let paths: Vec<_> = clipboard
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                gpui::ClipboardEntry::ExternalPaths(paths) => Some(paths.paths().to_vec()),
                _ => None,
            })
            .flatten()
            .collect();
        if !paths.is_empty() {
            self.add_attachments(paths, cx);
            return true;
        }
        let images: Vec<_> = clipboard
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                gpui::ClipboardEntry::Image(image) => Some(image.clone()),
                _ => None,
            })
            .collect();
        let text = if images.is_empty() {
            clipboard.text().filter(|text| text.len() > LARGE_PASTE_BYTES)
        } else {
            None
        };
        if images.is_empty() && text.is_none() {
            return false;
        }
        let paseo = self.paseo_controls();
        if text.is_some() && paseo && !self.paseo_allows_text_attachments() {
            self.attachment_error = Some(crate::i18n::t(
                "This Paseo host only supports image attachments. Use Paste as plain text for up to 64 KB, or split the text.",
            ));
            cx.notify();
            return true;
        }
        if paseo && text.as_ref().is_some_and(|text| text.len() as u64 > PASEO_MAX_TEXT_ATTACHMENT_BYTES) {
            self.attachment_error = Some(crate::i18n::t(PASEO_TEXT_ATTACHMENT_SIZE_ERROR));
            cx.notify();
            return true;
        }
        if self.attaching {
            if text.is_some() {
                self.attachment_error = Some(crate::i18n::t(
                    "Wait for the current attachment to finish, then paste again.",
                ));
                cx.notify();
            }
            return true;
        }
        self.attaching = true;
        let store = self.store.clone();
        let id = self.summary.id;
        let mut all = self.attachments.clone();
        let existing = all.len();
        let work = cx.background_executor().spawn(async move {
            if all.len() + images.len() + usize::from(text.is_some())
                > monocode_core::composer::MAX_ATTACHMENTS
                || images.iter().map(|i| i.bytes().len() as u64).sum::<u64>()
                    + text.as_ref().map_or(0, |text| text.len() as u64)
                    > monocode_core::composer::MAX_EMBED_BYTES
            {
                return Err("Attach up to 20 files totalling 20 MB.".to_owned());
            }
            // Kept with the conversation so deleting it removes them.
            let root = locked(&store)?
                .thread_attachments_dir(id)?
                .unwrap_or_else(|| std::env::temp_dir().join("monocode-attachments"));
            std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
            for image in images {
                let path = root.join(format!(
                    "pasted-{}.{}",
                    monocode_core::mono::new_id(),
                    image.format().extension()
                ));
                if paseo && monocode_core::composer::image_mime(&path).is_none() {
                    return Err("Paseo 目前仅支持 PNG、JPEG、WebP、GIF 图片。".to_owned());
                }
                std::fs::write(&path, image.bytes()).map_err(|e| e.to_string())?;
                all.push(path);
            }
            let summary = if let Some(text) = text {
                let path = root.join(format!("pasted-text-{}.txt", monocode_core::mono::new_id()));
                std::fs::write(&path, &text).map_err(|e| e.to_string())?;
                let kb = text.len().div_ceil(1024);
                let lines = text.lines().count();
                all.push(path.clone());
                Some((path, kb, lines))
            } else {
                None
            };
            if let Err(error) = monocode_core::composer::validate_attachments(&all) {
                if let Some((path, _, _)) = &summary {
                    let _ = std::fs::remove_file(path);
                }
                return Err(error);
            }
            Ok((all.split_off(existing), summary))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let result = result.map(|(paths, summary)| {
                    if let Some((path, kb, lines)) = summary {
                        this.pasted_text_summaries.insert(path, (kb, lines));
                    }
                    paths
                });
                this.finish_attachment_read(result, cx);
            });
        })
        .detach();
        cx.notify();
        true
    }
    pub(super) fn add_attachments(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        // Atomic: one unsupported file rejects the whole batch before anything is queued.
        let paseo = self.paseo_controls();
        let allow_text = self.paseo_allows_text_attachments();
        if paseo
            && paths.iter().any(|path| {
                !monocode_core::remote::attachments::is_attachment_source(&path.to_string_lossy())
                    && monocode_core::composer::image_mime(path).is_none()
                    && !(allow_text && has_txt_extension(path))
            })
        {
            self.attachment_error = Some(if allow_text {
                crate::i18n::t("This Paseo host supports images and plain text (.txt) attachments.")
            } else {
                "Paseo 目前仅支持图片附件（PNG、JPEG、WebP、GIF）。".into()
            });
            cx.notify();
            return;
        }
        for path in paths {
            if !self.attachments.contains(&path) && !self.pending_attachments.contains(&path) {
                self.pending_attachments.push(path);
            }
        }
        // Rapid successive drops must wait for the active read, rather than
        // silently losing the later files (including during an image paste).
        if self.attaching || self.pending_attachments.is_empty() {
            return;
        }
        let incoming = std::mem::take(&mut self.pending_attachments);
        let mut all = self.attachments.clone();
        all.extend(incoming.iter().cloned());
        self.attaching = true;
        let invalid_text = crate::i18n::t("Paseo requires .txt attachments to be UTF-8 plain text.");
        let text_too_large = crate::i18n::t(PASEO_TEXT_ATTACHMENT_SIZE_ERROR);
        let work = cx.background_executor().spawn(async move {
            if paseo && allow_text {
                for path in incoming.iter().filter(|path| has_txt_extension(path)) {
                    if std::fs::metadata(path).is_ok_and(|file| file.len() > PASEO_MAX_TEXT_ATTACHMENT_BYTES) {
                        return Err(text_too_large);
                    }
                }
            }
            monocode_core::composer::validate_attachments(&all)?;
            if paseo && allow_text {
                for path in incoming.iter().filter(|path| has_txt_extension(path)) {
                    let text = std::fs::read_to_string(path).ok();
                    if text.is_none_or(|text| text.contains('\0')) {
                        return Err(invalid_text);
                    }
                }
            }
            Ok(incoming)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.finish_attachment_read(result, cx);
            });
        })
        .detach();
        cx.notify();
    }
    fn finish_attachment_read(
        &mut self,
        result: Result<Vec<PathBuf>, String>,
        cx: &mut Context<Self>,
    ) {
        self.attaching = false;
        match result {
            Ok(paths) => {
                // Keep removals made while the background validation ran.
                for path in paths {
                    if !self.attachments.contains(&path) {
                        self.attachments.push(path);
                    }
                }
                self.attachment_error = None;
            }
            Err(error) => self.attachment_error = Some(error),
        }
        let pending = std::mem::take(&mut self.pending_attachments);
        self.add_attachments(pending, cx);
        self.finish_fan_out_attachments(cx);
        cx.notify();
    }
    pub(super) fn attachment_chips(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // Removed chips release their thumbnail sprites with the entity.
        let attachments = &self.attachments;
        self.attachment_photos
            .retain(|path, _| attachments.contains(path));
        self.pasted_text_summaries
            .retain(|path, _| attachments.contains(path));
        if self.attachments.is_empty() && self.attachment_error.is_none() && !self.attaching {
            return None;
        }
        for path in &self.attachments {
            if let Some(mime) = monocode_core::composer::image_mime(path)
                && !self.attachment_photos.contains_key(path)
            {
                let origin = crate::transcript::attachments::Origin::Path(path.clone());
                let photo = cx
                    .new(|cx| crate::transcript::attachments::Photo::new(origin, mime.into(), cx));
                self.attachment_photos.insert(path.clone(), photo);
            }
        }
        Some(
            div()
                .debug_selector(|| "composer-attachments".into())
                .px_3()
                .pt_3()
                .flex()
                .flex_wrap()
                .gap_1p5()
                .children(self.attachments.iter().enumerate().map(|(ix, path)| {
                    let label = path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let photo = self.attachment_photos.get(path).cloned();
                    let image = monocode_core::composer::image_mime(path).is_some();
                    let remove = div()
                        .id(("remove-attachment", ix))
                        .role(Role::Button)
                        .aria_label(format!("Remove {label}"))
                        .cursor_pointer()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(image, |d| {
                            d.absolute()
                                .top(px(-4.))
                                .right(px(-4.))
                                .size(px(20.))
                                .rounded_full()
                                .bg(content(0.2))
                                .text_color(content(0.7))
                                .hover(|s| s.bg(content(0.3)).text_color(content(1.)))
                        })
                        .when(!image, |d| {
                            d.h(px(26.))
                                .px(px(6.))
                                .rounded_md()
                                .bg(content(0.1))
                                .text_color(content(1.))
                                .hover(|s| s.bg(content(0.15)))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(icon("close", if image { 12. } else { 10. }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if ix < this.attachments.len() {
                                this.attachments.remove(ix);
                                cx.notify();
                            }
                        }));
                    if image {
                        let preview = crate::image_lightbox::Open {
                            source: crate::image_lightbox::Source::Path(path.clone()),
                            alt: label.clone().into(),
                        };
                        return div()
                            .id(("attachment", ix))
                            .relative()
                            .size(px(36.))
                            .flex_shrink_0()
                            .role(Role::Button)
                            .focusable()
                            .debug_selector(move || format!("composer-image-{ix}"))
                            .aria_label(format!("Open {label} full screen"))
                            .cursor(CursorStyle::PointingHand)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                window.dispatch_action(Box::new(preview.clone()), cx);
                            })
                            .children(photo)
                            .child(remove)
                            .into_any_element();
                    }
                    div()
                        .id(("attachment", ix))
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(content(0.06))
                        .text_size(px(11.))
                        .child(crate::file_icons::file_type_icon(&label, false, false, 14.))
                        .child(div().max_w(px(190.)).truncate().child(label))
                        .when_some(self.pasted_text_summaries.get(path), |d, (kb, lines)| {
                            d.child(format!("· {kb} KB · {lines} {}", crate::i18n::t("lines")))
                        })
                        .child(remove)
                        .into_any_element()
                }))
                .when(self.attaching, |d| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.5))
                            .child("Attaching…"),
                    )
                })
                .when_some(self.attachment_error.clone(), |d, error| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(tint(AMBER_400, 0.9))
                            .child(error),
                    )
                })
                .into_any_element(),
        )
    }
    pub(super) fn finish_orchestration_plan(&mut self, cx: &mut Context<Self>) {
        if !self.planning_orchestration {
            return;
        }
        self.planning_orchestration = false;
        let rows = self.transcript.read(cx).source_rows();
        let start = rows.iter().rposition(|row| row.role == "user").unwrap_or(0);
        let text: String = rows[start..]
            .iter()
            .filter(|row| row.role == "assistant")
            .map(|row| row.text.as_str())
            .collect();
        match monocode_core::orchestration::parse(&text) {
            Ok(plan) => self.orchestration_plan = Some(plan),
            Err(error) => self.orchestration_error = Some(error),
        }
    }
    pub(crate) fn set_orchestration_progress(
        &mut self,
        progress: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.orchestration_progress = progress;
        if self.needs_history_restore() {
            self.load(cx);
        }
        cx.notify();
    }
    pub(crate) fn external_outcome(&self, cx: &gpui::App) -> (bool, String) {
        let rows = self.transcript.read(cx).source_rows();
        let start = rows.iter().rposition(|row| row.role == "user").unwrap_or(0);
        let text = monocode_core::response::prose(&rows[start..]);
        (
            self.status == "Ready",
            monocode_core::response::limit(&format!("{}\n{}", self.status, text), 12_000),
        )
    }
    pub(crate) fn ready_for_external(&self, cx: &gpui::App) -> bool {
        self.history_ready()
            && !self.editing_last_turn.pending()
            && !self.busy
            && !self.stopping
            && !self.preparing_worktree
            && !self.attaching
            && self.input.read(cx).content.is_empty()
            && self.attachments.is_empty()
    }
    /// Managed runs must wait for history restoration and worktree setup as
    /// well as the provider, including submissions deferred by the editor.
    pub(crate) fn external_submission_pending(&self) -> bool {
        self.busy
            || self.stopping
            || self.preparing_worktree
            || self.attaching
            || self.account_switching
            || self.loading
            || (!self.history_actions.is_empty() && self.history_ready())
            || self.editing_last_turn.pending()
            || self.mono_external_pending()
    }
    /// An evicted history can be restored for a managed run; a user's draft
    /// or an already accepted message must keep ownership of this composer.
    pub(crate) fn available_for_managed_run(&self, cx: &gpui::App) -> bool {
        !self.busy
            && !self.stopping
            && !self.preparing_worktree
            && !self.attaching
            && !self.account_switching
            && !self.editing_last_turn.pending()
            && !self.mono_external_pending()
            && self.input.read(cx).content.is_empty()
            && self.attachments.is_empty()
            && self.follow_ups.state.messages.is_empty()
            && self.follow_ups.state.draft.is_none()
            && !self.settings.worktree_removed
    }
    pub(crate) fn send_coordinator_report(&mut self, prompt: String, cx: &mut Context<Self>) {
        if !self.history_ready() || self.stopping {
            self.defer_history_action(move |this, cx| this.send_coordinator_report(prompt, cx), cx);
            return;
        }
        let internal = self.settings.internal_message;
        self.settings.internal_message = true;
        self.launch_prompt(prompt, cx);
        self.settings.internal_message = internal;
    }
    pub(super) fn orchestration_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.orchestration_plan.is_none()
            && self.orchestration_error.is_none()
            && self.orchestration_progress.is_none()
        {
            return None;
        }
        let mut card = div()
            .id("orchestration-card")
            .mb_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(tint(FUCHSIA_300, 0.2))
            .bg(tint(FUCHSIA_300, 0.04))
            .flex()
            .flex_col()
            .gap_2()
            .text_size(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon("share", 16.).text_color(tint(FUCHSIA_300, 0.8)))
                    .child(
                        self.orchestration_plan
                            .as_ref()
                            .map(|p| p.title.clone())
                            .unwrap_or_else(|| "Orchestrator".into()),
                    ),
            );
        if let Some(plan) = &self.orchestration_plan {
            card = card
                .child(
                    div()
                        .text_color(content(0.6))
                        .child(monocode_core::response::limit(&plan.summary, 600)),
                )
                .child(
                    div()
                        .id("orchestration-tasks")
                        .max_h(px(200.))
                        .overflow_y_scroll()
                        .children(plan.tasks.iter().map(|task| {
                            div()
                                .py_1()
                                .child(format!("{} · {}", task.id, task.title))
                                .child(div().text_size(px(10.)).text_color(content(0.4)).child(
                                    format!(
                                        "{}{}",
                                        task.files.join(", "),
                                        if task.depends_on.is_empty() {
                                            String::new()
                                        } else {
                                            format!(" · after {}", task.depends_on.join(", "))
                                        }
                                    ),
                                ))
                        })),
                );
            if self.orchestration_progress.is_none() {
                card = card.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            tool_pill("start-orchestration", "Start agents")
                                .bg(content(0.1))
                                .child("Start agents")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(plan) = this.orchestration_plan.clone() {
                                        cx.emit(StartOrchestration(plan));
                                    }
                                })),
                        )
                        .child(
                            tool_pill("dismiss-orchestration", "Dismiss plan")
                                .child("Dismiss")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.orchestration_plan = None;
                                    cx.notify();
                                })),
                        ),
                );
            }
        }
        if let Some(error) = &self.orchestration_error {
            card = card
                .child(div().text_color(tint(AMBER_400, 0.9)).child(error.clone()))
                .child(
                    tool_pill("dismiss-plan-error", "Dismiss")
                        .child("Dismiss")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.orchestration_error = None;
                            cx.notify();
                        })),
                );
        }
        if let Some(progress) = &self.orchestration_progress {
            card = card
                .child(div().text_color(content(0.6)).child(progress.clone()))
                .child(
                    tool_pill("stop-orchestration", "Stop agents")
                        .child("Stop agents")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(StopOrchestration))),
                );
        }
        Some(card.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ClipboardItem, TestAppContext, WindowHandle};
    use std::{cell::RefCell, rc::Rc, sync::Mutex};

    const MODIFIER: &str = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };

    fn composer(cx: &mut TestAppContext) -> WindowHandle<Conversation> {
        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let summary = store.create("codex", "/test-project").unwrap();
        let store = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            input::bind(cx);
            cx.set_prompt_builder(crate::modal::prompt_builder);
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, store, cx))
            })
            .unwrap()
        });
        window
            .update(cx, |view, w, cx| {
                view.loaded = true;
                w.focus(&view.input.focus_handle(cx), cx);
                cx.notify();
            })
            .unwrap();
        cx.refresh().unwrap();
        window
    }

    #[gpui::test]
    fn text_paste_uses_byte_threshold_and_plain_paste_bypasses_capture(cx: &mut TestAppContext) {
        let window = composer(cx);
        let exact = "🙂".repeat(LARGE_PASTE_BYTES / 4);
        cx.write_to_clipboard(ClipboardItem::new_string(exact.clone()));
        cx.simulate_keystrokes(window.into(), &format!("{MODIFIER}-v"));
        let large = format!("{exact}\n中文");
        cx.write_to_clipboard(ClipboardItem::new_string(large.clone()));
        window
            .update(cx, |view, _, cx| {
                assert_eq!(view.input.read(cx).content.as_ref(), exact);
                assert!(view.attachments.is_empty());
                view.input.update(cx, |input, cx| input.set_text(String::new(), cx));
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), &format!("{MODIFIER}-shift-v"));
        window
            .update(cx, |view, w, cx| {
                assert_eq!(view.input.read(cx).content.as_ref(), large);
                assert!(view.attachments.is_empty());
                assert!(!w.has_active_prompt());
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), &format!("{MODIFIER}-shift-v"));
        window
            .update(cx, |view, w, cx| {
                assert_eq!(view.input.read(cx).content.as_ref(), large);
                assert!(w.has_active_prompt());
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "enter");
        cx.simulate_keystrokes(window.into(), &format!("{MODIFIER}-v"));
        window
            .update(cx, |view, _, cx| {
                assert_eq!(view.input.read(cx).content.as_ref(), large);
                let path = view.attachments.pop().expect("expected one pasted attachment");
                assert!(path.file_name().unwrap().to_string_lossy().starts_with("pasted-text-"));
                assert_eq!(std::fs::read_to_string(&path).unwrap(), large);
                assert_eq!(view.pasted_text_summaries.get(&path), Some(&(33, 2)));
                std::fs::remove_file(path).unwrap();
                view.summary.cwd = "remote://fixture/test-project".into();
                view.remote_state.capabilities.insert("paseo.configure".into());
                assert!(view.paste_attachments(cx));
                assert!(!view.attaching);
                assert!(view.attachment_error.as_deref().unwrap().contains("image attachments"));
                assert_eq!(view.input.read(cx).content.as_ref(), large);
            })
            .unwrap();
    }

    #[gpui::test]
    fn paseo_rejects_oversized_text_before_adding_or_persisting_it(cx: &mut TestAppContext) {
        let window = composer(cx);
        let file = std::env::temp_dir().join(format!("large-{}.TXT", monocode_core::mono::new_id()));
        let bytes = 3 * 1024 * 1024;
        cx.write_to_clipboard(ClipboardItem::new_string("界".repeat(bytes / 3)));
        std::fs::File::create(&file).unwrap().set_len(bytes as u64).unwrap();
        window.update(cx, |view, _, cx| {
            view.summary.cwd = "remote://fixture/test-project".into();
            view.remote_state.capabilities.extend(["paseo.configure", "paseo.text-attachments"].map(str::to_owned));
            assert!(view.paste_attachments(cx));
            assert!(!view.attaching);
            assert!(view.pasted_text_summaries.is_empty());
            assert!(view.attachments.is_empty());
            assert_eq!(view.attachment_error.as_deref(), Some(PASEO_TEXT_ATTACHMENT_SIZE_ERROR));
            view.attachment_error = None;
            view.add_attachments(vec![file.clone()], cx);
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |view, _, _| {
            assert!(view.attachments.is_empty());
            assert_eq!(view.attachment_error.as_deref(), Some(PASEO_TEXT_ATTACHMENT_SIZE_ERROR));
        }).unwrap();
        std::fs::remove_file(file).unwrap();
    }

    #[gpui::test]
    fn shortcuts_navigate_after_submission_and_keep_running_alternate_send(cx: &mut TestAppContext) {
        let window = composer(cx);
        let navigation = Rc::new(RefCell::new(Vec::new()));
        window
            .update(cx, |view, _, cx| {
                view.summary.provider = "fixture".into();
                let events = navigation.clone();
                cx.subscribe(&cx.entity(), move |_, _, event: &ComposerNavigation, _| {
                    events.borrow_mut().push(match event {
                        ComposerNavigation::SpawnBackgroundNewChat { cwd, worktree_cwd, provider, model } => {
                            assert_eq!(cwd, "/test-project");
                            assert_eq!(provider, "fixture");
                            assert!(worktree_cwd.is_none() && model.is_none());
                            None
                        }
                        ComposerNavigation::JumpNextPending { exclude } => Some(*exclude),
                    });
                })
                .detach();
                assert!(!view.summary.has_messages);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), &format!("{MODIFIER}-shift-enter"));
        assert!(navigation.borrow().is_empty());
        window
            .update(cx, |view, _, cx| {
                view.input.update(cx, |input, cx| input.set_text("first message".into(), cx));
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), &format!("{MODIFIER}-enter"));
        assert_eq!(*navigation.borrow(), [None]);
        let id = window
            .update(cx, |view, _, cx| {
                view.busy = true;
                view.input.update(cx, |input, cx| input.set_text("alternate follow-up".into(), cx));
                view.summary.id
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), &format!("{MODIFIER}-enter"));
        assert_eq!(*navigation.borrow(), [None]);
        window
            .update(cx, |view, _, cx| {
                let follow_up = &view.follow_ups.state.messages[0];
                assert_eq!(follow_up.text, "alternate follow-up");
                assert!(!follow_up.steer, "alternate send inverts the default Steer preference");
                view.input.update(cx, |input, cx| input.set_text("next follow-up".into(), cx));
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), &format!("{MODIFIER}-shift-enter"));
        assert_eq!(*navigation.borrow(), [None, Some(id)]);
    }
}
