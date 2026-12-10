//! Screenshots of a Paseo parent with many children, for before/after comparison:
//! `MONOCODE_SHOTS_DIR=/tmp/shots MONOCODE_SHOTS_LABEL=after <test binary> sidebar_children_shots --ignored`.
use super::*;
use gpui::{px, size};
use serde_json::json;

fn headless() -> gpui::HeadlessAppContext {
    let mut preferences = crate::settings::Preferences {
        native_locale: Some("zh-CN".into()),
        theme: "dark".into(),
        ..Default::default()
    };
    preferences.extra.insert(
        crate::paseo_host::PROJECT_SELECTION.into(),
        json!({}),
    );
    crate::i18n::configure(&preferences);
    crate::theme::configure(&preferences, false);
    let mut cx = gpui::HeadlessAppContext::with_platform(
        Arc::new(gpui_apple::AppleTextSystem::new()),
        Arc::new(crate::assets::Assets),
        || {
            Ok(Some(Box::new(
                gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
            )))
        },
    );
    cx.allow_parking();
    cx.update(|cx| {
        cx.set_global(preferences);
        cx.set_reduce_motion(true);
    });
    cx
}

fn node(
    server: &str,
    agent: &str,
    title: &str,
    status: &str,
    needs_input: bool,
    repo: &str,
    updated: u64,
) -> serde_json::Value {
    json!({
        "serverId": server, "hostLabel": if server == "mac" { "Mac".into() } else { format!("Devbox {server}") },
        "agentId": agent, "title": title, "cwd": format!("/work/{repo}"), "repoName": repo,
        "status": status, "needsInput": needs_input, "archived": false, "updatedAt": updated,
        "labeledChild": true,
    })
}

#[test]
#[cfg(target_os = "macos")]
#[ignore = "Requires Metal; writes PNGs to MONOCODE_SHOTS_DIR"]
fn sidebar_children_shots() {
    let Some(directory) = std::env::var_os("MONOCODE_SHOTS_DIR") else {
        return;
    };
    let directory = std::path::PathBuf::from(directory);
    let label = std::env::var("MONOCODE_SHOTS_LABEL").unwrap_or_else(|_| "shot".into());
    std::fs::create_dir_all(&directory).unwrap();

    let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
    let a = store
        .remember_remote_project(
            "paseo-shots",
            &json!({"id":"pa","cwd":"/work/monocode","name":"monocode"}),
        )
        .unwrap();
    let b = store
        .remember_remote_project(
            "paseo-shots",
            &json!({"id":"pb","cwd":"/work/paseo-host","name":"paseo-host"}),
        )
        .unwrap();
    let in_a = store
        .sync_remote_summaries(
            &a,
            &[
                json!({"id":"root","title":"重构侧边栏子对话展示","harness":"claude","updatedAt":9000}),
                json!({"id":"a1","title":"梳理侧边栏渲染路径","harness":"codex","paseoParentAgentId":"root","updatedAt":8000}),
                json!({"id":"a2","title":"补跨项目子对话测试","harness":"codex","paseoParentAgentId":"root","updatedAt":7000}),
                json!({"id":"a3","title":"调研 GPUI 列宽与右侧面板","harness":"codex","paseoParentAgentId":"root","updatedAt":6000}),
                json!({"id":"a4","title":"核对 i18n 文案","harness":"codex","paseoParentAgentId":"root","updatedAt":5000}),
            ],
        )
        .unwrap();
    let in_b = store
        .sync_remote_summaries(
            &b,
            &[
                json!({"id":"b1","title":"paseo-host 描述符对齐","harness":"codex","paseoParentAgentId":"root","updatedAt":4000}),
                json!({"id":"b2","title":"宿主心跳排查","harness":"codex","paseoParentAgentId":"root","updatedAt":3000}),
            ],
        )
        .unwrap();
    let root = in_a[0].summary.id;
    let (a1, b1) = (in_a[1].summary.id, in_b[0].summary.id);

    let long = "这一轮把侧边栏展开改成和底部面板同一套规则：最多先看三个需要处理的子对话，其余折叠成一行。\n\n\
        跨项目的子对话现在也会挂在父对话下面，并在行尾用低调的项目名标出来；跨主机的子对话由底部面板的树提供，点击后经它所在的主机打开。\n\n\
        ```rust\nfn column_for(pane_width: f32) -> f32 {\n    (pane_width - 200.).clamp(832., 1040.)\n}\n```\n\n\
        正文列宽随当前窗格变化，窄窗口保持原来的 832，宽窗口最多放大到 1040，输入框跟随同一宽度。";
    let snapshot = json!({"projectId":"pa", "revision":1, "status":"idle", "updatedAt":9000,
        "session":{"id":"root", "harness":"claude", "title":"重构侧边栏子对话展示",
        "model":"claude:sonnet", "cwd":"/work/monocode", "blocks":[
            {"id":"u", "role":"user", "text":"把侧边栏展开改成和底部面板一致，并且更紧凑。", "startedAt":1000, "durationMs":9000},
            {"id":"a1", "role":"assistant", "text": long},
            {"id":"a2", "role":"assistant", "text": long}
        ]}});

    let summaries = store.sessions().unwrap();
    let mut state = Workspace::default();
    state.add_project(&a.key);
    state.add_project(&b.key);
    state.open(root);
    state.preferences.native_locale = Some("zh-CN".into());
    state.preferences.extra.insert(
        crate::paseo_host::PROJECT_SELECTION.into(),
        json!({}),
    );
    crate::paseo_host::restrict_workspace(&mut state);
    let saved = serde_json::to_string(&state).unwrap();
    let store = Arc::new(Mutex::new(store));
    let project_key = a.key.clone();

    let tree = json!({
        "root": {"serverId": "mac", "agentId": "root"},
        "children": [
            node("mac", "a1", "梳理侧边栏渲染路径", "running", false, "monocode", 8000),
            node("mac", "a2", "补跨项目子对话测试", "done", false, "monocode", 7000),
            node("mac", "a3", "调研 GPUI 列宽与右侧面板", "done", false, "monocode", 6000),
            node("mac", "a4", "核对 i18n 文案", "done", false, "monocode", 5000),
            node("mac", "b1", "paseo-host 描述符对齐", "running", true, "paseo-host", 4000),
            node("mac", "b2", "宿主心跳排查", "done", false, "paseo-host", 3000),
            node("dev", "d1", "Devbox 上跑全量测试", "running", false, "monocode", 8500),
            node("dev", "d2", "Devbox 交叉编译校验", "done", false, "monocode", 2000),
        ],
        "counts": {"total": 8, "active": 8, "running": 3, "attention": 0, "error": 0, "done": 5, "archived": 0},
    });

    let mut cx = headless();
    let draw = |cx: &mut gpui::HeadlessAppContext, window: gpui::AnyWindowHandle| {
        for _ in 0..40 {
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let mut handle = None;
    let window = cx
        .open_window(size(px(1143.), px(760.)), |window, cx| {
            let shell = cx.new(|cx| Shell::new(store, summaries, project_key, Some(saved), cx));
            handle = Some(shell.clone());
            let _ = window;
            shell
        })
        .unwrap();
    let shell = handle.unwrap();
    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            shell.sessions[&root].update(cx, |view, cx| {
                view.install_paseo_test_snapshot(&snapshot, cx);
                view.set_descendants_for_test(tree, cx);
                view.set_panel_show_all_for_test(false, cx);
            });
            shell
                .remote_details
                .insert(b1, json!({"bucket":"needs_input"}));
            shell.remote_details.insert(a1, json!({"bucket":"working"}));
            shell.rails.paseo_disclosures.insert(root, true);
            shell.invalidate_chrome(cx);
        })
    });
    cx.update_window(window.into(), |_, window, cx| {
        shell.update(cx, |shell, cx| {
            shell.refresh_sidebar_structure(cx);
            let _ = window;
        })
    })
    .unwrap();
    for (width, height, name) in [(1143., 760., "narrow"), (2000., 1000., "wide")] {
        cx.update_window(window.into(), |_, window, cx| {
            window.resize(size(px(width), px(height)));
            window.bounds_changed(cx);
        })
        .unwrap();
        draw(&mut cx, window.into());
        cx.capture_screenshot(window.into())
            .unwrap()
            .save(directory.join(format!("{label}-{name}-1-sidebar-and-panel.png")))
            .unwrap();
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.sessions[&root].update(cx, |view, cx| {
                    view.set_panel_show_all_for_test(true, cx);
                });
                shell.rails.paseo_show_all.insert(root);
                shell.invalidate_chrome(cx);
            })
        });
        draw(&mut cx, window.into());
        cx.capture_screenshot(window.into())
            .unwrap()
            .save(directory.join(format!("{label}-{name}-2-expanded.png")))
            .unwrap();
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.sessions[&root].update(cx, |view, cx| {
                    view.set_panel_show_all_for_test(false, cx);
                });
                shell.rails.paseo_show_all.remove(&root);
                shell.invalidate_chrome(cx);
            })
        });
    }
}
