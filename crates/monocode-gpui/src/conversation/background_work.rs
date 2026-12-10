use super::*;
use crate::i18n::t;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Item {
    id: String,
    kind: String,
    description: Option<String>,
    command: Option<String>,
    started_at: Option<Value>,
    #[serde(default)]
    can_stop: bool,
    stop_token: Option<String>,
}

impl Item {
    fn started_at_ms(&self) -> Option<u64> {
        let value = self.started_at.as_ref()?;
        value.as_u64().or_else(|| {
            let stamp = chrono::DateTime::parse_from_rfc3339(value.as_str()?).ok()?;
            stamp.timestamp_millis().try_into().ok()
        })
    }
}

#[derive(Default)]
pub(super) struct State {
    items: Vec<Item>,
    listed: bool,
    snapshot_needs_list: bool,
    loading: bool,
    version: u64,
    connection: u64,
    stopping: HashSet<String>,
    error: Option<String>,
    anchor: AnchorSlot,
}

impl State {
    fn replace(&mut self, items: Vec<Item>) {
        self.stopping.retain(|id| items.iter().any(|item| &item.id == id));
        self.items = items;
    }

    pub(super) fn sync(&mut self, session: &Value) {
        let items = session.get("paseoBackgroundWork")
            .and_then(|items| serde_json::from_value::<Vec<Item>>(items.clone()).ok())
            .filter(|items| !items.is_empty() || session["paseoBackgroundWorkCount"].as_u64().unwrap_or(0) == 0);
        if let Some(items) = items {
            self.snapshot_needs_list = false;
            if items != self.items {
                self.version = self.version.wrapping_add(1);
                self.replace(items);
            }
        } else if !self.snapshot_needs_list {
            self.snapshot_needs_list = true;
            self.listed = false;
            self.version = self.version.wrapping_add(1);
        }
    }

    pub(super) fn disconnect(&mut self) {
        self.connection = self.connection.wrapping_add(1);
        self.listed = false;
        self.snapshot_needs_list = false;
        self.loading = false;
        self.stopping.clear();
    }
}

impl Conversation {
    pub(super) fn refresh_background_work(&mut self, force: bool, cx: &mut Context<Self>) {
        if !self.remote_state.online
            || self.remote_state.unbound
            || !self.remote_state.capabilities.contains("paseo.backgroundWork")
        {
            return;
        }
        let state = &mut self.remote_state.background_work;
        if state.loading || (state.listed && !force) {
            return;
        }
        let Some((client, machine, session)) = self.remote_state.paseo_target.clone() else {
            return;
        };
        let version = state.version;
        let connection = state.connection;
        state.listed = true;
        state.loading = true;
        state.error = None;
        let work = cx.background_executor().spawn(async move {
            let result = client.request(&machine, "paseo.backgroundWork.list", json!({"sessionId": session}))?;
            serde_json::from_value::<Vec<Item>>(result["items"].clone()).map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.remote_state.background_work;
                if state.connection != connection {
                    return;
                }
                state.loading = false;
                match result {
                    Ok(items) if state.version == version => state.replace(items),
                    Ok(_) => {}
                    Err(error) => {
                        state.error = Some(t("Could not load background work: {error}").replace("{error}", &error));
                    }
                }
                if !state.listed {
                    this.refresh_background_work(false, cx);
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn stop_background_work(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.remote_state.online || !self.remote_state.capabilities.contains("paseo.backgroundWork.stop") {
            return;
        }
        let Some((client, machine, session)) = self.remote_state.paseo_target.clone() else {
            return;
        };
        let state = &mut self.remote_state.background_work;
        let Some(token) = state.items.iter()
            .find(|item| item.id == id && item.can_stop)
            .and_then(|item| item.stop_token.clone()) else {
            return;
        };
        if !state.stopping.insert(id.clone()) {
            return;
        }
        state.error = None;
        let connection = state.connection;
        let params = json!({"sessionId":session, "id":id, "stopToken":token});
        let work = cx.background_executor().spawn(async move {
            client.request(&machine, "paseo.backgroundWork.stop", params)
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = work.await {
                let _ = this.update(cx, |this, cx| {
                    let state = &mut this.remote_state.background_work;
                    if state.connection != connection {
                        return;
                    }
                    state.stopping.remove(&id);
                    state.error = Some(t("Could not stop background work: {error}").replace("{error}", &error));
                    cx.notify();
                });
            }
        }).detach();
        cx.notify();
    }

    pub(super) fn background_work_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = &self.remote_state.background_work;
        let count = state.items.len();
        if count == 0 || !self.remote_state.capabilities.contains("paseo.backgroundWork") {
            return None;
        }
        let label = if count == 1 {
            t("1 background task")
        } else {
            t("{count} background tasks").replace("{count}", &count.to_string())
        };
        Some(paseo_capsule("paseo-background-work-pill")
            .debug_selector(|| "paseo-background-work-pill".into())
            .role(Role::Button)
            .aria_expanded(self.paseo_panel == Some(PaseoPanel::BackgroundWork))
            .cursor_pointer()
            .hover(|s| s.bg(content(0.11)))
            .child(state.anchor.probe())
            .child(crate::pulse::looping(
                "paseo-background-work-dot",
                std::time::Duration::from_secs(2),
                crate::pulse::Rate::Low,
                |phase| {
                    let alpha = 0.65 + 0.35 * (phase * std::f32::consts::TAU).cos();
                    div().size(px(6.)).rounded_full().bg(tint(0x34d399, alpha))
                },
            ))
            .child(label)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_paseo_panel(PaseoPanel::BackgroundWork, window, cx);
            }))
            .into_any_element())
    }

    pub(super) fn background_work_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.remote_state.background_work;
        let title = t("Background work");
        let count = state.items.len().to_string();
        let can_stop = self.remote_state.online && self.remote_state.capabilities.contains("paseo.backgroundWork.stop");
        let header = div()
            .flex().items_center().gap(px(6.)).flex_shrink_0().px(px(10.)).py(px(7.))
            .text_size(px(12.)).line_height(px(16.))
            .child(div().flex_1().font_weight(gpui::FontWeight::MEDIUM).text_color(content(0.88)).child(title))
            .child(div().text_size(px(11.)).text_color(content(0.45)).child(count))
            .child(paseo_refresh_button("paseo-background-work-refresh", state.loading)
                .on_click(cx.listener(|this, _, _, cx| this.refresh_background_work(true, cx))));
        let panel = self.paseo_popover("paseo-background-work-popover", &state.anchor, 440., 360., cx);
        let rows = state.items.iter().map(|item| {
            let command = item.command.clone();
            let description = item.description.clone().unwrap_or_else(|| item.kind.clone());
            let stopping = state.stopping.contains(&item.id);
            let id = item.id.clone();
            let glyph = if matches!(item.kind.as_str(), "shell" | "terminal") { "terminal" } else { "response-activity" };
            div().flex_shrink_0().flex().flex_col().gap(px(6.)).px(px(10.)).py(px(7.))
                .border_t_1().border_color(content(0.07))
                .text_size(px(12.)).line_height(px(16.)).text_color(content(0.88))
                .child(div().flex().items_center().gap(px(7.))
                    .child(icon(glyph, 12.).text_color(content(0.5)))
                    .child(div().flex_1().min_w_0().truncate().child(description))
                    .when_some(item.started_at_ms(), |d, started| {
                        d.child(crate::pulse::looping(
                            SharedString::from(format!("paseo-work-time-{}", item.id)),
                            std::time::Duration::from_secs(2),
                            crate::pulse::Rate::Low,
                            move |_| {
                                let seconds = monocode_core::time::now_ms().saturating_sub(started) / 1000;
                                div().font_family(crate::fonts::mono()).text_size(px(11.)).text_color(content(0.45))
                                    .child(format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60))
                            },
                        ))
                    })
                    .when(can_stop && item.can_stop && item.stop_token.is_some(), |d| {
                        d.child(if stopping {
                            div().text_size(px(11.)).text_color(content(0.45)).child(t("Stopping…")).into_any_element()
                        } else {
                            paseo_popover_button("paseo-background-work-stop", "Stop")
                                .id(SharedString::from(format!("paseo-background-work-stop-{id}")))
                                .debug_selector(|| "paseo-background-work-stop".into())
                                .hover(|s| s.bg(tint(0xf43f5e, 0.16)).text_color(gpui::rgb(0xf87171)))
                                .child(t("Stop"))
                                .on_click(cx.listener(move |this, _, _, cx| this.stop_background_work(id.clone(), cx)))
                                .into_any_element()
                        })
                    }))
                .when_some(command, |d, command| {
                    d.child(
                        div()
                            .min_w_0()
                            .rounded(px(5.))
                            .bg(content(0.05))
                            .border_1()
                            .border_color(content(0.06))
                            .px(px(8.))
                            .py(px(5.))
                            .font_family(crate::fonts::mono())
                            .text_size(px(11.))
                            .line_height(px(15.))
                            .text_color(content(0.68))
                            .whitespace_normal()
                            .child(command),
                    )
                })
        });
        panel.child(header)
            .children(state.error.clone().map(|error| div().px(px(10.)).pb(px(7.)).text_size(px(11.)).text_color(gpui::rgb(0xf43f5e)).child(error)))
            .child(div().id("paseo-background-work-list").flex().flex_col().min_h_0().overflow_y_scroll()
                .when(state.items.is_empty(), |d| {
                    d.child(div().px(px(10.)).py(px(8.)).text_size(px(11.)).text_color(content(0.48)).child(t("No background work")))
                })
                .children(rows))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext, size};
    use std::sync::Mutex;

    #[gpui::test]
    fn background_work_sync_stop_reconnect_and_panel_dismissal(cx: &mut TestAppContext) {
        let item = json!({
            "id": "job", "kind": "shell", "description": "Compile tests",
            "command": "cargo test --workspace\ncat result.log",
            "startedAt": "2026-10-25T00:00:00Z", "canStop": true, "stopToken": "opaque"
        });
        let snapshot = json!({
            "projectId":"paseo:/repo", "revision":1, "status":"idle", "updatedAt":100,
            "session":{"id":"agent", "harness":"codex", "title":"Tasks", "blocks":[],
                "paseoBackgroundWork":[item]}
        });
        let current = Arc::new(Mutex::new(snapshot.clone()));
        let listed = Arc::new(Mutex::new(json!([item])));
        let live_items = listed.clone();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let server_snapshot = current.clone();
        let seen = calls.clone();
        let mut attempts = 0;
        let host = crate::runtime::remote::TestHost::with_capabilities(
            vec!["paseo.configure", "paseo.backgroundWork", "paseo.backgroundWork.stop", "sessions.sync"],
            move |request| match request["method"].as_str().unwrap() {
                "sessions.sync" => {
                    let snapshot = server_snapshot.lock().unwrap();
                    let reply = if request["params"]["revision"] == 1 && snapshot["revision"] == 2 {
                        json!({"kind":"delta","base":1,"value":*snapshot,"blockIds":[],"blocks":[]})
                    } else {
                        json!({"kind":"snapshot","value":*snapshot})
                    };
                    Some(reply)
                },
                "paseo.backgroundWork.list" => {
                    seen.lock().unwrap().push(request["params"].clone());
                    Some(json!({"items":*live_items.lock().unwrap()}))
                }
                "paseo.backgroundWork.stop" => {
                    seen.lock().unwrap().push(request["params"].clone());
                    attempts += 1;
                    if attempts == 1 {
                        Some(json!({"error":"Test stop failure"}))
                    } else {
                        Some(json!({"ok":true}))
                    }
                }
                "commands.dispatch" => Some(Value::Null),
                "models.list" => Some(json!({"models":{},"errors":{}})),
                _ => None,
            }
        );
        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let project = store.remember_remote_project("env", &json!({"id":"paseo:/repo","cwd":"/repo"})).unwrap();
        let summary = store.register_remote_summary(&project, &snapshot).unwrap();
        cx.update(|cx| cx.set_reduce_motion(true));
        let window = cx.open_window(size(px(900.), px(680.)), |_, cx| {
            let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
            view.remote_state.client = Some(host.client.clone());
            view.load(cx);
            view
        });
        cx.run_until_parked();
        assert_eq!(*calls.lock().unwrap(), [json!({"sessionId":"agent"})]);
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        window.update(visual, |view, _, cx| {
            let state = &view.remote_state.background_work;
            assert_eq!(state.items[0].started_at_ms(), Some(1792886400000));
            assert_eq!(state.items[0].command.as_deref(), Some("cargo test --workspace\ncat result.log"));
            view.set_descendants_for_test(json!({
                "parent":{"agentId":"parent","title":"Parent"},
                "children":[{"agentId":"child","status":"done","title":"Finished"}],
                "counts":{"total":1,"active":1,"done":1}
            }), cx);
        }).unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("paseo-parent-pill").is_some());
        let click = |visual: &mut VisualTestContext, selector: &'static str| {
            let bounds = visual.debug_bounds(selector).unwrap_or_else(|| panic!("missing {selector}"));
            visual.simulate_click(bounds.center(), Default::default());
            visual.refresh().unwrap();
        };
        click(visual, "paseo-background-work-pill");
        assert!(visual.debug_bounds("paseo-background-work-stop").is_some());
        click(visual, "paseo-descendants-pill");
        assert!(visual.debug_bounds("paseo-background-work-stop").is_none());
        assert!(visual.debug_bounds("paseo-archive-finished").is_some());
        visual.simulate_keystrokes("escape");
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("paseo-archive-finished").is_none());
        click(visual, "paseo-background-work-pill");
        click(visual, "paseo-background-work-stop");
        visual.run_until_parked();
        window.update(visual, |view, _, _| {
            assert!(view.remote_state.background_work.error.as_deref().unwrap().contains("Test stop failure"));
            assert!(view.remote_state.background_work.stopping.is_empty());
        }).unwrap();
        visual.refresh().unwrap();
        click(visual, "paseo-background-work-stop");
        visual.run_until_parked();
        window.update(visual, |view, _, cx| {
            assert!(view.remote_state.background_work.stopping.contains("job"));
            view.refresh_remote_snapshot(cx);
        }).unwrap();
        visual.run_until_parked();
        assert_eq!(*calls.lock().unwrap(), [
            json!({"sessionId":"agent"}),
            json!({"sessionId":"agent","id":"job","stopToken":"opaque"}),
            json!({"sessionId":"agent","id":"job","stopToken":"opaque"}),
        ]);
        {
            let mut snapshot = current.lock().unwrap();
            snapshot["revision"] = json!(2);
            snapshot["session"]["paseoBackgroundWork"] = json!([]);
        }
        window.update(visual, |view, _, cx| view.refresh_remote_snapshot(cx)).unwrap();
        visual.run_until_parked();
        window.update(visual, |view, _, cx| {
            assert!(view.remote_state.background_work.items.is_empty());
            assert!(view.remote_state.background_work.stopping.is_empty());
            view.remote_connection_error("Test reconnect", cx);
            view.refresh_remote_snapshot(cx);
        }).unwrap();
        visual.run_until_parked();
        assert_eq!(calls.lock().unwrap().len(), 4);
        for (revision, stale) in [(3, Value::Null), (4, json!([]))] {
            // A short sidecar reconnect can be invisible to the desktop transport.
            window.update(visual, |view, _, _| {
                view.remote_state.background_work.sync(&json!({"paseoBackgroundWork":[]}));
            }).unwrap();
            {
                let mut snapshot = current.lock().unwrap();
                snapshot["revision"] = json!(revision);
                let session = snapshot["session"].as_object_mut().unwrap();
                session.insert("paseoBackgroundWorkCount".into(), json!(1));
                if stale.is_null() {
                    session.remove("paseoBackgroundWork");
                } else {
                    session.insert("paseoBackgroundWork".into(), stale);
                }
            }
            window.update(visual, |view, _, cx| view.refresh_remote_snapshot(cx)).unwrap();
            visual.run_until_parked();
            window.update(visual, |view, _, _| {
                assert_eq!(view.remote_state.background_work.items[0].id, "job");
            }).unwrap();
        }
        assert_eq!(calls.lock().unwrap().len(), 6);
    }
}
