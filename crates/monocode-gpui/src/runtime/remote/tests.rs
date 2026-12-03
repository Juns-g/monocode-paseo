use super::*;
use monocode_core::remote::{Connections, Machine};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::atomic::AtomicUsize,
    thread,
    time::Instant,
};

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "monocode-remote-runtime-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn store(&self) -> Database {
        Arc::new(Mutex::new(Store::open(&self.0.join("native.db")).unwrap()))
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
pub(crate) struct Host {
    pub(crate) client: Arc<Connections>,
    machine: Machine,
    stopped: Arc<AtomicBool>,
    server: Option<thread::JoinHandle<()>>,
    _directory: Directory,
}
impl Host {
    fn new(handler: impl FnMut(Value) -> Option<Value> + Send + 'static) -> Self {
        Self::with_capabilities(Vec::new(), handler)
    }
    pub(crate) fn with_capabilities(
        capabilities: Vec<&'static str>,
        mut handler: impl FnMut(Value) -> Option<Value> + Send + 'static,
    ) -> Self {
        let directory = Directory::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let done = stopped.clone();
        let server = thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                let (mut stream, _) = match listener.accept() {
                    Ok(value) => value,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut size = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':')
                        && key.eq_ignore_ascii_case("content-length")
                    {
                        size = value.trim().parse().unwrap();
                    }
                }
                assert!(size <= 4 * 1024 * 1024);
                let mut bytes = vec![0; size];
                reader.read_exact(&mut bytes).unwrap();
                let payload: Value = serde_json::from_slice(&bytes).unwrap();
                let result = if payload["method"] == "environment.describe" {
                    assert!(
                        payload["params"]["supportedProviders"]
                            .as_array()
                            .unwrap()
                            .contains(&json!("devin"))
                    );
                    Some(
                        json!({"protocolVersion":1,"environmentId":"env","name":"Fixture","providers":["codex"],"capabilities":capabilities}),
                    )
                } else {
                    assert_eq!(payload["environmentId"], "env");
                    handler(payload)
                };
                // Dropping a socket after handling a command models a lost HTTP
                // response, so the next attempt must retain its original ID.
                if let Some(result) = result {
                    let body = if result.get("error").is_some() {
                        result
                    } else {
                        json!({"result":result})
                    }
                    .to_string();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                }
            }
        });
        let client = Arc::new(Connections::new(&directory.0));
        let machine = client.connect("".into(), url, "a".repeat(43)).unwrap();
        Self {
            client,
            machine,
            stopped,
            server: Some(server),
            _directory: directory,
        }
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.server.take().unwrap().join().unwrap();
    }
}
fn binding(store: &Database) -> RemoteSession {
    let store = locked(store).unwrap();
    let project = store
        .remember_remote_project("env", &json!({"id":"project","cwd":"/host/repo"}))
        .unwrap();
    let summary = store.create("codex", &project.key).unwrap();
    store.remote_session(summary.id).unwrap().unwrap()
}
fn receipt(command: &Value) -> Value {
    json!({"commandId":command["commandId"],"sessionId":"host-session","revision":1})
}
fn snapshot(status: &str, revision: u64) -> Value {
    json!({"session":{"id":"host-session","harness":"codex","title":"Fixture","model":"codex:fixture","modelSettings":{},"runtimeMode":"supervised","blocks":[{"id":"u","role":"user","text":"Original message"}]},"projectId":"project","revision":revision,"status":status,"runId":"host-run","updatedAt":20})
}
fn receive(rx: &async_channel::Receiver<Update>) -> Update {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match rx.try_recv() {
            Ok(value) => return value,
            Err(async_channel::TryRecvError::Closed) => {
                panic!("Remote worker closed without an update")
            }
            Err(_) => {}
        }
        assert!(
            Instant::now() < deadline,
            "Remote worker did not publish an update"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn lost_create_receipt_retries_original_ids_from_durable_outbox() {
    let dir = Directory::new();
    let store = dir.store();
    let mut binding = binding(&store);
    binding.outbox = vec![
        json!({"type":"create","commandId":"create-original"}),
        json!({"type":"send","commandId":"send-original","text":"hello"}),
    ];
    journal(&store, &binding).unwrap();
    let saved = store.clone();
    let desktop_id = binding.summary.id;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    let mut creates = 0;
    let host = Host::new(move |request| {
        let command = &request["params"];
        let pending = locked(&saved)
            .unwrap()
            .remote_session(desktop_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            pending.outbox[0]["commandId"], command["commandId"],
            "journal must precede network I/O"
        );
        recorded.lock().unwrap().push(command.clone());
        if command["type"] == "create" {
            creates += 1;
            if creates == 1 {
                return None;
            }
        } else {
            assert_eq!(command["sessionId"], "host-session");
        }
        Some(receipt(command))
    });
    assert!(dispatch_outbox(&host.client, &host.machine.id, &store, &mut binding).is_err());
    assert_eq!(binding.session_id, None);
    let mut restored = locked(&store)
        .unwrap()
        .remote_session(binding.summary.id)
        .unwrap()
        .unwrap();
    dispatch_outbox(&host.client, &host.machine.id, &store, &mut restored).unwrap();
    assert!(restored.outbox.is_empty());
    assert_eq!(restored.session_id.as_deref(), Some("host-session"));
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0], requests[1]);
    assert_eq!(requests[2]["commandId"], "send-original");
}

#[test]
fn mismatched_receipt_never_commits_a_session_or_discards_pending_command() {
    let dir = Directory::new();
    let store = dir.store();
    let mut binding = binding(&store);
    binding
        .outbox
        .push(json!({"type":"create","commandId":"original"}));
    journal(&store, &binding).unwrap();
    let host =
        Host::new(|_| Some(json!({"commandId":"wrong","sessionId":"unrelated","revision":1})));
    assert!(dispatch_outbox(&host.client, &host.machine.id, &store, &mut binding).is_err());
    assert!(binding.session_id.is_none());
    let durable = locked(&store)
        .unwrap()
        .remote_session(binding.summary.id)
        .unwrap()
        .unwrap();
    assert!(durable.session_id.is_none());
    assert_eq!(durable.outbox[0]["commandId"], "original");
}

#[test]
fn attachment_upload_is_bounded_journaled_and_retries_the_same_uuid() {
    let dir = Directory::new();
    let store = dir.store();
    let mut binding = binding(&store);
    let file = dir.0.join("image.png");
    std::fs::write(&file, vec![b'x'; ATTACHMENT_CHUNK_BYTES + 13]).unwrap();
    let (references, uploads) = prepare_attachments(std::slice::from_ref(&file), "send").unwrap();
    let id = references[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(id.len(), 36);
    assert_eq!(&id[14..15], "4");
    binding
        .outbox
        .push(json!({"type":"send","commandId":"send","attachments":references}));
    binding.uploads = uploads;
    journal(&store, &binding).unwrap();
    let bytes = Arc::new(Mutex::new(Vec::<u8>::new()));
    let received = bytes.clone();
    let saved = store.clone();
    let desktop_id = binding.summary.id;
    let mut lost = true;
    let host = Host::new(move |request| {
        assert_eq!(request["method"], "attachments.upload");
        let params = &request["params"];
        let durable = locked(&saved)
            .unwrap()
            .remote_session(desktop_id)
            .unwrap()
            .unwrap();
        assert_eq!(params["id"], durable.uploads[0].id);
        let data = STANDARD.decode(params["data"].as_str().unwrap()).unwrap();
        assert!(data.len() <= ATTACHMENT_CHUNK_BYTES);
        let offset = params["offset"].as_u64().unwrap() as usize;
        let mut bytes = received.lock().unwrap();
        if offset == bytes.len() {
            bytes.extend_from_slice(&data);
        } else {
            assert_eq!(&bytes[offset..offset + data.len()], data);
        }
        if lost {
            lost = false;
            return None;
        }
        Some(json!({"offset":offset+data.len()}))
    });
    assert!(upload_pending(&host.client, &host.machine.id, &store, &mut binding).is_err());
    assert_eq!(binding.uploads[0].id, id);
    let mut restored = locked(&store)
        .unwrap()
        .remote_session(binding.summary.id)
        .unwrap()
        .unwrap();
    upload_pending(&host.client, &host.machine.id, &store, &mut restored).unwrap();
    assert!(restored.uploads.is_empty());
    assert_eq!(bytes.lock().unwrap().len(), ATTACHMENT_CHUNK_BYTES + 13);
    let huge = dir.0.join("huge.bin");
    std::fs::File::create(&huge)
        .unwrap()
        .set_len(MAX_ATTACHMENT_BYTES + 1)
        .unwrap();
    assert!(prepare_attachments(&[huge], "too-big").is_err());
    assert!(prepare_attachments(&vec![file; 21], "too-many").is_err());
}

#[test]
fn question_labels_map_to_host_ids_and_resolved_approvals_disappear() {
    let value = json!({"session":{"pendingQuestion":{"requestId":7,"questions":[
        {"id":"q","prompt":"Choose","multiSelect":true,"allowCustom":true,"options":[{"id":"stable-id","label":"Visible label"}]}]},
        "blocks":[{"id":"live","text":"Write file","tool":{"title":"Edit","preview":{"title":"/repo/file"}},"approval":{"requestId":2}},
        {"approval":{"requestId":3,"decided":"allow"}},{"approval":{"requestId":4,"decided":"deny"}},{"approval":{"requestId":5,"decided":"cancelled"}}]}});
    let question = question(&value).unwrap();
    assert_eq!(question.id, "7");
    assert!(question.items[0].multiple);
    let answer = reply(
        &question,
        vec![vec!["Visible label".into(), "custom text".into()]],
    );
    assert_eq!(answer["answers"]["q"], json!(["stable-id"]));
    assert_eq!(answer["custom"]["q"], "custom text");
    let approvals = approvals(&value);
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0].id, "2");
    assert_eq!(approvals[0].detail, "/repo/file");
}

#[test]
fn model_ids_and_codex_controls_match_host_wire_schema() {
    assert_eq!(
        host_model("codex", Some("gpt-6.1-sol")).unwrap(),
        "codex:gpt-6.1-sol"
    );
    assert_eq!(
        host_model("opencode", Some("opencode:openai/gpt")).unwrap(),
        "opencode:openai/gpt"
    );
    assert!(host_model("codex", None).is_err());
    let settings = Settings {
        effort: Some("xhigh".into()),
        fast: true,
        service_tier: Some("priority".into()),
        ..Default::default()
    };
    let values = model_settings("codex", &settings);
    assert_eq!(values["reasoningEffort"], "xhigh");
    assert_eq!(values["serviceTier"], "priority");
    assert!(!values.contains_key("effort"));
    assert!(!values.contains_key("fast"));
    let values = model_settings("claude", &settings);
    assert_eq!(values["effort"], "xhigh");
    assert_eq!(values["fast"], "true");
}

#[test]
fn attaching_never_replays_pending_sends_or_stops_a_run_when_receiver_closes() {
    let dir = Directory::new();
    let store = dir.store();
    let mut binding = binding(&store);
    binding.session_id = Some("host-session".into());
    binding.outbox.push(json!({"type":"send","commandId":"pending-original","sessionId":"host-session","text":"not yet confirmed"}));
    journal(&store, &binding).unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    let host = Host::new(move |request| {
        recorded.lock().unwrap().push(request["method"].clone());
        Some(json!({"kind":"snapshot","value":snapshot("running",1)}))
    });
    let (tx, rx) = async_channel::unbounded();
    let (_controls_tx, controls) = std::sync::mpsc::channel();
    let settings = Settings {
        remote_action: Some(json!({"type":"attach"})),
        ..Default::default()
    };
    let client = host.client.clone();
    let summary = binding.summary.clone();
    let worker_store = store.clone();
    let worker = thread::spawn(move || {
        run_with_client(
            client,
            summary,
            String::new(),
            settings,
            controls,
            worker_store,
            Arc::new(AtomicBool::new(false)),
            tx,
        )
    });
    let next = receive(&rx);
    assert!(!next.finished);
    assert_eq!(next.rows[0].text, "Original message");
    drop(rx);
    worker.join().unwrap();
    assert!(
        requests
            .lock()
            .unwrap()
            .iter()
            .all(|method| method == "sessions.sync")
    );
    assert_eq!(
        locked(&store)
            .unwrap()
            .remote_session(binding.summary.id)
            .unwrap()
            .unwrap()
            .outbox[0]["commandId"],
        "pending-original"
    );
}

#[test]
fn explicit_stop_is_journaled_once_for_the_observed_run() {
    let dir = Directory::new();
    let store = dir.store();
    let mut binding = binding(&store);
    binding.session_id = Some("host-session".into());
    journal(&store, &binding).unwrap();
    let stops = Arc::new(AtomicUsize::new(0));
    let sent = stops.clone();
    let mut polls = 0;
    let host = Host::new(move |request| {
        if request["method"] == "commands.dispatch" {
            let command = &request["params"];
            assert_eq!(command["type"], "cancel");
            assert_eq!(command["runId"], "host-run");
            sent.fetch_add(1, Ordering::Relaxed);
            Some(receipt(command))
        } else {
            polls += 1;
            Some(
                json!({"kind":"snapshot","value":snapshot(if polls<4 {"running"}else{"idle"},polls)}),
            )
        }
    });
    let (tx, rx) = async_channel::unbounded();
    let (_controls_tx, controls) = std::sync::mpsc::channel();
    let settings = Settings {
        remote_action: Some(json!({"type":"attach"})),
        ..Default::default()
    };
    let client = host.client.clone();
    let summary = binding.summary.clone();
    let worker = thread::spawn(move || {
        run_with_client(
            client,
            summary,
            String::new(),
            settings,
            controls,
            store,
            Arc::new(AtomicBool::new(true)),
            tx,
        )
    });
    loop {
        if receive(&rx).finished {
            break;
        }
    }
    worker.join().unwrap();
    assert_eq!(stops.load(Ordering::Relaxed), 1);
}

/// This crosses the production Rust client, Node HTTP server, SQLite engine,
/// attachment parser and provider adapter. The fixture provider performs no
/// model requests; only its local JSON-lines protocol is exercised.
#[cfg(unix)]
#[test]
#[ignore = "requires npm run host:build and loopback networking"]
fn built_node_host_round_trip_preserves_native_wire_commands() {
    use std::{
        os::unix::fs::PermissionsExt,
        process::{Command, Stdio},
    };
    let directory = Directory::new();
    let cli = std::env::var_os("MONOCODE_TEST_HOST_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/host/monocode-host.mjs")
        });
    assert!(cli.is_file(), "Run npm run host:build first");
    let node = std::env::var("MONOCODE_TEST_NODE").unwrap_or_else(|_| "node".into());
    let bin = directory.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let provider = bin.join("codex");
    std::fs::write(&provider,r#"#!/usr/bin/env node
const fs = require('node:fs');
const path = require('node:path');
const send = value => process.stdout.write(JSON.stringify(value) + '\n');
if (process.argv.includes('--version')) { console.log('codex fixture'); process.exit(0); }
require('node:readline').createInterface({input:process.stdin}).on('line', line => {
  const request = JSON.parse(line);
  if (request.id == null) return;
  if (request.method === 'initialize') send({id:request.id,result:{}});
  else if (request.method === 'account/read') send({id:request.id,result:{account:{type:'fixture'},requiresOpenaiAuth:false}});
  else if (request.method === 'model/list') send({id:request.id,result:{data:[{model:'fixture-model',displayName:'Fixture',supportedReasoningEfforts:[{reasoningEffort:'high'}]}],nextCursor:null}});
  else if (request.method === 'thread/start' || request.method === 'thread/resume') send({id:request.id,result:{thread:{id:'fixture-thread'}}});
  else if (request.method === 'turn/start') {
    fs.appendFileSync(path.join(__dirname,'calls.log'),JSON.stringify(request.params)+'\n');
    send({id:request.id,result:{turn:{id:'fixture-turn'}}});
    setTimeout(() => {
      send({method:'item/agentMessage/delta',params:{threadId:'fixture-thread',turnId:'fixture-turn',itemId:'message',delta:'Native fixture completed'}});
      send({method:'turn/completed',params:{threadId:'fixture-thread',turn:{id:'fixture-turn',status:'completed'}}});
    },30);
  } else send({id:request.id,result:{}});
});
"#).unwrap();
    std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o700)).unwrap();
    let data = directory.0.join("host");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let log_path = directory.0.join("host.log");
    let log = std::fs::File::create(&log_path).unwrap();
    let fake_path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let child = Command::new(&node)
        .arg(&cli)
        .args(["serve", "--data-dir"])
        .arg(&data)
        .args(["--port", &port.to_string()])
        .env("PATH", fake_path)
        .env("NODE_OPTIONS", "--no-experimental-webstorage")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log))
        .spawn()
        .unwrap();
    struct RunningHost {
        child: std::process::Child,
        node: String,
        cli: PathBuf,
        data: PathBuf,
    }
    impl Drop for RunningHost {
        fn drop(&mut self) {
            let _ = Command::new(&self.node)
                .arg(&self.cli)
                .args(["stop", "--data-dir"])
                .arg(&self.data)
                .env("NODE_OPTIONS", "--no-experimental-webstorage")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if self.child.try_wait().ok().flatten().is_some() {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
    let mut host = RunningHost {
        child,
        node: node.clone(),
        cli: cli.clone(),
        data: data.clone(),
    };
    let deadline = Instant::now() + Duration::from_secs(12);
    while !data.join("running.json").is_file() {
        assert!(
            host.child.try_wait().unwrap().is_none(),
            "{}",
            std::fs::read_to_string(&log_path).unwrap_or_default()
        );
        assert!(
            Instant::now() < deadline,
            "Host startup timed out: {}",
            std::fs::read_to_string(&log_path).unwrap_or_default()
        );
        thread::sleep(Duration::from_millis(50));
    }
    let pair = Command::new(&node)
        .arg(&cli)
        .args(["pair", "--name", "Native fixture", "--json", "--data-dir"])
        .arg(&data)
        .env("NODE_OPTIONS", "--no-experimental-webstorage")
        .output()
        .unwrap();
    assert!(
        pair.status.success(),
        "{}",
        String::from_utf8_lossy(&pair.stderr)
    );
    let pair: Value = serde_json::from_slice(&pair.stdout).unwrap();
    let client = Arc::new(Connections::new(directory.0.join("connections")));
    let machine = client
        .connect(
            "Fixture".into(),
            format!("http://127.0.0.1:{port}"),
            pair["token"].as_str().unwrap().into(),
        )
        .unwrap();
    let repo = directory.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let opened = client
        .request(&machine.id, "projects.open", json!({"cwd":repo}))
        .unwrap();
    let store = directory.store();
    let project = locked(&store)
        .unwrap()
        .remember_remote_project(&machine.environment_id, &opened)
        .unwrap();
    let summary = locked(&store)
        .unwrap()
        .create("codex", &project.key)
        .unwrap();
    let attachment = directory.0.join("empty.txt");
    std::fs::write(&attachment, []).unwrap();
    let settings = Settings {
        model: Some("codex:fixture-model".into()),
        effort: Some("high".into()),
        attachments: vec![attachment],
        ..Default::default()
    };
    let run_action = |settings: Settings, text: &str| {
        let (tx, rx) = async_channel::unbounded();
        let (_controls_tx, controls) = std::sync::mpsc::channel();
        let worker_client = client.clone();
        let worker_store = store.clone();
        let worker_summary = summary.clone();
        let text = text.to_owned();
        let worker = thread::spawn(move || {
            run_with_client(
                worker_client,
                worker_summary,
                text,
                settings,
                controls,
                worker_store,
                Arc::new(AtomicBool::new(false)),
                tx,
            )
        });
        let mut rows = Vec::new();
        loop {
            let update = receive(&rx);
            if !update.rows.is_empty() {
                rows = update.rows;
            }
            if update.finished {
                assert_eq!(update.status, "Ready");
                break;
            }
        }
        worker.join().unwrap();
        rows
    };
    let rows = run_action(settings, "Hello fixture");
    assert!(
        rows.iter()
            .any(|row| row.role == "assistant" && row.text.contains("Native fixture completed"))
    );
    let binding = locked(&store)
        .unwrap()
        .remote_session(summary.id)
        .unwrap()
        .unwrap();
    assert!(binding.outbox.is_empty() && binding.uploads.is_empty());
    let session_id = binding.session_id.as_deref().unwrap();
    let snapshot = client.load_session(&machine.id, session_id, None).unwrap();
    assert_eq!(
        snapshot["session"]["modelSettings"]["reasoningEffort"],
        "high"
    );
    assert_eq!(
        snapshot["session"]["blocks"][0]["attachments"][0]["size"],
        0
    );
    let calls = std::fs::read_to_string(bin.join("calls.log")).unwrap();
    assert!(
        calls
            .lines()
            .any(|line| serde_json::from_str::<Value>(line).unwrap()["effort"] == "high")
    );
    let draft = Settings {
        model: Some("codex:fixture-model".into()),
        remote_action: Some(json!({"type":"draft"})),
        ..Default::default()
    };
    run_action(draft, "Keep this draft");
    let snapshot = client.load_session(&machine.id, session_id, None).unwrap();
    let draft = snapshot["session"]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["draft"] == true)
        .unwrap();
    let remove = Settings {
        model: Some("codex:fixture-model".into()),
        remote_action: Some(json!({"type":"removeDraft","draftBlockId":draft["id"]})),
        ..Default::default()
    };
    run_action(remove, "");
    let snapshot = client.load_session(&machine.id, session_id, None).unwrap();
    assert!(
        !snapshot["session"]["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|block| block["draft"] == true)
    );
}

#[test]
fn definite_rejection_clears_dependent_commands_but_keeps_original_prompt_for_recovery() {
    let dir = Directory::new();
    let store = dir.store();
    let mut binding = binding(&store);
    binding.outbox = vec![
        json!({"type":"configure","commandId":"configuration","sessionId":"host-session"}),
        json!({"type":"send","commandId":"send-original","text":"recover this prompt"}),
    ];
    binding.session_id = Some("host-session".into());
    journal(&store, &binding).unwrap();
    let host = Host::new(|_| Some(json!({"error":"Invalid model"})));
    assert!(
        dispatch_outbox(&host.client, &host.machine.id, &store, &mut binding)
            .unwrap_err()
            .starts_with("Host rejected request:")
    );
    assert!(binding.outbox.is_empty() && binding.uploads.is_empty());
    let durable = locked(&store)
        .unwrap()
        .remote_session(binding.summary.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        durable.rejected.unwrap()["commands"][1]["text"],
        "recover this prompt"
    );
}

#[test]
fn ambiguous_legacy_requests_block_direct_send_and_retry_before_transport() {
    let dir = Directory::new();
    let store = dir.store();
    let mut binding = binding(&store);
    binding.rejected = Some(json!({"legacyRecovery":true,"error":"Recover the original request"}));
    binding.outbox = vec![json!({"type":"create","commandId":"original-create"})];
    journal(&store, &binding).unwrap();
    let client = Arc::new(monocode_core::remote::Connections::new(&dir.0));
    for action in ["send", "retry"] {
        let (tx, rx) = async_channel::unbounded();
        let (_controls_tx, controls) = std::sync::mpsc::channel();
        run_with_client(
            client.clone(),
            binding.summary.clone(),
            "new message".into(),
            Settings {
                remote_action: Some(json!({"type":action})),
                ..Default::default()
            },
            controls,
            store.clone(),
            Arc::new(AtomicBool::new(false)),
            tx,
        );
        let result = receive(&rx);
        assert!(result.finished);
        assert_eq!(result.status, "Recover the original request");
        assert_eq!(
            locked(&store)
                .unwrap()
                .remote_session(binding.summary.id)
                .unwrap()
                .unwrap()
                .outbox,
            binding.outbox
        );
    }
}

#[test]
fn host_context_and_latest_turn_metrics_use_actual_session_fields() {
    let value = json!({"session":{"context":{"used":1200,"window":128000},"blocks":[
        {"role":"user","turnMetrics":{"inputTokens":1}},
        {"role":"user","turnMetrics":{"inputTokens":100,"outputTokens":25,"cacheReadTokens":80,"cacheWriteTokens":10,"cacheHitPercent":80.0}},
        {"role":"assistant","turnMetrics":{"inputTokens":999}},
        {"role":"user","draft":true,"turnMetrics":{"inputTokens":999}}
    ]}});
    let (context, metrics) = accounting(&value);
    assert_eq!(
        context,
        Some(monocode_core::context::Usage {
            used: 1200,
            window: Some(128000)
        })
    );
    let metrics = metrics.unwrap();
    assert_eq!(metrics.input_tokens, 100);
    assert_eq!(metrics.output_tokens, 25);
    assert_eq!(metrics.cache_read_tokens, 80);
    assert_eq!(metrics.cache_hit_percent, Some(80.0));
    let value = json!({"session":{"context":{"used":0},"blocks":[{"role":"user"}]}});
    let (context, metrics) = accounting(&value);
    assert_eq!(context.unwrap().window, None);
    assert!(metrics.is_none());
}

#[test]
fn paseo_draft_journals_naming_context_and_explicit_workspace_without_sending_twice() {
    for selected in [None, Some("chosen-workspace")] {
        let dir = Directory::new();
        let store = dir.store();
        let mut binding = binding(&store);
        binding.project.project_id = "paseo:/host/repo".into();
        journal(&store, &binding).unwrap();
        let commands = Arc::new(Mutex::new(Vec::new()));
        let recorded = commands.clone();
        let host = Host::new(move |request| {
            if request["method"] == "commands.dispatch" {
                let command = request["params"].clone();
                recorded.lock().unwrap().push(command.clone());
                Some(receipt(&command))
            } else {
                let mut value = snapshot("idle", 2);
                value["projectId"] = json!("paseo:/host/repo");
                Some(json!({"kind":"snapshot","value":value}))
            }
        });
        let settings: Settings = serde_json::from_value(json!({
            "model":"codex:fixture-model", "remote_workspace_id":selected
        }))
        .unwrap();
        locked(&store)
            .unwrap()
            .save_agent_settings(binding.summary.id, &settings)
            .unwrap();
        let saved = locked(&store)
            .unwrap()
            .agent_settings(binding.summary.id)
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::to_value(&saved).unwrap()["remote_workspace_id"],
            json!(selected)
        );
        if selected.is_none() {
            assert!(
                serde_json::to_value(&saved)
                    .unwrap()
                    .get("remote_workspace_id")
                    .is_none()
            );
        }
        let (tx, rx) = async_channel::unbounded();
        let (_controls_tx, controls) = std::sync::mpsc::channel();
        run_with_client(
            host.client.clone(),
            binding.summary.clone(),
            "Name this new task".into(),
            saved,
            controls,
            store.clone(),
            Arc::new(AtomicBool::new(false)),
            tx,
        );
        let result = receive(&rx);
        assert!(result.finished, "{}", result.status);
        let commands = commands.lock().unwrap();
        assert_eq!(commands.len(), 2, "{commands:?}");
        assert_eq!(commands[0]["type"], "create");
        assert_eq!(commands[0]["workspaceId"], json!(selected));
        assert_eq!(
            commands[0]["firstAgentContext"],
            json!({"prompt":"Name this new task","attachments":[]})
        );
        assert!(commands[0].get("initialPrompt").is_none());
        assert_eq!(commands[1]["type"], "send");
        assert_eq!(commands[1]["sessionId"], "host-session");
        assert_eq!(commands[1]["text"], "Name this new task");
        assert_ne!(commands[0]["commandId"], commands[1]["commandId"]);
    }
}

#[test]
fn paseo_attached_turn_becomes_ready_and_steer_has_an_exact_durable_delivery_receipt() {
    for lost in [false, true] {
        let dir = Directory::new();
        let store = dir.store();
        let mut bound = binding(&store);
        bound.session_id = Some("host-session".into());
        journal(&store, &bound).unwrap();
        let commands = Arc::new(Mutex::new(Vec::new()));
        let recorded = commands.clone();
        let host = Host::with_capabilities(vec!["paseo.steer"], move |r| {
            if r["method"] == "commands.dispatch" {
                let c = r["params"].clone();
                recorded.lock().unwrap().push(c.clone());
                if lost { None } else { Some(receipt(&c)) }
            } else {
                Some(json!({"kind":"snapshot","value":snapshot("running",1)}))
            }
        });
        let (tx, rx) = async_channel::unbounded();
        let (control_tx, controls) = std::sync::mpsc::channel();
        let client = host.client.clone();
        let saved = store.clone();
        let summary = bound.summary.clone();
        let settings = Settings {
            remote_action: Some(json!({"type":"attach","paseoFollowUps":true})),
            ..Default::default()
        };
        let worker = thread::spawn(move || {
            run_with_client(
                client,
                summary,
                String::new(),
                settings,
                controls,
                saved,
                Arc::new(AtomicBool::new(false)),
                tx,
            )
        });
        assert!(receive(&rx).turn_ready);
        control_tx
            .send(Control {
                id: "queued-steer".into(),
                decision: Decision::Steer(monocode_core::follow_up::Message {
                    id: "queued-steer".into(),
                    text: "Synthetic steer".into(),
                    ..Default::default()
                }),
            })
            .unwrap();
        let delivered = receive(&rx);
        if lost {
            assert!(delivered.follow_up_delivered.is_empty());
            assert_eq!(delivered.follow_up_errors[0].0, "queued-steer");
            let binding = locked(&store)
                .unwrap()
                .remote_session(bound.summary.id)
                .unwrap()
                .unwrap();
            assert!(binding.outbox.is_empty());
            assert_eq!(
                binding.rejected.unwrap()["commands"][0]["commandId"],
                "queued-steer"
            );
            assert!(
                !delivered.finished,
                "a failed steer keeps observing the remote agent"
            );
        } else {
            assert_eq!(delivered.follow_up_delivered, ["queued-steer"]);
            assert!(delivered.follow_up_errors.is_empty());
        }
        let cmds = commands.lock().unwrap();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0]["activeTurnBehavior"], "steer");
        assert_eq!(cmds[0]["runId"], "host-run");
        assert_eq!(cmds[0]["commandId"], "queued-steer");
        drop(cmds);
        assert_eq!(
            locked(&store)
                .unwrap()
                .setting(&format!("mono-delivered:{}:queued-steer", bound.summary.id))
                .unwrap()
                .as_deref(),
            if lost { None } else { Some("1") }
        );
        drop(rx);
        worker.join().unwrap();
    }
}

#[test]
fn paseo_queued_send_is_delivered_only_on_a_valid_receipt_and_unknown_ack_is_not_delivery() {
    for lost in [false, true] {
        let dir = Directory::new();
        let store = dir.store();
        let mut bound = binding(&store);
        bound.session_id = Some("host-session".into());
        journal(&store, &bound).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let host = Host::with_capabilities(vec!["paseo.steer"], move |r| {
            if r["method"] == "commands.dispatch" {
                if r["params"]["type"] == "send" {
                    count.fetch_add(1, Ordering::Relaxed);
                    assert_eq!(r["params"]["commandId"], "queued-normal");
                    if lost {
                        return None;
                    }
                }
                Some(receipt(&r["params"]))
            } else {
                Some(json!({"kind":"snapshot","value":snapshot("idle",2)}))
            }
        });
        let (tx, rx) = async_channel::unbounded();
        let (_control_tx, controls) = std::sync::mpsc::channel();
        run_with_client(
            host.client.clone(),
            bound.summary.clone(),
            "Synthetic queued".into(),
            Settings {
                model: Some("codex:fixture".into()),
                mono_message_id: Some("queued-normal".into()),
                remote_action: Some(json!({"type":"send","paseoFollowUps":true})),
                ..Default::default()
            },
            controls,
            store.clone(),
            Arc::new(AtomicBool::new(false)),
            tx,
        );
        let next = receive(&rx);
        assert!(next.finished);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        if lost {
            assert!(next.delivered.is_none());
            assert_eq!(next.follow_up_errors[0].0, "queued-normal");
            assert_eq!(
                locked(&store)
                    .unwrap()
                    .remote_session(bound.summary.id)
                    .unwrap()
                    .unwrap()
                    .outbox[0]["commandId"],
                "queued-normal"
            );
        } else {
            assert_eq!(next.delivered.as_deref(), Some("queued-normal"));
        }
    }
}

#[test]
fn paseo_steer_pre_send_deferral_releases_the_message_without_a_delivery_receipt() {
    let dir = Directory::new();
    let store = dir.store();
    let mut bound = binding(&store);
    bound.session_id = Some("host-session".into());
    journal(&store, &bound).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let host = Host::with_capabilities(vec!["paseo.steer"], move |r| {
        if r["method"] == "commands.dispatch" {
            count.fetch_add(1, Ordering::Relaxed);
            let mut v = receipt(&r["params"]);
            v["deferred"] = json!(true);
            Some(v)
        } else {
            Some(json!({"kind":"snapshot","value":snapshot("running",1)}))
        }
    });
    let (tx, rx) = async_channel::unbounded();
    let (control_tx, controls) = std::sync::mpsc::channel();
    let client = host.client.clone();
    let saved = store.clone();
    let summary = bound.summary.clone();
    let worker = thread::spawn(move || {
        run_with_client(
            client,
            summary,
            String::new(),
            Settings {
                remote_action: Some(json!({"type":"attach","paseoFollowUps":true})),
                ..Default::default()
            },
            controls,
            saved,
            Arc::new(AtomicBool::new(false)),
            tx,
        )
    });
    assert!(receive(&rx).turn_ready);
    control_tx
        .send(Control {
            id: "deferred".into(),
            decision: Decision::Steer(monocode_core::follow_up::Message {
                id: "deferred".into(),
                text: "Synthetic".into(),
                ..Default::default()
            }),
        })
        .unwrap();
    let next = receive(&rx);
    assert_eq!(next.follow_up_deferred, ["deferred"]);
    assert!(next.follow_up_delivered.is_empty());
    assert!(next.follow_up_errors.is_empty());
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert!(
        locked(&store)
            .unwrap()
            .setting(&format!("mono-delivered:{}:deferred", bound.summary.id))
            .unwrap()
            .is_none()
    );
    drop(rx);
    worker.join().unwrap();
}

#[test]
fn paseo_explicit_retry_reports_the_queued_send_id_without_transient_composer_settings() {
    let dir = Directory::new();
    let store = dir.store();
    let mut bound = binding(&store);
    bound.session_id = Some("host-session".into());
    bound.outbox = vec![
        json!({"type":"send","commandId":"queued-retry","followUpId":"queued-retry","sessionId":"host-session","text":"Synthetic queued retry"}),
    ];
    journal(&store, &bound).unwrap();
    let host = Host::with_capabilities(vec!["paseo.steer"], |r| {
        if r["method"] == "commands.dispatch" {
            Some(receipt(&r["params"]))
        } else {
            Some(json!({"kind":"snapshot","value":snapshot("idle",2)}))
        }
    });
    let (tx, rx) = async_channel::unbounded();
    let (_control_tx, controls) = std::sync::mpsc::channel();
    run_with_client(
        host.client.clone(),
        bound.summary.clone(),
        String::new(),
        Settings {
            remote_action: Some(json!({"type":"retry","paseoFollowUps":true})),
            ..Default::default()
        },
        controls,
        store.clone(),
        Arc::new(AtomicBool::new(false)),
        tx,
    );
    assert_eq!(receive(&rx).delivered.as_deref(), Some("queued-retry"));
    assert!(
        locked(&store)
            .unwrap()
            .remote_session(bound.summary.id)
            .unwrap()
            .unwrap()
            .outbox
            .is_empty()
    );
}

#[test]
fn observer_reports_a_host_title_change_once_and_never_writes_it_back() {
    let dir = Directory::new();
    let store = dir.store();
    let mut bound = binding(&store);
    bound.session_id = Some("host-session".into());
    bound.summary.title = "Fixture".into();
    journal(&store, &bound).unwrap();
    let methods = Arc::new(Mutex::new(Vec::new()));
    let recorded = methods.clone();
    let mut polls = 0;
    let host = Host::new(move |request| {
        recorded.lock().unwrap().push(request["method"].clone());
        polls += 1;
        let mut value = snapshot(if polls < 4 { "running" } else { "idle" }, polls);
        if polls > 1 {
            value["session"]["title"] = json!("Named by the host");
        }
        Some(json!({"kind":"snapshot","value":value}))
    });
    let (tx, rx) = async_channel::unbounded();
    let (_controls_tx, controls) = std::sync::mpsc::channel();
    let settings = Settings {
        remote_action: Some(json!({"type":"attach"})),
        ..Default::default()
    };
    let client = host.client.clone();
    let summary = bound.summary.clone();
    let saved = store.clone();
    let worker = thread::spawn(move || {
        run_with_client(
            client,
            summary,
            String::new(),
            settings,
            controls,
            saved,
            Arc::new(AtomicBool::new(false)),
            tx,
        )
    });
    let mut titles = Vec::new();
    loop {
        let next = receive(&rx);
        titles.push(next.title.clone());
        if next.finished {
            break;
        }
    }
    worker.join().unwrap();
    assert_eq!(
        titles,
        [None, Some("Named by the host".to_owned()), None, None],
        "only the tick where the host title changed carries it"
    );
    assert!(
        methods
            .lock()
            .unwrap()
            .iter()
            .all(|method| method == "sessions.sync")
    );
    assert_eq!(
        locked(&store)
            .unwrap()
            .remote_session(bound.summary.id)
            .unwrap()
            .unwrap()
            .summary
            .title,
        "Named by the host"
    );
}

fn windowed(revision: u64, status: &str, ids: &[&str]) -> Value {
    let mut value = snapshot(status, revision);
    value["session"]["blocks"] = json!(
        ids.iter()
            .map(|id| json!({"id":id,"role":"user","text":format!("message {id}")}))
            .collect::<Vec<_>>()
    );
    value
}
fn observe_window(capabilities: Vec<&'static str>) -> Vec<Update> {
    let dir = Directory::new();
    let store = dir.store();
    let mut bound = binding(&store);
    bound.session_id = Some("host-session".into());
    journal(&store, &bound).unwrap();
    let mut polls = 0;
    let host = Host::with_capabilities(capabilities, move |_| {
        polls += 1;
        // The host's bounded window slides by one block between snapshots.
        let mut value = match polls {
            1 => windowed(1, "running", &["a", "b", "c"]),
            2 => windowed(2, "running", &["b", "c", "d"]),
            3 => windowed(3, "running", &["c", "d", "e"]),
            _ => windowed(4, "idle", &["tail"]),
        };
        let before = if polls == 4 { 1101 } else { polls };
        value["session"]["historyWindow"] = json!({"before":before,"epoch":"e"});
        Some(json!({"kind":"snapshot","value":value}))
    });
    let (tx, rx) = async_channel::unbounded();
    let (_controls_tx, controls) = std::sync::mpsc::channel();
    run_with_client(
        host.client.clone(),
        bound.summary.clone(),
        String::new(),
        Settings {
            remote_action: Some(json!({"type":"attach","paseoFollowUps":true})),
            ..Default::default()
        },
        controls,
        store,
        Arc::new(AtomicBool::new(false)),
        tx,
    );
    let mut updates = Vec::new();
    while let Ok(next) = rx.try_recv() {
        updates.push(next);
    }
    updates
}

#[test]
fn paged_paseo_live_window_slide_is_relative_to_the_slid_window() {
    let updates = observe_window(vec!["paseo.steer", "paseo.history-pages"]);
    let layouts: Vec<_> = updates.iter().filter_map(|u| u.window.as_ref().map(|w| &w.layout)).collect();
    let ids = |layout: &crate::transcript::WindowLayout| -> Vec<String> {
        layout.iter().map(|(id, _)| id.clone()).collect()
    };
    assert_eq!(layouts.len(), 4, "{} updates", updates.len());
    assert_eq!(ids(layouts[0]), ["a", "b", "c"]);
    assert_eq!(ids(layouts[1]), ["b", "c", "d"]);
    assert_eq!(ids(layouts[2]), ["c", "d", "e"]);
    let rows = |layout: &crate::transcript::WindowLayout, id: &str| {
        layout.iter().find(|(i, _)| i == id).unwrap().1
    };
    assert!(rows(layouts[0], "a") > 0);
    let sent: Vec<_> = updates.iter().filter(|u| u.window.is_some()).collect();
    assert_eq!(
        (sent[0].start, sent[0].rows.len()),
        (
            0,
            rows(layouts[0], "a") + rows(layouts[0], "b") + rows(layouts[0], "c")
        )
    );
    // "a" slid out: the two kept blocks match, so only "d" is new at their end.
    assert_eq!(
        sent[1].start,
        rows(layouts[1], "b") + rows(layouts[1], "c")
    );
    assert_eq!(sent[1].rows.len(), rows(layouts[1], "d"));
    assert_eq!(
        sent[2].start,
        rows(layouts[2], "c") + rows(layouts[2], "d")
    );
    assert_eq!(sent[2].rows.len(), rows(layouts[2], "e"));
    let tail = sent[3].window.as_ref().unwrap();
    assert_eq!(tail.before, Some(1101));
    assert!(tail.pager.is_some());
    assert_eq!(ids(&tail.layout), ["tail"]);
    assert_eq!(sent[3].start, 0);
    assert_eq!(sent[3].rows.len(), rows(&tail.layout, "tail"));
}

#[test]
fn live_window_layout_is_absent_without_the_history_pages_capability() {
    let updates = observe_window(vec!["paseo.steer"]);
    assert!(!updates.is_empty());
    assert!(updates.iter().all(|u| u.window.is_none()));
    // The unpaged host keeps the whole-snapshot comparison: no slide accounting.
    assert!(updates.iter().any(|u| u.start == 0 && !u.rows.is_empty()));
}

#[test]
fn paseo_draft_with_remote_worktree_emits_worktree_spec_omits_workspace_id_and_preserves_command_id()
 {
    let spec = monocode_core::agent::RemoteWorktreeSpec {
        action: "branch-off".into(),
        branch_name: Some("feat/wt-draft".into()),
        base_branch: Some("main".into()),
        ref_name: Some("main".into()),
    };
    let roundtrip: monocode_core::agent::RemoteWorktreeSpec =
        serde_json::from_value(serde_json::to_value(&spec).unwrap()).unwrap();
    assert_eq!(roundtrip, spec);

    let dir = Directory::new();
    let store = dir.store();
    let mut binding = binding(&store);
    binding.project.project_id = "paseo:/host/repo".into();
    journal(&store, &binding).unwrap();

    let drop_first_create = Arc::new(AtomicBool::new(true));
    let drop_ref = drop_first_create.clone();
    let commands = Arc::new(Mutex::new(Vec::new()));
    let recorded = commands.clone();
    let host = Host::new(move |request| {
        if request["method"] == "paseo.worktrees" {
            return Some(json!({"projectId": request["params"]["projectId"], "isGitRepo": true}));
        }
        if request["method"] == "commands.dispatch" {
            let command = request["params"].clone();
            recorded.lock().unwrap().push(command.clone());
            if command["type"] == "create" && drop_ref.swap(false, Ordering::Relaxed) {
                return None;
            }
            Some(receipt(&command))
        } else {
            let mut value = snapshot("idle", 2);
            value["projectId"] = json!("paseo:/host/repo");
            Some(json!({"kind":"snapshot","value":value}))
        }
    });
    assert_eq!(
        host.client
            .request(
                &host.machine.id,
                "paseo.worktrees",
                json!({"projectId": "paseo:/host/repo"})
            )
            .unwrap()["isGitRepo"],
        true
    );

    let settings = Settings {
        model: Some("codex:fixture-model".into()),
        remote_worktree: Some(spec),
        // Even if remote_workspace_id or worktree_cwd were left behind, remote_worktree takes precedence and omits them.
        remote_workspace_id: Some("stale-workspace".into()),
        worktree_cwd: Some("remote://env/host/repo-wt".into()),
        ..Default::default()
    };
    locked(&store)
        .unwrap()
        .save_agent_settings(binding.summary.id, &settings)
        .unwrap();
    let saved = locked(&store)
        .unwrap()
        .agent_settings(binding.summary.id)
        .unwrap()
        .unwrap();

    // First send drops the create HTTP response; outbox preserves the exact create commandId.
    let (tx, rx) = async_channel::unbounded();
    let (_controls_tx, controls) = std::sync::mpsc::channel();
    run_with_client(
        host.client.clone(),
        binding.summary.clone(),
        "Implement F6 worktrees".into(),
        saved.clone(),
        controls,
        store.clone(),
        Arc::new(AtomicBool::new(false)),
        tx,
    );
    let first = receive(&rx);
    assert!(first.finished);
    let durable = locked(&store)
        .unwrap()
        .remote_session(binding.summary.id)
        .unwrap()
        .unwrap();
    assert_eq!(durable.outbox.len(), 2);
    let create_cmd_id = durable.outbox[0]["commandId"].as_str().unwrap().to_owned();
    assert_eq!(
        durable.outbox[0]["worktree"],
        json!({
            "action": "branch-off",
            "branchName": "feat/wt-draft",
            "baseBranch": "main",
            "refName": "main"
        })
    );
    assert!(durable.outbox[0].get("workspaceId").is_none());
    assert!(durable.outbox[0].get("worktreeCwd").is_none());

    // Retry reuses the exact same create commandId.
    let (tx, rx) = async_channel::unbounded();
    let (_controls_tx, controls) = std::sync::mpsc::channel();
    let mut retry_settings = saved;
    retry_settings.remote_action = Some(json!({"type": "retry"}));
    run_with_client(
        host.client.clone(),
        binding.summary.clone(),
        String::new(),
        retry_settings,
        controls,
        store.clone(),
        Arc::new(AtomicBool::new(false)),
        tx,
    );
    let second = receive(&rx);
    assert!(second.finished, "{}", second.status);
    let commands = commands.lock().unwrap();
    assert_eq!(commands.len(), 3);
    assert_eq!(commands[0]["type"], "create");
    assert_eq!(commands[1]["type"], "create");
    assert_eq!(commands[0]["commandId"], create_cmd_id);
    assert_eq!(commands[1]["commandId"], create_cmd_id);
    assert_eq!(commands[2]["type"], "send");
}
