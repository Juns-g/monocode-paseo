# Monocode Paseo Prototype

Dedicated GPUI entry → packaged Node stdio sidecar → current official Paseo SDK → existing loopback daemon `127.0.0.1:6973`. No Monocode Store, local provider process, copied session, daemon lifecycle or HTTP bridge. Normal launch is selected by the signed bundle's `PaseoPrototype` marker, before ordinary Monocode startup.

The bundle is `Monocode Paseo Prototype.app`, ID `dev.usemono.paseo-prototype`. Its only client data location is `~/Library/Application Support/Monocode Paseo Prototype`; drafts are currently memory-only. SDK reconnect state is separate from agent status. Human-facing agent titles and project/workspace groups are shown in the sidebar. Server ID/version, exact selected agent ID and path are available from the compact connection information control. The directory excludes archived agents and pages 100 at a time. Search uses Paseo's history search. Ordinary custom-provider agents use their existing daemon IDs without Monocode provider filtering.

## Build / package

Use the existing stable toolchain, target cache and Node dependencies; no install step:

```sh
PATH=/Users/juns/.cargo/bin:$PATH RUSTUP_TOOLCHAIN=stable CARGO_BUILD_JOBS=2 cargo build --locked --manifest-path crates/monocode-gpui/Cargo.toml -p monocode-gpui --release
python3 crates/monocode-gpui/paseo-prototype/package.py /absolute/fresh/output-directory
```

Packaging uses the local Paseo checkout and esbuild only at build time. Resources contain one bundled JS file, the existing Node executable's absolute real path, and Paseo home path (no credentials). Installed Node must remain available at `Contents/Resources/node-path.txt`; no runtime dependency on scratch or checkout/node_modules symlinks. Authentication is resolved in-process by Paseo's official matching local-credential helper. The source bundle uses current official Zod outbound validation because the checkout's generated AOT validator is stale; unused relay/E2EE entry points explicitly reject requests. It does not implement relay/tunnel, private Bot/React panels, file browser, terminals or schedules. Ordinary tool details are native text/Markdown; unsupported questions explicitly require Paseo.

## Parent smoke / acceptance

Set `APP` to the staged candidate. Writer does not launch the GUI. Parent may inspect the mode, then launch normally:

```sh
APP='/absolute/path/Monocode Paseo Prototype.app'
"$APP/Contents/MacOS/monocode-gpui" --paseo-prototype-info
python3 crates/monocode-gpui/paseo-prototype/smoke.py --app "$APP"
open "$APP"
```

The smoke command defaults to read-only discovery and reports connection identity and directory count. Use exact IDs from the same daemon (never a model/provider-native session ID):

```sh
python3 crates/monocode-gpui/paseo-prototype/smoke.py --app "$APP" --server 'EXACT_SERVER_ID' --agent 'EXACT_AGENT_ID' --seconds 15
```

It opens/subscribes the canonical agent, reports status, active turn, permissions, epoch/seq ranges and actual native projected row count without printing message bodies. Exit 2 means incomplete connection/discovery/snapshot, exit 1 a request failed. It uses the packaged native `--paseo-probe`, identical Rust Bridge, JS Controller and Rust transcript projection; it does not demonstrate actual on-screen rendering.

Only for a parent-created synthetic validation agent, send one unique marker through the same production bridge:

```sh
python3 crates/monocode-gpui/paseo-prototype/smoke.py --app "$APP" --server 'EXACT_SERVER_ID' --agent 'SYNTHETIC_AGENT_ID' --allow-write --text 'Validation marker: native-001. Reply briefly.' --seconds 30
```

Verify that exact marker/answer in Paseo and the native transcript. Continue the same agent in Paseo with a second marker referring to the first; verify native live update/context. During either turn, native Send must be disabled. Close/reopen only the prototype and rerun read-only snapshot: same server/agent/epoch, no additional user turn. Test older history and newest refresh while a Paseo turn arrives. SDK resubscribe invalidation always refetches the latest canonical page, because reconnect alone does not retrieve missed rows. Older pages and newest tail are separate bounded windows; missing middle ranges are visibly marked. Maximum retained canonical rows: 300 older + 100 latest. Very large individual entries are explicitly truncated for display.

Explicit cancellation of the validation agent only:

```sh
python3 crates/monocode-gpui/paseo-prototype/smoke.py --app "$APP" --server 'EXACT_SERVER_ID' --agent 'SYNTHETIC_AGENT_ID' --allow-write --cancel-turn 'CURRENT_TURN_ID' --seconds 15
```

For exact permission testing / pagination, keep the native probe's stdin open and send NDJSON commands. All selected-agent operations require `serverId` and `agentId`. `open` first; responses carry the submitted `id`. Supported operations are `list` (`query`, `cursor`), `projects`, `open`, `snapshot`, `older`, `latest`, `send` (`text`, unique `messageId`, `acknowledgeRace:true`), `cancel` (`turnId`), `permission` (`requestId`, exact offered `actionId`). The raw probe includes private timeline text: do not dump business history into logs. It exposes no archive/delete/stop-daemon command. EOF/window close releases client resources only.

## Known correctness boundary

Paseo's current protocol offers `interrupt` or `steer`, with no atomic idle-only send and no expected-turn field on cancel. The prototype checks fresh daemon state and exact agent/turn before dispatch, disables Send while busy, and visibly discloses the remaining simultaneous-write race. Parent must avoid sending concurrently from both clients; strict race-free writes would require a daemon protocol change. Cancellation preflight is not an atomic turn fence. Unknown send outcomes retain the draft, disable further native sends until explicit history review, and are never automatically replayed. There are no optimistic user rows. Permission choices forward only a still-pending exact offered action; unsupported questions require the original Paseo client. No GPU performance or cross-client success is claimed before parent acceptance.


## 0.1.1 native UI correction (r2)

This version shares the actual original native presentation layer: `native_shell.rs` is extracted from original `main.rs` window setup, `shell/layout.rs` inset workspace frame/corner masks, `Conversation` composer surface/input/toolbar/send-stop, and `Shell::session_row_with` card geometry. The original local Shell/Conversation and Paseo view both call these functions. Title tabs reuse `theme::title_tab_plate`; project/workspace groups use the original sidebar rails; buttons, Input, TranscriptView and theme tokens remain native. No Store, local sessions, provider processes, new framework or webview is introduced.

The dedicated client uses the inset workspace layout, 40pt app-owned transparent titlebar, native traffic-light pinning, original 260pt sidebar, rounded main pane and 832pt composer column. Project/workspace groups can collapse. Exact remote agents open in local UI tabs with per-agent drafts. Close tab is local-only. The info control contains technical IDs and scope limitations; active provider/model and working state live in the composer toolbar. Permission and send errors remain visible near the composer; the alternate-send race caveat stays in a single compact footer.

Supported shortcuts reuse the original Workspace actions: Cmd/Ctrl+B sidebar, Cmd/Ctrl+K search (Enter executes search), Ctrl+Tab / Ctrl+Shift+Tab or Cmd/Ctrl+Shift+[ / ] adjacent tab, Cmd/Ctrl+1–9 tab slot (9 selects last), Cmd/Ctrl+W close local tab. Cmd/Ctrl+L focuses composer; Escape dismisses info/search and restores composer focus. Enter sends, Shift+Enter inserts a newline through the unchanged native Input. Unsupported new-agent, split-pane, terminal, file and model-changing controls are absent. Tab reordering, original sidebar resizing/peek animation, full local project management and arbitrary settings parity are outside this prototype; no fake controls are offered.

Focused UI regression command:

```sh
PATH=/Users/juns/.cargo/bin:$PATH RUSTUP_TOOLCHAIN=stable CARGO_BUILD_JOBS=2 cargo test --locked --manifest-path crates/monocode-gpui/Cargo.toml -p monocode-gpui --profile native-dev paseo_prototype:: -- --test-threads=1
```

Native offscreen rendering uses the actual same Prototype Render implementation, original assets, AppleTextSystem and MetalHeadlessRenderer, with isolated synthetic agents and no SDK child/daemon/model request or OS window. It requires a usable Metal device:

```sh
PASEO_R2_RENDER_DIR=/absolute/isolated/render-output PATH=/Users/juns/.cargo/bin:$PATH RUSTUP_TOOLCHAIN=stable CARGO_BUILD_JOBS=2 cargo test --locked --manifest-path crates/monocode-gpui/Cargo.toml -p monocode-gpui --profile native-dev render_native_workspace_fixture -- --ignored --test-threads=1
```

Generated `r2-native-fixture.png` and `r2-native-info-fixture.png` are synthetic **real native GPU renders**, not screenshots of live Paseo history. AppKit traffic lights and desktop vibrancy are not part of the headless GPU image; parent must inspect the actual window after activation. No screenshot or appearance acceptance is claimed if this command cannot obtain a Metal device.
