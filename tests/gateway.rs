use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};
const BIN: &str = env!("CARGO_BIN_EXE_meowfik");
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn wait(mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < Duration::from_secs(8), "timed out");
        sleep(Duration::from_millis(60));
    }
}
fn command(home: &Path, url: &str) -> Command {
    let mut c = Command::new(BIN);
    c.env("MEOWFIK_HOME", home)
        .env("MEOWFIK_URL", url)
        .env_remove("MEOWFIK_TOKEN_FILE")
        .env_remove("MEOWFIK_PROVIDER")
        .env_remove("MEOWFIK_INFERENCE_CONFIG")
        .env_remove("MEOWFIK_INFERENCE_PROFILE")
        .env_remove("MEOWFIK_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("DEEPSEEK_API_KEY")
        .env_remove("MEOWFIK_MODEL")
        .env_remove("MEOWFIK_ENDPOINT");
    c
}
fn launch(c: &mut Command) -> Process {
    Process(c.stdout(Stdio::null()).spawn().unwrap())
}
fn output(c: &mut Command) -> Value {
    let o = c.output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_slice(&o.stdout).unwrap()
}

fn git_fixture(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .current_dir(directory)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_stops_unchanged_read_cycles_and_rechecks_a_reviewed_fix() {
    use axum::{Json, Router, routing::post};

    let model = Router::new().route(
        "/model",
        post(|Json(body): Json<Value>| async move {
            let messages = body["messages"].as_array().unwrap();
            let task = messages.iter().find(|message| message["role"] == "user").unwrap();
            let results: Vec<_> = messages.iter()
                .filter(|message| message["role"] == "tool")
                .map(|message| message["content"].as_str().unwrap())
                .collect();
            let step = results.len();
            let read = |path| ("read", json!({"path":path}));
            let (name, args) = match task["content"].as_str().unwrap() {
                "Repeat one read" => read("a.txt"),
                "Alternate between two reads" => read(if step % 2 == 0 { "a.txt" } else { "b.txt" }),
                "Fix the failing check" => match step {
                    0 => read("status.txt"),
                    1 => {
                        assert_eq!(results[0], "pending\n");
                        ("check", json!({}))
                    }
                    2 => {
                        assert!(results[1].starts_with("Check exit status: 1"));
                        ("replace", json!({"path":"status.txt","old":"pending","new":"passed"}))
                    }
                    3 => {
                        assert!(results[2].starts_with("Updated status.txt"));
                        ("check", json!({}))
                    }
                    4 => {
                        assert!(results[3].starts_with("Check exit status: 0"));
                        read("status.txt")
                    }
                    5 => {
                        assert_eq!(results[4], "passed\n");
                        return format!("data: {}\n\ndata: [DONE]\n\n",
                            json!({"choices":[{"delta":{"content":"Check passed after the approved fix"},"finish_reason":"stop"}]})
                        );
                    }
                    _ => panic!("unexpected additional model step"),
                },
                "Run both named checks" => match step {
                    0 => {
                        assert!(body["tools"].as_array().unwrap().iter().any(|tool| tool["function"]["name"] == "check_list"));
                        ("check_list", json!({}))
                    }
                    1 => {
                        assert!(results[0].contains("unit (default)") && results[0].contains("lint"));
                        ("check", json!({"name":"lint"}))
                    }
                    2 => {
                        assert!(results[1].contains("lint fixture"));
                        ("check", json!({"name":"unit"}))
                    }
                    3 => {
                        assert!(results[2].starts_with("Check exit status: 0"));
                        ("check", json!({}))
                    }
                    _ => panic!("unexpected additional named check"),
                },
                _ => panic!("unexpected fixture task"),
            };
            format!("data: {}\n\ndata: [DONE]\n\n",
                json!({"choices":[{"delta":{"tool_calls":[{"id":format!("call-{step}"),"index":0,
                    "function":{"name":name,"arguments":args.to_string()}}]},"finish_reason":"tool_calls"}]})
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let mock = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let fixture = tempfile::Builder::new()
        .prefix("meowfik-loop-")
        .tempdir()
        .unwrap();
    let home = fixture.path().join("state");
    let root = fixture.path().join("root");
    std::fs::create_dir(&root).unwrap();
    for (file, value) in [
        ("a.txt", "alpha"),
        ("b.txt", "beta"),
        ("status.txt", "pending\n"),
    ] {
        std::fs::write(root.join(file), value).unwrap();
    }
    let check = fixture.path().join("check.json");
    std::fs::write(
        &check,
        json!({"default":"unit","checks":[
            {"name":"unit","argv":["/usr/bin/grep","-qx","passed","status.txt"]},
            {"name":"lint","argv":["/usr/bin/printf","lint fixture"]}
        ]})
        .to_string(),
    )
    .unwrap();
    let cli = || command(&home, &url);
    let _gateway = launch(cli().args([
        "serve",
        "--port",
        &port.to_string(),
        "--provider",
        "custom",
        "--endpoint",
        &endpoint,
        "--no-api-key",
        "--model",
        "tool-loop",
        "--max-steps",
        "8",
    ]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let token = fixture.path().join("worker.token");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let worker_id = grant["device"].as_str().unwrap();
    let worker = || {
        let mut command = cli();
        command
            .env("MEOWFIK_TOKEN_FILE", &token)
            .args(["worker", "--allow-edits", "--root"])
            .arg(&root);
        command
    };
    let read_worker = launch(&mut worker());
    wait(|| output(cli().arg("workers")).to_string().contains(worker_id));
    let log = |thread| {
        output(cli().args(["log", thread]))
            .as_array()
            .unwrap()
            .clone()
    };
    for (thread, prompt, reason, count) in [
        ("repeat", "Repeat one read", "unchanged_read", 2),
        (
            "cycle",
            "Alternate between two reads",
            "alternating_reads",
            4,
        ),
    ] {
        let run = output(cli().args([
            "chat", "--detach", "--thread", thread, "--worker", worker_id, prompt,
        ]));
        wait(|| log(thread).iter().any(|event| event["kind"] == "failed"));
        let events = log(thread);
        assert_eq!(
            events
                .iter()
                .filter(|event| event["kind"] == "tool")
                .count(),
            count
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event["kind"] == "model")
                .count(),
            count + 1
        );
        let stop = events
            .iter()
            .find(|event| event["kind"] == "tool_loop")
            .unwrap();
        assert_eq!(stop["run"], run["run"]);
        assert_eq!(stop["data"], json!({"tool":"read","reason":reason}));
        assert!(events.iter().all(|event| event["kind"] != "approval"));
    }
    drop(read_worker);
    wait(|| output(cli().arg("workers")).as_array().unwrap().is_empty());
    let mut sandboxed = Process(
        worker()
            .arg("--check-config")
            .arg(&check)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    wait(|| {
        sandboxed.0.try_wait().unwrap().is_some()
            || output(cli().arg("workers"))
                .as_array()
                .unwrap()
                .iter()
                .any(|worker| worker["check"] == true)
    });
    if sandboxed.0.try_wait().unwrap().is_some() {
        let mut error = String::new();
        std::io::Read::read_to_string(&mut sandboxed.0.stderr.take().unwrap(), &mut error).unwrap();
        assert!(error.contains("Bubblewrap"), "{error}");
        eprintln!("The reviewed check fixture requires Bubblewrap: {error}");
        return;
    }
    output(cli().args([
        "chat",
        "--detach",
        "--thread",
        "fix",
        "--worker",
        worker_id,
        "Fix the failing check",
    ]));
    let mut approved = Vec::new();
    for path in ["workspace check", "status.txt", "workspace check"] {
        let fresh = || {
            log("fix")
                .into_iter()
                .find(|event| {
                    event["kind"] == "approval"
                        && event["data"]["id"]
                            .as_str()
                            .is_some_and(|id| !approved.iter().any(|earlier| earlier == id))
                })
                .map(|event| event["data"].clone())
        };
        wait(|| fresh().is_some());
        let approval = fresh().unwrap();
        assert_eq!(approval["path"], path);
        let id = approval["id"].as_str().unwrap();
        output(cli().args(["approve", id]));
        approved.push(id.to_owned());
    }
    wait(|| log("fix").iter().any(|event| event["kind"] == "completed"));
    let events = log("fix");
    let receipts: Vec<_> = events
        .iter()
        .filter(|event| event["kind"] == "receipt")
        .map(|event| event["data"]["operation"].as_str().unwrap())
        .collect();
    assert_eq!(receipts, approved);
    assert!(events.iter().all(|event| event["kind"] != "tool_loop"));
    assert_eq!(
        std::fs::read_to_string(root.join("status.txt")).unwrap(),
        "passed\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "alpha"
    );
    assert_eq!(std::fs::read_to_string(root.join("b.txt")).unwrap(), "beta");
    output(cli().args([
        "chat",
        "--detach",
        "--thread",
        "named",
        "--worker",
        worker_id,
        "Run both named checks",
    ]));
    for name in ["lint", "unit"] {
        let mut approval = None;
        wait(|| {
            approval = log("named")
                .into_iter()
                .find(|event| event["kind"] == "approval" && event["data"]["check"] == name);
            approval.is_some()
        });
        let approval = approval.unwrap();
        output(cli().args(["approve", approval["data"]["id"].as_str().unwrap()]));
    }
    wait(|| log("named").iter().any(|event| event["kind"] == "failed"));
    let events = log("named");
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == "approval")
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == "receipt")
            .count(),
        2
    );
    assert!(events.iter().any(
        |event| event["kind"] == "tool_loop" && event["data"]["reason"] == "check_already_ran"
    ));
    mock.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_comparison_isolates_fixtures_and_reserves_both_attempts() {
    use axum::{Json, Router, extract::Path as RouteParam, http::HeaderMap, routing::post};
    use std::sync::{Arc, Mutex};

    let requests = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let seen = requests.clone();
    let router = Router::new().route("/{profile}", post(move |
        RouteParam(profile): RouteParam<String>, headers: HeaderMap, Json(body): Json<Value>
    | {
        let seen = seen.clone();
        async move {
            assert_eq!(headers["authorization"], format!("Bearer {profile}-key"));
            assert_eq!(body["model"], format!("fixture-{profile}"));
            let messages = body["messages"].as_array().unwrap();
            let prompt = messages.last().unwrap()["content"].as_str().unwrap();
            seen.lock().unwrap().push((profile.clone(), body.clone()));
            let (delta, finish, usage) = match prompt {
                "Private conversation marker" => (json!({"content":"remembered here"}), "stop", Some(2)),
                "Check chat continuity" => {
                    assert!(body.to_string().contains("Private conversation marker"));
                    assert!(!body.to_string().contains("/compare"));
                    (json!({"content":"continuity verified"}), "stop", Some(2))
                }
                _ => {
                    assert_eq!(messages.len(), 1);
                    assert_eq!(messages[0]["role"], "user");
                    assert_eq!(body["max_tokens"], 16);
                    match (prompt.contains("lavender"), profile.as_str()) {
                        (true, "alpha") => (json!({"content":"lavender"}), "stop", Some(3)),
                        (true, "beta") => (json!({"refusal":"fixture refusal"}), "stop", Some(4)),
                        (_, "alpha") => (
                            json!({"tool_calls":[{"index":0,"id":"ok","function":{"name":"select_item","arguments":"{\"id\":\"blue-mug\"}"}}]}),
                            "tool_calls", Some(3)
                        ),
                        (_, "beta") => (
                            json!({"tool_calls":[{"index":0,"id":"unexpected","function":{"name":"replace","arguments":"{\"id\":\"blue-mug\"}"}}]}),
                            "tool_calls", None
                        ),
                        _ => panic!("unknown model profile"),
                    }
                }
            };
            let stats = usage.map_or_else(String::new, |tokens| format!(
                "data: {}\n\n", json!({"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":tokens}})
            ));
            format!("data: {}\n\n{stats}data: [DONE]\n\n", json!({"choices":[{"delta":delta,"finish_reason":finish}]}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let model = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let state = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let home = state.path().join("home");
    let cli = || command(&home, &url);
    let config = state.path().join("profiles.toml");
    let profile = |name: &str, limit| {
        let key_name = name.to_ascii_uppercase();
        format!(
            r#"
[profiles.{name}]
provider = "custom"
model = "fixture-{name}"
endpoint = "{origin}/{name}"
key_env = "MEOWFIK_COMPARE_{key_name}"
max_output_tokens = {limit}
daily_output_tokens = 59

[profiles.{name}.pricing]
input_token_ceiling = 50
input_microusd_per_million = 2000000
output_microusd_per_million = 3000000
"#
        )
    };
    std::fs::write(
        &config,
        format!(
            "default_profile = \"alpha\"\n{}{}",
            profile("alpha", 16),
            profile("beta", 24)
        ),
    )
    .unwrap();
    let _gateway = launch(
        cli()
            .env("MEOWFIK_COMPARE_ALPHA", "alpha-key")
            .env("MEOWFIK_COMPARE_BETA", "beta-key")
            .args([
                "serve",
                "--port",
                &port.to_string(),
                "--enable-inference-profile",
                "beta",
                "--inference-config",
            ])
            .arg(config),
    );
    wait(|| cli().arg("model-status").output().unwrap().status.success());
    assert!(chat(cli().args(["chat", "Private conversation marker"])).contains("remembered here"));
    let operator = std::fs::read_to_string(home.join("operator.token")).unwrap();
    let submit = |token: &str, turn: Value| {
        reqwest::Client::new()
            .post(format!("{url}/v1/turns"))
            .bearer_auth(token.trim())
            .json(&turn)
            .send()
    };
    let turn = |id, text| json!({"id":id,"thread":"main","text":text});
    let text = turn("text-check", "/compare alpha beta text");
    let viewer_file = state.path().join("viewer.token");
    output(
        cli()
            .args(["pair", "--role", "viewer", "--out"])
            .arg(&viewer_file),
    );
    let viewer = std::fs::read_to_string(viewer_file).unwrap();
    assert_eq!(submit(&viewer, text.clone()).await.unwrap().status(), 403);
    let accepted: Value = submit(&operator, text.clone())
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let retry: Value = submit(&operator, text).await.unwrap().json().await.unwrap();
    assert_eq!(accepted, retry);

    let log = || {
        output(cli().args(["log", "main"]))
            .as_array()
            .unwrap()
            .clone()
    };
    let find = |kind: &str, run: &Value| {
        log()
            .into_iter()
            .find(|event| event["kind"] == kind && event["run"] == *run)
            .map(|event| event["data"].clone())
    };
    wait(|| find("completed", &accepted["run"]).is_some());
    let outcome = find("comparison", &accepted["run"]).unwrap();
    assert_eq!(outcome["fixture"], "text-v1");
    assert_eq!(outcome["output_limit"], 16);
    assert_eq!(outcome["attempts"][0]["outcome"], "passed");
    assert_eq!(outcome["attempts"][1]["outcome"], "declined");
    assert_eq!(outcome["attempts"][0]["estimated_microusd"], 29);
    assert!(outcome["attempts"][0]["first_output_ms"].as_u64().is_some());

    let summary = chat(cli().args(["chat", "/compare alpha beta tool"]));
    assert!(
        summary.contains("tool-v1") && summary.contains("fixture mismatch"),
        "{summary}"
    );
    let events = log();
    assert!(
        events
            .iter()
            .all(|event| event["kind"] != "approval" && event["kind"] != "receipt")
    );
    let tool = events
        .iter()
        .rev()
        .find(|event| event["kind"] == "comparison")
        .unwrap();
    assert_eq!(tool["data"]["attempts"][0]["outcome"], "passed");
    assert!(tool["data"]["attempts"][1]["output_tokens"].is_null());
    let before = output(cli().arg("usage"));
    assert_eq!(before["requests"], 5);
    assert_eq!(before["output_reserved"], 16);
    let limited = output(cli().args(["chat", "--detach", "/compare alpha beta text"]));
    wait(|| find("failed", &limited["run"]).is_some());
    assert!(
        find("failed", &limited["run"])
            .unwrap()
            .to_string()
            .contains("equal comparison requests")
    );
    assert_eq!(before, output(cli().arg("usage")));
    let rejected = submit(&operator, json!({"id":"queue-check","thread":"main","enqueue":true,"text":"/compare alpha beta text"})).await.unwrap();
    assert_eq!(rejected.status(), 409);
    assert!(chat(cli().args(["chat", "Check chat continuity"])).contains("continuity verified"));
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    let compared: Vec<_> = requests
        .iter()
        .filter(|(_, body)| body["messages"].as_array().unwrap().len() == 1)
        .collect();
    assert_eq!(compared.len(), 4);
    for pair in compared.chunks_exact(2) {
        assert_ne!(pair[0].0, pair[1].0);
        assert_eq!(pair[0].1["messages"], pair[1].1["messages"]);
        assert_eq!(pair[0].1["tools"], pair[1].1["tools"]);
    }
    assert_eq!(compared[2].1["tools"][0]["function"]["name"], "select_item");
    model.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_switch_preserves_reviews_queue_routes_and_workspace_context() {
    use axum::{Json, Router, extract::Path as RouteParam, http::HeaderMap, routing::post};
    use std::sync::{Arc, Mutex};

    let calls = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let seen = calls.clone();
    let model = Router::new().route("/{route}", post(move |RouteParam(route): RouteParam<String>, headers: HeaderMap, Json(body): Json<Value>| {
        let seen = seen.clone();
        async move {
            let (expected_model, key) = if route == "alpha" { ("fixture-alpha", "alpha-key") } else { ("fixture-beta", "beta-key") };
            assert_eq!(headers["authorization"], format!("Bearer {key}"));
            assert_eq!(body["model"], expected_model);
            let last = &body["messages"].as_array().unwrap().last().unwrap();
            let prompt = last["content"].as_str().unwrap();
            seen.lock().unwrap().push((route.clone(), prompt.into()));
            let (delta, finish) = match prompt {
                "Begin reviewed edit" => {
                    assert_eq!(route, "alpha");
                    (json!({"tool_calls":[{"id":"edit","index":0,"function":{"name":"replace",
                        "arguments":"{\"path\":\"doc\",\"old\":\"alpha baseline\",\"new\":\"approved from alpha\"}"}}]}), "tool_calls")
                }
                "Check other workspace" => {
                    assert_eq!(route, "alpha");
                    assert!(!body.to_string().contains("Begin reviewed edit"));
                    (json!({"content":"other workspace stayed on alpha"}), "stop")
                }
                previous if last["role"] == "tool" => {
                    assert_eq!(route, "alpha");
                    assert!(previous.contains("Updated doc"));
                    (json!({"content":"approved edit finished on alpha"}), "stop")
                }
                _ => (json!({"content":format!("{route} handled {prompt}")}), "stop"),
            };
            format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                json!({"choices":[{"delta":delta,"finish_reason":finish}]}),
                json!({"choices":[],"usage":{"prompt_tokens":80,"completion_tokens":4}}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mock = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
    let state = tempfile::tempdir().unwrap();
    let project = tempfile::Builder::new()
        .prefix("profile-switch-")
        .tempdir()
        .unwrap();
    let other = tempfile::Builder::new()
        .prefix("profile-other-")
        .tempdir()
        .unwrap();
    std::fs::write(project.path().join("doc"), "alpha baseline\n").unwrap();
    let configuration = state.path().join("models.toml");
    let write_config = |beta_path| {
        std::fs::write(
            &configuration,
            format!(
                r#"
default_profile = "alpha"
[profiles.alpha]
provider = "custom"
model = "fixture-alpha"
endpoint = "{base}/alpha"
key_env = "MEOWFIK_FIXTURE_ALPHA"
max_output_tokens = 16
daily_output_tokens = 500

[profiles.beta]
provider = "custom"
model = "fixture-beta"
endpoint = "{base}/{beta_path}"
key_env = "MEOWFIK_FIXTURE_BETA"
max_output_tokens = 16
daily_output_tokens = 90

[profiles.hidden]
provider = "custom"
model = "unregistered"
endpoint = "{base}/hidden"
no_api_key = true
"#
            ),
        )
        .unwrap()
    };
    write_config("beta");

    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let home = state.path().join("home");
    let cli = || command(&home, &url);
    let serve = || {
        launch(
            cli()
                .env("MEOWFIK_FIXTURE_ALPHA", "alpha-key")
                .env("MEOWFIK_FIXTURE_BETA", "beta-key")
                .args(["serve", "--port", &port.to_string(), "--inference-config"])
                .arg(&configuration)
                .args(["--enable-inference-profile", "beta"]),
        )
    };
    let gateway = serve();
    let ready = || cli().arg("model-status").output().unwrap().status.success();
    wait(ready);
    assert_eq!(output(cli().arg("model-status"))["daily_output_tokens"], 90);
    let enroll = |name: &str, directory: &Path| {
        let token = state.path().join(name);
        let paired = output(
            cli()
                .args(["pair", "--role", "worker", "--out"])
                .arg(&token),
        );
        let worker = launch(
            cli()
                .env("MEOWFIK_TOKEN_FILE", token)
                .args(["worker", "--reconnect", "--allow-edits", "--root"])
                .arg(directory),
        );
        (paired["device"].as_str().unwrap().to_owned(), worker)
    };
    let (worker, _project_worker) = enroll("project.token", project.path());
    let (other_worker, _other_worker) = enroll("other.token", other.path());
    let connected = || output(cli().arg("workers")).as_array().unwrap().len() == 2;
    wait(connected);

    let catalog = || output(cli().args(["model", "list", "--worker", &worker]));
    let before = catalog();
    assert_eq!(before["active"]["profile"], "alpha");
    assert_eq!(before["profiles"].as_array().unwrap().len(), 2);
    assert!(!before.to_string().contains("alpha-key"));
    assert!(!before.to_string().contains("/alpha"));
    assert!(
        !cli()
            .args(["model", "use", "hidden", "--worker", &worker])
            .output()
            .unwrap()
            .status
            .success()
    );
    let viewer = state.path().join("viewer.token");
    output(
        cli()
            .args(["pair", "--role", "viewer", "--out"])
            .arg(&viewer),
    );
    assert!(
        !cli()
            .env("MEOWFIK_TOKEN_FILE", viewer)
            .args(["model", "use", "beta", "--worker", &worker])
            .output()
            .unwrap()
            .status
            .success()
    );
    let submit = |request: &str, text: &str, enqueue: bool| {
        let mut cli = cli();
        cli.args(["chat", "--worker", &worker, "--id", request, "--detach"]);
        if enqueue {
            cli.arg("--enqueue");
        }
        output(cli.arg(text))["run"].as_str().unwrap().to_owned()
    };
    let event = |run: &str, kind| {
        let mut found = None;
        wait(|| {
            found = output(cli().args(["log", "main"]))
                .as_array()
                .unwrap()
                .iter()
                .find(|event| event["run"] == run && event["kind"] == kind)
                .cloned();
            found.is_some()
        });
        found.unwrap()["data"].clone()
    };
    let original = submit("original", "Begin reviewed edit", false);
    let approval = event(&original, "approval");
    let queued_alpha = submit("queued-alpha", "queued before switch", true);
    let switched = output(cli().args(["model", "use", "beta", "--worker", &worker]));
    assert_eq!(switched["active"]["profile"], "beta");
    assert_ne!(before["revision"], switched["revision"]);
    assert_eq!(output(cli().arg("threads"))[0]["approval"], approval["id"]);

    let operator = std::fs::read_to_string(home.join("operator.token")).unwrap();
    let stale_turn = reqwest::Client::new()
        .post(format!("{url}/v1/turns"))
        .bearer_auth(operator.trim())
        .json(&json!({"id":"stale-client","thread":"main","worker":worker,
            "enqueue":true,"text":"must stay in the draft","model_revision":before["revision"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(stale_turn.status(), reqwest::StatusCode::CONFLICT);
    assert!(
        stale_turn
            .text()
            .await
            .unwrap()
            .contains("Model selection changed")
    );
    let queued_beta = submit("queued-beta", "queued after switch", true);
    output(cli().args(["approve", approval["id"].as_str().unwrap()]));
    assert_eq!(
        event(&original, "completed"),
        "approved edit finished on alpha"
    );
    assert_eq!(
        event(&queued_alpha, "completed"),
        "alpha handled queued before switch"
    );
    assert_eq!(
        event(&queued_beta, "completed"),
        "beta handled queued after switch"
    );
    assert_eq!(event(&original, "inference_route")["profile"], "alpha");
    assert_eq!(event(&queued_beta, "inference_route")["profile"], "beta");
    assert_eq!(
        std::fs::read_to_string(project.path().join("doc")).unwrap(),
        "approved from alpha\n"
    );
    assert!(
        chat(cli().args(["chat", "--worker", &other_worker, "Check other workspace"]))
            .contains("other workspace stayed on alpha")
    );

    let review = submit(
        "before-restart",
        r#"/replace {"path":"doc","old":"from alpha","new":"after restart"}"#,
        false,
    );
    event(&review, "approval");
    let waiting = submit("pinned-before-restart", "must stay on retired beta", true);
    drop(gateway);
    write_config("beta-v2");
    let _gateway = serve();
    wait(ready);
    wait(connected);
    let stale = catalog();
    assert_eq!(stale["selected"], "beta");
    assert_eq!(stale["stale"], true);
    assert!(stale["active"].is_null());
    assert!(
        !cli()
            .args(["chat", "--worker", &worker, "profile must be reselected"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(output(cli().arg("threads"))[0]["queued"], 1);
    output(cli().args(["cancel", &waiting]));
    output(cli().args(["model", "use", "beta", "--worker", &worker]));
    let updated = submit("new-beta", "explicit new beta", false);
    assert_eq!(
        event(&updated, "completed"),
        "beta-v2 handled explicit new beta"
    );
    let reset = output(cli().args(["model", "reset", "--worker", &worker]));
    assert!(reset["selected"].is_null());
    assert_eq!(reset["active"]["profile"], "alpha");
    assert!(
        !calls
            .lock()
            .unwrap()
            .iter()
            .any(|(_, prompt)| prompt.starts_with("must stay"))
    );
    mock.abort();
}

#[test]
fn linked_worktree_worker_edits_and_inspects_its_own_checkout() {
    let state = tempfile::tempdir().unwrap();
    let projects = tempfile::Builder::new()
        .prefix("worktree-fixture-")
        .tempdir()
        .unwrap();
    let root = projects.path().join("parent");
    let under = projects.path().join("children");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&under).unwrap();
    let git = git_fixture;
    git(&root, &["init", "-b", "main"]);
    std::fs::write(root.join("doc"), "committed baseline\n").unwrap();
    std::fs::write(root.join(".gitignore"), "ignored.log\n").unwrap();
    git(&root, &["add", "doc", ".gitignore"]);
    git(&root, &["commit", "-m", "Initial fixture"]);
    std::fs::write(root.join("doc"), "parent uncommitted\n").unwrap();
    std::fs::write(root.join("unrelated"), "keep forever\n").unwrap();

    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("home"), &url);
    let worktree = |action| {
        let mut cli = cli();
        cli.args(["worktree", action, "task", "--root"])
            .arg(&root)
            .arg("--under")
            .arg(&under);
        cli
    };
    git(
        &root,
        &["config", "filter.fixture.smudge", "/usr/bin/false"],
    );
    let denied = worktree("add").output().unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("filter, include"));
    assert!(!under.join("task").exists());
    git(&root, &["config", "--unset", "filter.fixture.smudge"]);
    let created = output(&mut worktree("add"));
    assert_eq!(created["branch"], "meowfik/task");
    assert_eq!(output(&mut worktree("add")), created);
    let child = under.join("task");
    assert_eq!(
        std::fs::read_to_string(child.join("doc")).unwrap(),
        "committed baseline\n"
    );
    assert!(!child.join("unrelated").exists());

    let _gateway = launch(cli().args([
        "serve",
        "--provider",
        "offline",
        "--port",
        &port.to_string(),
    ]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let token = state.path().join("worker.token");
    let worker = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let id = worker["device"].as_str().unwrap();
    let wrong = cli()
        .env("MEOWFIK_TOKEN_FILE", &token)
        .args(["worker", "--git-inspect", "--root"])
        .arg(&child)
        .arg("--git-common-dir")
        .arg(child.join(".git"))
        .output()
        .unwrap();
    assert!(!wrong.status.success());
    let worker = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", &token)
            .args(["worker", "--allow-edits", "--git-inspect", "--root"])
            .arg(&child)
            .arg("--git-common-dir")
            .arg(root.join(".git")),
    );
    wait(|| {
        output(cli().arg("workers"))
            .as_array()
            .unwrap()
            .iter()
            .any(|worker| worker["device"] == id && worker["git"] == true)
    });
    let status = || chat(cli().args(["chat", "--thread", "child", "--worker", id, "/git status"]));
    assert!(status().contains("## meowfik/task"));
    let denied = worktree("remove").output().unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("stop workers"));

    let edit = output(cli().args([
        "chat",
        "--thread",
        "child",
        "--worker",
        id,
        "--detach",
        r#"/replace {"path":"doc","old":"committed baseline","new":"child result"}"#,
    ]));
    let mut approval = None;
    wait(|| {
        approval = output(cli().args(["log", "child"]))
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["run"] == edit["run"] && e["kind"] == "approval")
            .map(|e| e["data"]["id"].as_str().unwrap().to_owned());
        approval.is_some()
    });
    output(cli().args(["approve", &approval.unwrap()]));
    wait(|| {
        std::fs::read_to_string(child.join("doc")).unwrap() == "child result\n"
            && output(cli().arg("threads"))[0]["state"] == "completed"
    });
    let diff = chat(cli().args(["chat", "--thread", "child", "--worker", id, "/git diff doc"]));
    assert!(diff.contains("+child result") && !diff.contains("parent uncommitted"));
    assert_eq!(
        std::fs::read_to_string(root.join("doc")).unwrap(),
        "parent uncommitted\n"
    );
    drop(worker);
    assert!(!worktree("remove").output().unwrap().status.success());
    git(&child, &["add", "doc"]);
    git(&child, &["commit", "-m", "Preserve child result"]);
    let child_head = git(&child, &["rev-parse", "HEAD"]);
    std::fs::write(child.join("ignored.log"), "could contain work").unwrap();
    assert!(!worktree("remove").output().unwrap().status.success());
    std::fs::remove_file(child.join("ignored.log")).unwrap();
    assert_eq!(
        output(&mut worktree("remove"))["retained_branch"],
        "meowfik/task"
    );
    assert!(!child.exists());
    assert_eq!(git(&root, &["rev-parse", "meowfik/task"]), child_head);
    assert_eq!(
        std::fs::read_to_string(root.join("unrelated")).unwrap(),
        "keep forever\n"
    );
}

#[test]
fn remote_worktrees_require_enrollment_and_create_only_the_reviewed_commit() {
    let state = tempfile::tempdir().unwrap();
    let projects = tempfile::Builder::new()
        .prefix("worktree-remote-")
        .tempdir()
        .unwrap();
    let root = projects.path().join("parent");
    let under = projects.path().join("children");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&under).unwrap();
    git_fixture(&root, &["init", "-b", "main"]);
    std::fs::write(root.join("doc"), "reviewed baseline\n").unwrap();
    git_fixture(&root, &["add", "doc"]);
    git_fixture(&root, &["commit", "-m", "Initial fixture"]);
    let reviewed = git_fixture(&root, &["rev-parse", "HEAD"]);
    std::fs::write(root.join("untracked"), "parent only\n").unwrap();

    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("home"), &url);
    let _gateway = launch(cli().args([
        "serve",
        "--provider",
        "offline",
        "--port",
        &port.to_string(),
    ]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let token = state.path().join("worker.token");
    let pairing = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let worker_id = pairing["device"].as_str().unwrap();
    let start_worker = |enrolled| {
        let mut command = cli();
        command
            .env("MEOWFIK_TOKEN_FILE", &token)
            .args(["worker", "--root"])
            .arg(&root);
        if enrolled {
            command.arg("--worktree-parent").arg(&under);
        }
        launch(&mut command)
    };
    let discover = |enrolled| {
        wait(|| output(cli().arg("workers"))[0]["worktrees"] == enrolled);
    };
    let worker = start_worker(false);
    discover(false);
    let send = |thread, request, text| {
        output(cli().args([
            "chat", "--thread", thread, "--worker", worker_id, "--id", request, "--detach", text,
        ]))
    };
    let events = |thread| output(cli().args(["log", thread]));
    let event = |thread, run: &Value, kind| {
        let mut result = None;
        wait(|| {
            result = events(thread)
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["run"] == run["run"] && e["kind"] == kind)
                .cloned();
            result.is_some()
        });
        result.unwrap()
    };
    let disabled = send("disabled", "disabled", "/worktree add feature");
    assert!(
        event("disabled", &disabled, "failed")
            .to_string()
            .contains("--worktree-parent")
    );
    drop(worker);
    wait(|| output(cli().arg("workers")).as_array().unwrap().is_empty());
    let _worker = start_worker(true);
    discover(true);

    let refused = send("declined", "declined", "/worktree add declined");
    let approval = event("declined", &refused, "approval");
    output(cli().args(["deny", approval["data"]["id"].as_str().unwrap()]));
    assert!(!under.join("declined").exists());

    let collision = send("collision", "collision", "/worktree add occupied");
    let approval = event("collision", &collision, "approval");
    std::fs::create_dir(under.join("occupied")).unwrap();
    std::fs::write(under.join("occupied/keep"), "keep this\n").unwrap();
    output(cli().args(["approve", approval["data"]["id"].as_str().unwrap()]));
    let failure = event("collision", &collision, "failed");
    assert!(
        failure
            .to_string()
            .contains("worktree destination already exists")
    );
    assert_eq!(
        std::fs::read_to_string(under.join("occupied/keep")).unwrap(),
        "keep this\n"
    );

    let text = "/worktree add feature";
    let run = send("provision", "provision", text);
    let approval = event("provision", &run, "approval");
    let child = under.join("feature");
    assert_eq!(approval["data"]["path"], child.to_str().unwrap());
    let diff = approval["data"]["diff"].as_str().unwrap();
    assert!(diff.contains("meowfik/feature") && diff.contains(&reviewed));
    assert!(!child.exists());
    assert!(git_fixture(&root, &["branch", "--list", "meowfik/*"]).is_empty());

    std::fs::write(root.join("doc"), "parent advanced\n").unwrap();
    git_fixture(
        &root,
        &["commit", "-am", "Advance the selected ref after review"],
    );
    git_fixture(&root, &["replace", &reviewed, "HEAD"]);
    output(cli().args(["approve", approval["data"]["id"].as_str().unwrap()]));
    let receipt = event("provision", &run, "receipt");
    assert_eq!(receipt["data"]["commit"], reviewed);
    assert_eq!(receipt["data"]["path"], child.to_str().unwrap());
    event("provision", &run, "completed");
    assert_eq!(git_fixture(&child, &["rev-parse", "HEAD"]), reviewed);
    assert_eq!(
        git_fixture(&child, &["branch", "--show-current"]),
        "meowfik/feature"
    );
    assert_eq!(
        std::fs::read_to_string(child.join("doc")).unwrap(),
        "reviewed baseline\n"
    );
    assert!(!child.join("untracked").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("untracked")).unwrap(),
        "parent only\n"
    );
    assert_eq!(send("provision", "provision", text)["run"], run["run"]);
    assert_eq!(
        events("provision")
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["kind"] == "receipt")
            .count(),
        1
    );
    let list = chat(cli().args([
        "chat",
        "--thread",
        "provision",
        "--worker",
        worker_id,
        "/worktree list",
    ]));
    assert!(list.contains(&format!("meowfik/feature · {reviewed}")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parent_run_owns_child_approvals_and_merges_confirmed_edits() {
    use axum::{Json, Router, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let inference = Arc::new(AtomicUsize::new(0));
    let calls = inference.clone();
    let model = Router::new().route("/infer", post(move |Json(body): Json<Value>| {
        let calls = calls.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(body["max_tokens"], 40);
            let tools = body["tools"].as_array().unwrap();
            assert!(tools.iter().any(|t| t["function"]["name"] == "replace"));
            assert!(!tools.iter().any(|t| t["function"]["name"] == "web_fetch"));
            let last = body["messages"].as_array().unwrap().last().unwrap();
            let (delta, finish) = if last["role"] == "tool" {
                assert!(last["content"].as_str().unwrap().contains("Updated doc"));
                (json!({"content":"Reviewed fixture updated"}), "stop")
            } else {
                let task = last["content"].as_str().unwrap();
                let doc = json!({"path":"doc","old":"fixture before",
                    "new":if task == "Try another fix" { "fixture alternative" } else { "fixture after" }});
                let (name, args) = match task {
                    "Fix the fixture" => ("patch", json!({"replacements":[doc,
                        {"path":"side","old":"side before","new":"side after"}]})),
                    "Abandon the edit" | "Try another fix" => ("replace", doc),
                    _ => panic!("unexpected child task"),
                };
                (json!({"tool_calls":[{"index":0,"id":"child-write","function":{
                    "name":name,"arguments":args.to_string()
                }}]}), "tool_calls")
            };
            format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                json!({"choices":[{"delta":delta,"finish_reason":finish}]}),
                json!({"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":12}}))
        }
    }));
    let mock = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/infer", mock.local_addr().unwrap());
    let mock = tokio::spawn(async move { axum::serve(mock, model).await.unwrap() });

    let state = tempfile::tempdir().unwrap();
    let project = tempfile::Builder::new()
        .prefix("delegate-fixture-")
        .tempdir()
        .unwrap();
    let root = project.path().join("primary");
    let under = project.path().join("children");
    let checkout = under.join("task");
    let alternative = under.join("alternative");
    let doc = |first, last| format!("{first}\nkeep one\nkeep two\nkeep three\n{last}\n");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&under).unwrap();
    git_fixture(&root, &["init", "-b", "main"]);
    std::fs::write(root.join("doc"), doc("fixture before", "base tail")).unwrap();
    std::fs::write(root.join("side"), "side before\n").unwrap();
    std::fs::write(root.join(".gitattributes"), "doc merge=meowfik-fixture\n").unwrap();
    git_fixture(&root, &["add", "doc", "side", ".gitattributes"]);
    git_fixture(&root, &["commit", "-m", "Create fixture"]);
    let committed = git_fixture(&root, &["rev-parse", "HEAD"]);
    std::fs::write(root.join("doc"), doc("main work in progress", "base tail")).unwrap();
    std::fs::write(root.join("notes"), "unrelated parent work\n").unwrap();

    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("home"), &url);
    output(
        cli()
            .args(["worktree", "add", "task", "--root"])
            .arg(&root)
            .arg("--under")
            .arg(&under),
    );
    output(
        cli()
            .args(["worktree", "add", "alternative", "--root"])
            .arg(&root)
            .arg("--under")
            .arg(&under),
    );
    let _gateway = launch(cli().args([
        "serve",
        "--port",
        &port.to_string(),
        "--model",
        "fixture",
        "--endpoint",
        &endpoint,
        "--no-api-key",
        "--max-steps",
        "2",
        "--max-output-tokens",
        "40",
        "--daily-output-tokens",
        "100",
        "--web-origin",
        "https://example.org",
    ]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let pair = |name| {
        let token = state.path().join(name);
        let id = output(
            cli()
                .args(["pair", "--role", "worker", "--out"])
                .arg(&token),
        )["device"]
            .as_str()
            .unwrap()
            .to_owned();
        (id, token)
    };
    let (primary, token) = pair("primary.token");
    let _primary = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", token)
            .args(["worker", "--allow-edits", "--root"])
            .arg(&root)
            .arg("--worktree-parent")
            .arg(&under),
    );
    let (worker, token) = pair("child.token");
    let _child = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", token)
            .args(["worker", "--git-inspect", "--allow-edits", "--root"])
            .arg(&checkout)
            .arg("--git-common-dir")
            .arg(root.join(".git")),
    );
    let (unlinked, token) = pair("unlinked.token");
    let _unlinked = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", token)
            .args(["worker", "--root"])
            .arg(&checkout),
    );
    let (alternative_worker, token) = pair("alternative.token");
    let launch_alternative = |checkpoints| {
        let mut command = cli();
        command
            .env("MEOWFIK_TOKEN_FILE", &token)
            .args(["worker", "--git-inspect", "--allow-edits", "--root"])
            .arg(&alternative)
            .arg("--git-common-dir")
            .arg(root.join(".git"));
        if checkpoints {
            command.arg("--checkpoints");
        }
        launch(&mut command)
    };
    let alternative_process = launch_alternative(true);
    wait(|| {
        let workers = output(cli().arg("workers"));
        let workers = workers.as_array().unwrap();
        workers.len() == 4
            && workers
                .iter()
                .any(|w| w["device"] == worker && w["linked_worktree"] == true)
    });

    let begin = |thread: &str, worker_id: &str, task: &str| {
        let result = output(cli().args([
            "chat",
            "--worker",
            &primary,
            "--thread",
            thread,
            "--detach",
            "--id",
            thread,
            &format!("/delegate {worker_id} {task}"),
        ]));
        result["run"].as_str().unwrap().to_owned()
    };
    let inventory = |thread: &str| {
        output(cli().args([
            "chat",
            "--worker",
            &primary,
            "--thread",
            thread,
            "--detach",
            "/delegate list",
        ]))
    };
    let log = |thread: &str| output(cli().args(["log", thread]));
    let event = |thread: &str, run: &str, kind: &str| {
        let mut result = None;
        wait(|| {
            result = log(thread)
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["run"] == run && e["kind"] == kind)
                .cloned();
            result.is_some()
        });
        result.unwrap()["data"].clone()
    };
    let confirm =
        |verb: &str, approval: &Value| output(cli().args([verb, approval["id"].as_str().unwrap()]));
    fn child_address(run: &Value) -> (&str, &str) {
        (
            run["thread"].as_str().unwrap(),
            run["run"].as_str().unwrap(),
        )
    }

    let list = inventory("discover");
    let list = event("discover", list["run"].as_str().unwrap(), "completed");
    let list = list.as_str().unwrap();
    assert!(list.contains(&format!("meowfik/task · ready · reviewed edits · {worker}")));
    assert!(list.contains(&format!(
        "meowfik/alternative · ready · reviewed edits · {alternative_worker}"
    )));
    assert!(!list.contains(&unlinked));
    let ambiguous = begin("ambiguous", "auto", "Fix the fixture");
    assert!(
        event("ambiguous", &ambiguous, "failed")
            .as_str()
            .unwrap()
            .contains("multiple linked workers are ready")
    );

    let changed = begin("changed-checkout", "worktree:task", "Fix the fixture");
    let approval = event("changed-checkout", &changed, "approval");
    assert_eq!(approval["worker"], worker);
    git_fixture(&root, &["worktree", "lock", checkout.to_str().unwrap()]);
    confirm("approve", &approval);
    assert!(
        event("changed-checkout", &changed, "failed")
            .as_str()
            .unwrap()
            .contains("unlocked Meowfik branch")
    );
    let list = inventory("discover-locked");
    let list = event(
        "discover-locked",
        list["run"].as_str().unwrap(),
        "completed",
    );
    let list = list.as_str().unwrap();
    assert!(list.contains(&alternative_worker));
    assert!(!list.contains(&worker));
    git_fixture(&root, &["worktree", "unlock", checkout.to_str().unwrap()]);

    let outside = begin("wrong", &unlinked, "Fix the fixture");
    assert!(
        event("wrong", &outside, "failed")
            .as_str()
            .unwrap()
            .contains("--git-common-dir")
    );
    let declined = begin("declined", &worker, "Fix the fixture");
    let approval = event("declined", &declined, "approval");
    assert_eq!(approval["worker"], worker);
    assert_eq!(approval["path"], checkout.to_str().unwrap());
    assert!(approval["diff"].as_str().unwrap().contains(&committed));
    assert!(
        approval["diff"]
            .as_str()
            .unwrap()
            .contains("80 output tokens")
    );
    confirm("deny", &approval);
    event("declined", &declined, "denied");
    assert_eq!(inference.load(Ordering::SeqCst), 0);

    let cancelled = begin("cancel-parent", &worker, "Abandon the edit");
    confirm("approve", &event("cancel-parent", &cancelled, "approval"));
    let child = event("cancel-parent", &cancelled, "child_started");
    let (thread, run) = child_address(&child);
    let approval = event(thread, run, "approval");
    let list = inventory("discover-busy");
    let list = event("discover-busy", list["run"].as_str().unwrap(), "completed");
    assert!(
        list.as_str()
            .unwrap()
            .contains(&format!("meowfik/task · busy · reviewed edits · {worker}"))
    );
    let automatic = begin("idle-only", "auto", "Fix the fixture");
    let automatic_review = event("idle-only", &automatic, "approval");
    assert_eq!(automatic_review["worker"], alternative_worker);
    confirm("deny", &automatic_review);
    event("idle-only", &automatic, "denied");
    assert_eq!(inference.load(Ordering::SeqCst), 1);
    let blocked = cli()
        .args(["chat", "--thread", "other", "--worker", &unlinked, "/list"])
        .output()
        .unwrap();
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("reserved by a managed child"));
    let queued = output(cli().args([
        "chat",
        "--thread",
        "other",
        "--worker",
        &unlinked,
        "--enqueue",
        "--detach",
        "/list",
    ]));
    let queued = queued["run"].as_str().unwrap();
    event("other", queued, "queued");
    assert!(
        log("other")
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["kind"] != "user")
    );
    output(cli().args(["cancel", &cancelled]));
    event(thread, run, "cancelled");
    event("other", queued, "completed");
    assert!(
        !cli()
            .args(["approve", approval["id"].as_str().unwrap()])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join("doc")).unwrap(),
        doc("fixture before", "base tail")
    );

    let parent = begin("fix-parent", "worktree:task", "Fix the fixture");
    confirm("approve", &event("fix-parent", &parent, "approval"));
    let child = event("fix-parent", &parent, "child_started");
    let (thread, run) = child_address(&child);
    let approval = event(thread, run, "approval");
    assert!(
        log("fix-parent")
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["kind"] != "completed")
    );
    assert!(
        output(cli().arg("threads"))
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["thread"] == thread
                && row["parent_run"] == parent
                && row["state"] == "approval")
    );
    confirm("approve", &approval);
    event(thread, run, "completed");
    let finished = event("fix-parent", &parent, "child_finished");
    assert_eq!(finished["writes"][0]["path"], "doc");
    let answer = event("fix-parent", &parent, "completed");
    assert!(
        answer
            .as_str()
            .unwrap()
            .contains("Reviewed fixture updated")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("doc")).unwrap(),
        doc("main work in progress", "base tail")
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join("doc")).unwrap(),
        doc("fixture after", "base tail")
    );
    assert_eq!(inference.load(Ordering::SeqCst), 3);
    assert_eq!(
        begin("fix-parent", "worktree:task", "Fix the fixture"),
        parent
    );
    assert!(
        !cli()
            .args([
                "chat",
                "--thread",
                thread,
                "--worker",
                &worker,
                "another task"
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    std::fs::write(
        alternative.join("doc"),
        doc("fixture before", "local child tail"),
    )
    .unwrap();
    let alternative_parent = begin("alternative-parent", &alternative_worker, "Try another fix");
    confirm(
        "approve",
        &event("alternative-parent", &alternative_parent, "approval"),
    );
    let second_child = event("alternative-parent", &alternative_parent, "child_started");
    let (second_thread, second_run) = child_address(&second_child);
    confirm("approve", &event(second_thread, second_run, "approval"));
    event("alternative-parent", &alternative_parent, "completed");
    assert_eq!(inference.load(Ordering::SeqCst), 5);
    let integrate = |thread: &str, child: &str| {
        output(cli().args([
            "chat",
            "--worker",
            &primary,
            "--thread",
            thread,
            "--detach",
            &format!("/integrate {child}"),
        ]))["run"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let fails_before_review = |thread, run, reason| {
        let failure = event(thread, run, "failed");
        assert!(failure.as_str().unwrap().contains(reason), "{failure}");
        assert!(log(thread).as_array().unwrap().iter().all(|entry| {
            entry["run"] != run || (entry["kind"] != "approval" && entry["kind"] != "receipt")
        }));
    };
    let wrong_thread = integrate("wrong", run);
    fails_before_review("wrong", &wrong_thread, "original parent thread");
    let conflict = integrate("fix-parent", run);
    fails_before_review("fix-parent", &conflict, "overlapping edits");
    assert_eq!(
        std::fs::read_to_string(root.join("side")).unwrap(),
        "side before\n"
    );
    std::fs::write(
        root.join("doc"),
        doc("fixture before", "preserved primary tail"),
    )
    .unwrap();
    std::fs::write(checkout.join("doc"), "unreviewed child edit\n").unwrap();
    let drifted = integrate("fix-parent", run);
    fails_before_review(
        "fix-parent",
        &drifted,
        "changed since its last confirmed edit",
    );
    std::fs::write(checkout.join("doc"), doc("fixture after", "base tail")).unwrap();

    let stale = integrate("fix-parent", run);
    let approval = event("fix-parent", &stale, "approval");
    assert_eq!(approval["child_run"], run);
    assert_eq!(approval["files"].as_array().unwrap().len(), 2);
    assert_eq!(approval["three_way_files"], json!(["doc"]));
    assert!(approval["diff"].as_str().unwrap().contains("+side after"));
    std::fs::write(
        root.join("doc"),
        doc("fixture before", "changed after review"),
    )
    .unwrap();
    confirm("approve", &approval);
    assert!(
        event("fix-parent", &stale, "failed")
            .as_str()
            .unwrap()
            .contains("doc changed since review")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("doc")).unwrap(),
        doc("fixture before", "changed after review")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("side")).unwrap(),
        "side before\n"
    );
    std::fs::write(
        root.join("doc"),
        doc("fixture before", "preserved primary tail"),
    )
    .unwrap();
    let applied = integrate("fix-parent", run);
    confirm("approve", &event("fix-parent", &applied, "approval"));
    event("fix-parent", &applied, "completed");
    assert_eq!(
        log("fix-parent")
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["run"] == applied && entry["kind"] == "receipt")
            .count(),
        2
    );
    let already = integrate("fix-parent", run);
    assert_eq!(
        event("fix-parent", &already, "completed"),
        "The primary already contains the confirmed child edits."
    );
    std::fs::write(root.join("side"), "side before\n").unwrap();
    let retry = integrate("fix-parent", run);
    let retry_review = event("fix-parent", &retry, "approval");
    assert_eq!(retry_review["files"].as_array().unwrap().len(), 1);
    assert_eq!(retry_review["files"][0]["path"], "side");
    confirm("approve", &retry_review);
    event("fix-parent", &retry, "completed");
    assert_eq!(event("fix-parent", &retry, "receipt")["path"], "side");
    let second_conflict = integrate("alternative-parent", second_run);
    fails_before_review("alternative-parent", &second_conflict, "overlapping edits");
    assert_eq!(
        std::fs::read_to_string(root.join("doc")).unwrap(),
        doc("fixture after", "preserved primary tail")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("side")).unwrap(),
        "side after\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("notes")).unwrap(),
        "unrelated parent work\n"
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join("doc")).unwrap(),
        doc("fixture after", "base tail")
    );
    assert_eq!(
        std::fs::read_to_string(alternative.join("doc")).unwrap(),
        doc("fixture alternative", "local child tail")
    );
    let alternative_online = |checkpoints: bool| {
        output(cli().arg("workers"))
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["device"] == alternative_worker && row["checkpoints"] == checkpoints)
    };
    let alternative_offline = || {
        output(cli().arg("workers"))
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["device"] != alternative_worker)
    };
    drop(alternative_process);
    wait(alternative_offline);
    let no_checkpoints = launch_alternative(false);
    wait(|| alternative_online(false));
    std::fs::write(
        root.join("doc"),
        doc("fixture before", "preserved primary tail"),
    )
    .unwrap();
    let no_base = integrate("alternative-parent", second_run);
    fails_before_review(
        "alternative-parent",
        &no_base,
        "approved base content is unavailable",
    );
    drop(no_checkpoints);
    wait(alternative_offline);
    let _restored = launch_alternative(true);
    wait(|| alternative_online(true));
    let merged = integrate("alternative-parent", second_run);
    let merge_review = event("alternative-parent", &merged, "approval");
    assert!(
        merge_review["diff"]
            .as_str()
            .unwrap()
            .contains("+fixture alternative")
    );
    confirm("approve", &merge_review);
    event("alternative-parent", &merged, "completed");
    assert_eq!(
        std::fs::read_to_string(root.join("doc")).unwrap(),
        doc("fixture alternative", "preserved primary tail")
    );
    assert_eq!(
        std::fs::read_to_string(alternative.join("doc")).unwrap(),
        doc("fixture alternative", "local child tail")
    );
    assert_eq!(git_fixture(&root, &["rev-parse", "HEAD"]), committed);
    let integrate_branch = |thread: &str, child_run: &str, name: &str| {
        output(cli().args([
            "chat",
            "--worker",
            &primary,
            "--thread",
            thread,
            "--detach",
            &format!("/integrate {child_run} --branch {name}"),
        ]))["run"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let branch_exists = |name: &str| {
        !git_fixture(
            &root,
            &["branch", "--list", &format!("meowfik-integrated/{name}")],
        )
        .is_empty()
    };
    let uncommitted = integrate_branch("fix-parent", run, "uncommitted");
    fails_before_review(
        "fix-parent",
        &uncommitted,
        "already contains the child branch commits",
    );

    git_fixture(&checkout, &["add", "doc", "side"]);
    git_fixture(&checkout, &["commit", "-m", "Commit the child fix"]);
    let child_commit = git_fixture(&checkout, &["rev-parse", "HEAD"]);
    let unrelated_child = doc("uncommitted child edit", "base tail");
    std::fs::write(checkout.join("doc"), &unrelated_child).unwrap();
    let wrong_branch_thread = integrate_branch("wrong", run, "unauthorized");
    fails_before_review("wrong", &wrong_branch_thread, "original parent thread");

    let denied = integrate_branch("fix-parent", run, "declined");
    let review = event("fix-parent", &denied, "approval");
    assert_eq!(review["path"], "refs/heads/meowfik-integrated/declined");
    assert_eq!(review["child_run"], run);
    let diff = review["diff"].as_str().unwrap();
    assert!(diff.contains("Commit the child fix") && diff.contains("+side after"));
    assert!(!diff.contains("uncommitted child edit"));
    confirm("deny", &review);
    event("fix-parent", &denied, "denied");
    assert!(!branch_exists("declined"));

    let ff = integrate_branch("fix-parent", run, "fast-forward");
    confirm("approve", &event("fix-parent", &ff, "approval"));
    event("fix-parent", &ff, "completed");
    assert_eq!(event("fix-parent", &ff, "receipt")["commit"], child_commit);
    assert_eq!(
        git_fixture(&root, &["rev-parse", "meowfik-integrated/fast-forward"]),
        child_commit
    );
    assert_eq!(git_fixture(&root, &["rev-parse", "HEAD"]), committed);
    let duplicate = integrate_branch("fix-parent", run, "fast-forward");
    fails_before_review("fix-parent", &duplicate, "integration branch exists");

    let stale = integrate_branch("fix-parent", run, "stale-primary");
    let review = event("fix-parent", &stale, "approval");
    // Both branches touch doc. The worker must merge from committed objects in
    // its scratch repository, whose config excludes the primary's merge driver.
    git_fixture(&root, &["config", "merge.meowfik-fixture.driver", "false"]);
    std::fs::write(
        root.join("doc"),
        doc("fixture before", "committed primary tail"),
    )
    .unwrap();
    git_fixture(&root, &["add", "doc"]);
    git_fixture(&root, &["commit", "-m", "Change the primary tail"]);
    let primary_commit = git_fixture(&root, &["rev-parse", "HEAD"]);
    let unrelated_primary = doc("uncommitted primary edit", "committed primary tail");
    std::fs::write(root.join("doc"), &unrelated_primary).unwrap();
    confirm("approve", &review);
    let failure = event("fix-parent", &stale, "failed");
    assert!(
        failure
            .as_str()
            .unwrap()
            .contains("commit changed since review"),
        "{failure}"
    );
    assert!(!branch_exists("stale-primary"));

    let before_objects = git_fixture(&root, &["count-objects", "-v"]);
    let stale = integrate_branch("fix-parent", run, "stale-child");
    let review = event("fix-parent", &stale, "approval");
    assert_eq!(git_fixture(&root, &["count-objects", "-v"]), before_objects);
    git_fixture(
        &checkout,
        &["commit", "--allow-empty", "-m", "Advance the child tip"],
    );
    let new_child = git_fixture(&checkout, &["rev-parse", "HEAD"]);
    confirm("approve", &review);
    let failure = event("fix-parent", &stale, "failed");
    assert!(
        failure
            .as_str()
            .unwrap()
            .contains("commit changed since review"),
        "{failure}"
    );
    assert!(!branch_exists("stale-child"));

    let divergent = integrate_branch("fix-parent", run, "joined");
    let review = event("fix-parent", &divergent, "approval");
    let diff = review["diff"].as_str().unwrap();
    assert!(diff.contains("Advance the child tip") && diff.contains("+fixture after"));
    assert!(!diff.contains("uncommitted"));
    confirm("approve", &review);
    event("fix-parent", &divergent, "completed");
    let integrated = git_fixture(&root, &["rev-parse", "meowfik-integrated/joined"]);
    assert_eq!(
        event("fix-parent", &divergent, "receipt")["commit"],
        integrated
    );
    assert!(diff.contains(&integrated));
    assert_eq!(
        git_fixture(&root, &["show", "-s", "--format=%P", &integrated]),
        format!("{primary_commit} {new_child}")
    );
    assert_eq!(
        git_fixture(&root, &["show", "meowfik-integrated/joined:doc"]),
        doc("fixture after", "committed primary tail").trim_end()
    );

    git_fixture(&alternative, &["add", "doc"]);
    git_fixture(
        &alternative,
        &["commit", "-m", "Commit the conflicting alternative"],
    );
    let before_conflict = git_fixture(&root, &["count-objects", "-v"]);
    let conflict = integrate_branch("alternative-parent", second_run, "needs-resolution");
    fails_before_review("alternative-parent", &conflict, "commits conflict");
    assert!(!branch_exists("needs-resolution"));
    assert_eq!(
        git_fixture(&root, &["count-objects", "-v"]),
        before_conflict
    );
    assert_eq!(git_fixture(&root, &["rev-parse", "HEAD"]), primary_commit);
    assert_eq!(
        std::fs::read_to_string(root.join("doc")).unwrap(),
        unrelated_primary
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join("doc")).unwrap(),
        unrelated_child
    );
    assert_eq!(
        std::fs::read_to_string(root.join("notes")).unwrap(),
        "unrelated parent work\n"
    );
    assert_eq!(inference.load(Ordering::SeqCst), 5);
    mock.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn github_ci_watch_is_reviewed_private_and_deduplicated_across_restarts() {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode, Uri},
        response::IntoResponse,
        routing::get,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let phase = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let mock = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", mock.local_addr().unwrap());
    let fixture = {
        let phase = phase.clone();
        let calls = calls.clone();
        Router::new().route("/{*path}", get(move |uri: Uri, headers: HeaderMap| {
            let phase = phase.load(Ordering::SeqCst);
            calls.fetch_add(1, Ordering::SeqCst);
            async move {
                assert!(headers.get("authorization").is_none());
                assert_eq!(headers["x-github-api-version"], "2026-03-10");
                let reference = "/repos/fixture/widget/git/ref/heads/feature/ci";
                let sha = if phase < 2 { A } else { B };
                if phase == 3 {
                    assert_eq!(uri.path(), reference);
                    return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "300")]).into_response();
                }
                let body = if uri.path() == reference {
                    json!({"ref":"refs/heads/feature/ci","object":{"type":"commit","sha":sha}})
                } else if uri.path() == format!("/repos/fixture/widget/commits/{sha}/check-runs") {
                    assert_eq!(uri.query(), Some("filter=latest&per_page=100"));
                    let check = |name, conclusion| json!({"head_sha":sha,"name":name,"app":{"slug":"fixture-ci"},"status":"completed","conclusion":conclusion});
                    let mut runs = vec![check("unit tests", if phase < 2 { "failure" } else { "success" }), check("lint", "success")];
                    if phase == 1 { runs.reverse(); }
                    json!({"total_count":2,"check_runs":runs})
                } else {
                    assert_eq!(uri.path(), format!("/repos/fixture/widget/commits/{sha}/status"));
                    json!({"sha":sha,"total_count":1,"statuses":[{"context":"legacy-build","state":if phase < 2 { "pending" } else { "success" }}]})
                };
                Json(body).into_response()
            }
        }))
    };
    let mock = tokio::spawn(async move { axum::serve(mock, fixture).await.unwrap() });
    let state = tempfile::tempdir().unwrap();
    let home = state.path().join("gateway");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&home, &url);
    let start = |enabled| {
        let mut serve = cli();
        serve.args([
            "serve",
            "--port",
            &port,
            "--provider",
            "offline",
            "--run-schedules",
        ]);
        if enabled {
            serve.args(["--github-ci", "--github-ci-api", &endpoint]);
        }
        let process = launch(&mut serve);
        wait(|| cli().arg("threads").output().unwrap().status.success());
        process
    };
    let start_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 30;
    let gateway = start(true);
    let begin = |name: &str| {
        let result = output(cli().args([
            "chat",
            "--thread",
            "shipping",
            "--detach",
            &format!("/schedule ci {name} 5 fixture/widget heads/feature/ci {start_at}"),
        ]));
        let run = result["run"].as_str().unwrap();
        let mut review = None;
        wait(|| {
            review = output(cli().args(["log", "shipping"]))
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["run"] == run && row["kind"] == "approval")
                .cloned();
            review.is_some()
        });
        review.unwrap()["data"]["id"].as_str().unwrap().to_owned()
    };
    let denied = begin("declined");
    output(cli().args(["deny", &denied]));
    let approval = begin("build");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(output(cli().args(["schedule", "list"])), json!([]));
    output(cli().args(["approve", &approval]));
    wait(|| output(cli().args(["schedule", "list"]))[0]["name"] == "build");

    let reviews = || output(cli().args(["schedule", "reviews", "build"]));
    let wait_for = |count, status| {
        wait(|| {
            let records = reviews();
            records.as_array().unwrap().len() == count && records[0]["ci"]["state"] == status
        })
    };
    wait_for(1, "completed");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(reviews()[0]["notifications"], 1);
    let inbox = output(cli().arg("inbox"));
    let summary = inbox[0]["ci_message"].as_str().unwrap();
    assert!(summary.contains("1 failed · 1 pending · 1 passed") && summary.contains(A));
    assert!(inbox[0].get("goal").is_none());
    let notice = inbox[0]["id"].to_string();
    let peer_token = state.path().join("peer.token");
    output(
        cli()
            .args(["pair", "--role", "operator", "--out"])
            .arg(&peer_token),
    );
    let peer = || {
        let mut c = cli();
        c.env("MEOWFIK_TOKEN_FILE", &peer_token);
        c
    };
    assert_eq!(output(peer().arg("inbox")), json!([]));
    assert!(
        !peer()
            .args(["schedule", "reviews", "build"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !peer()
            .args(["inbox", "read", &notice])
            .output()
            .unwrap()
            .status
            .success()
    );
    output(cli().args(["inbox", "read", &notice]));

    let next_due = |last: &Value| {
        let next = last.as_u64().unwrap() + 1;
        rusqlite::Connection::open(home.join("gateway.sqlite3"))
            .unwrap()
            .execute(
                "UPDATE goal_schedules SET next_at=?1 WHERE name='build'",
                [next],
            )
            .unwrap();
    };
    let last = reviews()[0]["occurrence"].clone();
    drop(gateway);
    next_due(&last);
    let offline = start(false);
    assert_eq!(reviews().as_array().unwrap().len(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    drop(offline);

    phase.store(1, Ordering::SeqCst);
    let gateway = start(true);
    wait_for(2, "completed");
    assert_eq!(reviews()[0]["notifications"], 0);
    assert_eq!(output(cli().args(["inbox", "list", "--unread"])), json!([]));
    let last = reviews()[0]["occurrence"].clone();
    drop(gateway);
    next_due(&last);

    phase.store(2, Ordering::SeqCst);
    let gateway = start(true);
    wait_for(3, "completed");
    let inbox = output(cli().args(["inbox", "list", "--unread"]));
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert!(inbox[0]["ci_message"].as_str().unwrap().contains(B));
    assert!(
        inbox[0]["ci_message"]
            .as_str()
            .unwrap()
            .contains("3 passed")
    );
    let last = reviews()[0]["occurrence"].clone();
    drop(gateway);
    next_due(&last);

    phase.store(3, Ordering::SeqCst);
    let gateway = start(true);
    wait_for(4, "failed");
    assert!(
        reviews()[0]["ci"]["output"]
            .as_str()
            .unwrap()
            .contains("rate limited")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 10);
    let last = reviews()[0]["occurrence"].clone();
    drop(gateway);
    next_due(&last);
    let _gateway = start(true);
    // Enrollment wakes the schedule loop. Its due work remains deferred by the persisted cooldown.
    let approval = begin("cooldown");
    output(cli().args(["approve", &approval]));
    wait(|| {
        output(cli().args(["schedule", "list"]))
            .as_array()
            .unwrap()
            .len()
            == 2
    });
    assert_eq!(reviews().as_array().unwrap().len(), 4);
    assert_eq!(calls.load(Ordering::SeqCst), 10);
    mock.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notification_webhooks_are_reviewed_private_retried_explicitly_and_paused_on_restore() {
    use axum::{
        Json, Router,
        body::Bytes,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    let fail_next = Arc::new(AtomicBool::new(false));
    let received: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let mock = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/hook", mock.local_addr().unwrap());
    let alt_endpoint = format!("http://{}/other", mock.local_addr().unwrap());
    let hook_app = {
        let fail_next = fail_next.clone();
        let received = received.clone();
        Router::new().route(
            "/hook",
            post(move |headers: HeaderMap, body: Bytes| {
                let fail_next = fail_next.clone();
                let received = received.clone();
                async move {
                    let delivery_id = headers["x-meowfik-delivery-id"]
                        .to_str()
                        .unwrap()
                        .to_owned();
                    let payload: Value = serde_json::from_slice(&body).unwrap();
                    received.lock().unwrap().push((delivery_id, payload));
                    if fail_next.swap(false, Ordering::SeqCst) {
                        return (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response();
                    }
                    (StatusCode::OK, Json(json!({"ok": true}))).into_response()
                }
            }),
        )
    };
    let mock = tokio::spawn(async move { axum::serve(mock, hook_app).await.unwrap() });
    let state = tempfile::tempdir().unwrap();
    let home = state.path().join("gateway");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&home, &url);
    let start = |hook: &str| {
        let mut serve = cli();
        serve.args([
            "serve",
            "--port",
            &port,
            "--provider",
            "offline",
            "--run-schedules",
            "--notify-webhook-test",
            &format!("alerts={hook}"),
        ]);
        let process = launch(&mut serve);
        wait(|| cli().arg("threads").output().unwrap().status.success());
        process
    };

    let gateway = start(&endpoint);
    let destinations = output(cli().args(["notify", "destinations"]));
    assert_eq!(destinations[0]["name"], "alerts");
    assert_eq!(destinations[0]["signed"], false);
    assert_eq!(destinations[0]["loopback_test"], true);

    let begin_sub = |name: &str, filter: Option<&str>| {
        let text = match filter {
            Some(schedule) => format!("/notify subscribe {name} alerts {schedule}"),
            None => format!("/notify subscribe {name} alerts"),
        };
        let result = output(cli().args(["chat", "--thread", "shipping", "--detach", &text]));
        let run = result["run"].as_str().unwrap().to_owned();
        let mut review = None;
        wait(|| {
            review = output(cli().args(["log", "shipping"]))
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["run"] == run && row["kind"] == "approval")
                .cloned();
            review.is_some()
        });
        review.unwrap()["data"]["id"].as_str().unwrap().to_owned()
    };

    let denied = begin_sub("nope", None);
    output(cli().args(["deny", &denied]));
    assert_eq!(output(cli().args(["notify", "subscriptions"])), json!([]));

    let approved = begin_sub("ops", Some("progress"));
    output(cli().args(["approve", &approved]));
    wait(|| output(cli().args(["notify", "subscriptions"]))[0]["name"] == "ops");

    // Add a due goal and schedule matching the subscription filter.
    assert!(
        cli()
            .args([
                "chat",
                "--thread",
                "shipping",
                r#"/goal add {"objective":"Ship M5 webhook","acceptance":"Verified delivery","checkpoint":{"summary":"Check webhook","due_in_minutes":0}}"#,
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    output(cli().args([
        "schedule",
        "add",
        "progress",
        "--thread",
        "shipping",
        "--every-minutes",
        "5",
        "--starts-at",
        "0",
    ]));

    // Trigger first delivery (HTTP 200).
    wait(|| {
        output(cli().args(["notify", "deliveries", "--state", "delivered"]))
            .as_array()
            .unwrap()
            .len()
            == 1
    });
    let deliveries = output(cli().args(["notify", "deliveries"]));
    let first_id = deliveries[0]["delivery_id"].as_str().unwrap().to_owned();
    {
        let got = received.lock().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, first_id);
        assert_eq!(got[0].1["kind"], "goal_checkpoint");
        assert_eq!(got[0].1["schedule"], "progress");
        assert_eq!(got[0].1["checkpoint"], "Check webhook");
    }

    // Peer operator cannot see subscriptions or deliveries.
    let peer_token = state.path().join("peer.token");
    output(
        cli()
            .args(["pair", "--role", "operator", "--out"])
            .arg(&peer_token),
    );
    let peer = || {
        let mut c = cli();
        c.env("MEOWFIK_TOKEN_FILE", &peer_token);
        c
    };
    assert_eq!(output(peer().args(["notify", "subscriptions"])), json!([]));
    assert_eq!(output(peer().args(["notify", "deliveries"])), json!([]));
    assert!(
        !peer()
            .args(["notify", "pause", "ops"])
            .output()
            .unwrap()
            .status
            .success()
    );

    // Second notice hits HTTP 500 -> recorded as failed, no auto-retry, explicit retry succeeds with same delivery_id.
    fail_next.store(true, Ordering::SeqCst);
    assert!(
        cli()
            .args([
                "chat",
                "--thread",
                "shipping",
                r#"/goal revise 1 1 {"objective":"Ship M5 webhook v2","acceptance":"Verified retry","checkpoint":{"summary":"Check retry","due_in_minutes":0}}"#,
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    let next_due = || {
        let last: u64 = rusqlite::Connection::open(home.join("gateway.sqlite3"))
            .unwrap()
            .query_row(
                "SELECT max(occurrence) FROM schedule_reviews WHERE name='progress'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        rusqlite::Connection::open(home.join("gateway.sqlite3"))
            .unwrap()
            .execute(
                "UPDATE goal_schedules SET next_at=?1 WHERE name='progress'",
                [last + 1],
            )
            .unwrap();
    };
    drop(gateway);
    next_due();
    let gateway = start(&endpoint);
    wait(|| {
        output(cli().args(["notify", "deliveries", "--state", "failed"]))
            .as_array()
            .unwrap()
            .len()
            == 1
    });
    let failed = output(cli().args(["notify", "deliveries", "--state", "failed"]));
    let failed_row_id = failed[0]["id"].to_string();
    let failed_uuid = failed[0]["delivery_id"].as_str().unwrap().to_owned();
    assert!(failed[0]["output"].as_str().unwrap().contains("500"));
    assert!(
        !peer()
            .args(["notify", "retry", &failed_row_id])
            .output()
            .unwrap()
            .status
            .success()
    );

    // Pausing subscription blocks retrying its failed delivery.
    output(cli().args(["notify", "pause", "ops"]));
    assert!(
        !cli()
            .args(["notify", "retry", &failed_row_id])
            .output()
            .unwrap()
            .status
            .success()
    );
    output(cli().args(["notify", "resume", "ops"]));
    output(cli().args(["notify", "retry", &failed_row_id]));
    wait(|| {
        output(cli().args(["notify", "deliveries", "--state", "delivered"]))
            .as_array()
            .unwrap()
            .len()
            == 2
    });
    {
        let got = received.lock().unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[1].0, failed_uuid);
        assert_eq!(got[2].0, failed_uuid);
    }

    // Cannot retry an already delivered item.
    assert!(
        !cli()
            .args(["notify", "retry", &failed_row_id])
            .output()
            .unwrap()
            .status
            .success()
    );

    // Changed destination URL defers pending deliveries without sending to the new URL.
    let backup_path = state.path().join("backup.sqlite3");
    output(cli().args(["backup", "--out"]).arg(&backup_path));
    assert!(
        cli()
            .args([
                "chat",
                "--thread",
                "shipping",
                r#"/goal revise 1 2 {"objective":"Ship M5 webhook v3","acceptance":"Deferred on binding change","checkpoint":{"summary":"Check defer","due_in_minutes":0}}"#,
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    drop(gateway);
    next_due();
    let _alt = start(&alt_endpoint);
    wait(|| {
        output(cli().args(["notify", "deliveries", "--state", "pending"]))
            .as_array()
            .unwrap()
            .len()
            == 1
    });
    assert_eq!(received.lock().unwrap().len(), 3);
    drop(_alt);

    // Backup restore pauses copied subscriptions.
    let restored_home = state.path().join("restored");
    output(
        command(&restored_home, &url)
            .args(["restore", "--from"])
            .arg(&backup_path),
    );
    let restored_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let restored_url = format!("http://127.0.0.1:{restored_port}");
    let mut restored_serve = command(&restored_home, &restored_url);
    restored_serve.args([
        "serve",
        "--port",
        &restored_port,
        "--provider",
        "offline",
        "--run-schedules",
        "--notify-webhook-test",
        &format!("alerts={endpoint}"),
    ]);
    let _restored = launch(&mut restored_serve);
    let rcli = || {
        let mut c = command(&restored_home, &restored_url);
        c.env("MEOWFIK_TOKEN_FILE", home.join("operator.token"));
        c
    };
    wait(|| rcli().arg("threads").output().unwrap().status.success());
    let subs = output(rcli().args(["notify", "subscriptions"]));
    assert_eq!(subs[0]["state"], "paused");
    mock.abort();
}

#[test]
fn export_writes_private_thread_bundle_and_prune_respects_ownership() {
    use std::os::unix::fs::PermissionsExt;
    let state = tempfile::tempdir().unwrap();
    let home = state.path().join("gateway");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&home, &url);
    let _gateway = launch(cli().args(["serve", "--port", &port, "--provider", "offline"]));
    wait(|| cli().arg("threads").output().unwrap().status.success());

    // Remember a thread fact and add a goal owned by the primary operator.
    assert!(
        cli()
            .args(["chat", "--thread", "notes", "/remember exportable fact"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        cli()
            .args([
                "chat",
                "--thread",
                "notes",
                r#"/goal add {"objective":"Keep export","acceptance":"JSON valid"}"#,
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    // Export to a new file and verify 0600 permissions + contents + no-clobber.
    let export_path = state.path().join("notes-export.json");
    output(
        cli()
            .args(["export", "--thread", "notes", "--out"])
            .arg(&export_path),
    );
    let mode = std::fs::metadata(&export_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    let bundle: Value = serde_json::from_slice(&std::fs::read(&export_path).unwrap()).unwrap();
    assert_eq!(bundle["format"], "meowfik-export-v1");
    assert_eq!(bundle["thread"], "notes");
    assert_eq!(bundle["goals"].as_array().unwrap().len(), 1);
    assert!(
        !cli()
            .args(["export", "--thread", "notes", "--out"])
            .arg(&export_path)
            .output()
            .unwrap()
            .status
            .success()
    );
    // Peer operator sees zero goals in its own export.
    let peer_token = state.path().join("peer.token");
    output(
        cli()
            .args(["pair", "--role", "operator", "--out"])
            .arg(&peer_token),
    );
    let peer_export = state.path().join("peer-export.json");
    output(
        cli()
            .env("MEOWFIK_TOKEN_FILE", &peer_token)
            .args(["export", "--thread", "notes", "--out"])
            .arg(&peer_export),
    );
    let peer_bundle: Value = serde_json::from_slice(&std::fs::read(&peer_export).unwrap()).unwrap();
    assert_eq!(peer_bundle["goals"], json!([]));

    // Viewer cannot export or prune.
    let viewer_token = state.path().join("viewer.token");
    output(
        cli()
            .args(["pair", "--role", "viewer", "--out"])
            .arg(&viewer_token),
    );
    let viewer_export = state.path().join("viewer-export.json");
    assert!(
        !cli()
            .env("MEOWFIK_TOKEN_FILE", &viewer_token)
            .args(["export", "--thread", "notes", "--out"])
            .arg(&viewer_export)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !cli()
            .env("MEOWFIK_TOKEN_FILE", &viewer_token)
            .args(["prune", "--older-than-days", "30", "--dry-run"])
            .output()
            .unwrap()
            .status
            .success()
    );

    // Seed one old read inbox notice owned by the primary operator and prune via CLI.
    let owner_id: String = rusqlite::Connection::open(home.join("gateway.sqlite3"))
        .unwrap()
        .query_row(
            "SELECT id FROM devices WHERE role='operator' ORDER BY rowid ASC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    rusqlite::Connection::open(home.join("gateway.sqlite3"))
        .unwrap()
        .execute(
            "INSERT INTO inbox_notices(owner,thread,schedule,ci_message,created_at,read_at)
             VALUES(?1,'notes','old','done',100,100)",
            [&owner_id],
        )
        .unwrap();
    let dry = output(cli().args(["prune", "--older-than-days", "30", "--dry-run"]));
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["inbox_notices"], 1);
    assert_eq!(output(cli().arg("inbox")).as_array().unwrap().len(), 1);
    let real = output(cli().args(["prune", "--older-than-days", "30"]));
    assert_eq!(real["dry_run"], false);
    assert_eq!(real["inbox_notices"], 1);
    assert_eq!(output(cli().arg("inbox")), json!([]));
}

#[test]
fn gateway_sensors_work_without_worker_hide_paths_and_require_approval_in_chat() {
    let state = tempfile::tempdir().unwrap();
    let home = state.path().join("gateway");
    let sensor_file = state.path().join("board_temp");
    std::fs::write(&sensor_file, "51250\n").unwrap();
    let sensor_cfg = state.path().join("sensors.json");
    std::fs::write(
        &sensor_cfg,
        json!({
            "sensors": [
                {
                    "name": "board_temp",
                    "kind": "sysfs_milli",
                    "path": sensor_file,
                    "unit": "C",
                    "min": 0.0,
                    "max": 100.0,
                    "min_interval_secs": 5
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&home, &url);
    let _gateway = launch(cli().args([
        "serve",
        "--port",
        &port,
        "--provider",
        "offline",
        "--sensor-config",
        sensor_cfg.to_str().unwrap(),
    ]));
    wait(|| cli().arg("threads").output().unwrap().status.success());

    // No worker connected (laptop asleep). Catalog hides host filesystem path.
    assert_eq!(output(cli().arg("workers")), json!([]));
    let list = output(cli().args(["sensors", "list"]));
    assert_eq!(list[0]["name"], "board_temp");
    assert!(list[0].get("path").is_none());

    // Viewer can list sensors but cannot read values.
    let viewer_token = state.path().join("viewer.token");
    output(
        cli()
            .args(["pair", "--role", "viewer", "--out"])
            .arg(&viewer_token),
    );
    let viewer_list = output(
        cli()
            .env("MEOWFIK_TOKEN_FILE", &viewer_token)
            .args(["sensors", "list"]),
    );
    assert_eq!(viewer_list[0]["name"], "board_temp");
    assert!(
        !cli()
            .env("MEOWFIK_TOKEN_FILE", &viewer_token)
            .args(["sensors", "read", "board_temp"])
            .output()
            .unwrap()
            .status
            .success()
    );

    // Operator reads value directly and hits rate limit on immediate repeat.
    let reading = output(cli().args(["sensors", "read", "board_temp"]));
    assert_eq!(reading["value"], json!(51.25));
    assert_eq!(reading["unit"], "C");
    assert!(
        !cli()
            .args(["sensors", "read", "board_temp"])
            .output()
            .unwrap()
            .status
            .success()
    );

    // Chat turn `/sensor board_temp` requires explicit approval before reading.
    let detached = output(cli().args([
        "chat",
        "--thread",
        "board",
        "--detach",
        "/sensor board_temp",
    ]));
    let run = detached["run"].as_str().unwrap().to_owned();
    let mut approval_id = None;
    wait(|| {
        approval_id = output(cli().args(["log", "board"]))
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["run"] == run && row["kind"] == "approval")
            .and_then(|row| row["data"]["id"].as_str().map(str::to_owned));
        approval_id.is_some()
    });
    output(cli().args(["deny", approval_id.as_deref().unwrap()]));
}

#[test]
fn attachments_support_large_upload_verify_sha256_and_isolate_owners() {
    use std::os::unix::fs::PermissionsExt;
    let state = tempfile::tempdir().unwrap();
    let home = state.path().join("gateway");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&home, &url);
    let _gateway = launch(cli().args(["serve", "--port", &port, "--provider", "offline"]));
    wait(|| cli().arg("threads").output().unwrap().status.success());

    // Payload > 64 KiB proves the upload route's scoped 2 MiB body limit works.
    let src = state.path().join("payload.bin");
    let payload: Vec<u8> = (0..100_000).map(|i| (i % 251) as u8).collect();
    std::fs::write(&src, &payload).unwrap();

    let uploaded = output(
        cli()
            .args([
                "attachments",
                "upload",
                "--thread",
                "files",
                "--media-type",
                "application/octet-stream",
                "--file",
            ])
            .arg(&src),
    );
    let id = uploaded["id"].as_str().unwrap().to_owned();
    assert_eq!(uploaded["size_bytes"], payload.len() as u64);

    let list = output(cli().args(["attachments", "list", "--thread", "files"]));
    assert_eq!(list.as_array().unwrap().len(), 1);

    let out_file = state.path().join("copy.bin");
    output(
        cli()
            .args(["attachments", "get", &id, "--out"])
            .arg(&out_file),
    );
    assert_eq!(std::fs::read(&out_file).unwrap(), payload);
    assert_eq!(
        std::fs::metadata(&out_file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // Refuses to overwrite existing destination.
    assert!(
        !cli()
            .args(["attachments", "get", &id, "--out"])
            .arg(&out_file)
            .output()
            .unwrap()
            .status
            .success()
    );

    // Peer operator and viewer cannot list, read, or delete.
    let peer_token = state.path().join("peer.token");
    output(
        cli()
            .args(["pair", "--role", "operator", "--out"])
            .arg(&peer_token),
    );
    let peer = || {
        let mut c = cli();
        c.env("MEOWFIK_TOKEN_FILE", &peer_token);
        c
    };
    assert_eq!(
        output(peer().args(["attachments", "list", "--thread", "files"])),
        json!([])
    );
    assert!(
        !peer()
            .args(["attachments", "get", &id, "--out"])
            .arg(state.path().join("peer.bin"))
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !peer()
            .args(["attachments", "delete", &id])
            .output()
            .unwrap()
            .status
            .success()
    );

    output(cli().args(["attachments", "delete", &id]));
    assert_eq!(
        output(cli().args(["attachments", "list", "--thread", "files"])),
        json!([])
    );
}

#[test]
fn mcp_serve_exposes_only_read_only_gateway_tools_for_viewer() {
    use std::io::Write;
    let state = tempfile::tempdir().unwrap();
    let home = state.path().join("gateway");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&home, &url);
    let _gateway = launch(cli().args(["serve", "--port", &port, "--provider", "offline"]));
    wait(|| cli().arg("threads").output().unwrap().status.success());

    let viewer_token = state.path().join("viewer.token");
    output(
        cli()
            .args(["pair", "--role", "viewer", "--out"])
            .arg(&viewer_token),
    );
    let mut mcp = cli()
        .env("MEOWFIK_TOKEN_FILE", &viewer_token)
        .arg("mcp-serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let requests = [
        json!({"jsonrpc":"2.0","id":10,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":null,"method":"initialize"}),
        json!({"jsonrpc":"1.0","id":11,"method":"initialize"}),
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"meowfik_threads","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"meowfik_sensors","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"approve","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":6,"method":"admin/revoke"}),
    ];
    for req in requests {
        writeln!(stdin, "{req}").unwrap();
    }
    drop(stdin);
    let out = mcp.wait_with_output().unwrap();
    assert!(out.status.success());
    let mut replies: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 9);
    assert_eq!(replies[0]["error"]["code"], -32002);
    assert_eq!(replies[1]["error"]["code"], -32600);
    assert_eq!(replies[2]["error"]["code"], -32600);
    replies.drain(..3);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    let tools: Vec<&str> = replies[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tools,
        vec![
            "meowfik_threads",
            "meowfik_thread_events",
            "meowfik_goals",
            "meowfik_sensors"
        ]
    );
    assert_eq!(replies[2]["result"]["isError"], false);
    assert_eq!(replies[3]["result"]["isError"], false);
    assert_eq!(replies[4]["result"]["isError"], true);
    assert_eq!(replies[5]["error"]["code"], -32601);
}

#[test]
fn named_checks_select_exact_recipes_for_terminal_and_scheduled_runs() {
    let state = tempfile::Builder::new()
        .prefix("meowfik-named-checks-")
        .tempdir()
        .unwrap();
    let root = state.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let config = state.path().join("checks.json");
    std::fs::write(
        &config,
        json!({"default":"unit","checks":[
            {"name":"unit","argv":["/usr/bin/printf","unit fixture"]},
            {"name":"lint","argv":["/usr/bin/printf","lint fixture"]}
        ]})
        .to_string(),
    )
    .unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("home"), &url);
    let _gateway = launch(cli().args([
        "serve",
        "--provider",
        "offline",
        "--run-schedules",
        "--port",
        &port.to_string(),
    ]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let token = state.path().join("worker.token");
    let pair = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let worker = pair["device"].as_str().unwrap();
    let connect = || {
        Process(
            cli()
                .env("MEOWFIK_TOKEN_FILE", &token)
                .args(["worker", "--root"])
                .arg(&root)
                .arg("--check-config")
                .arg(&config)
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    };
    let online = || {
        output(cli().arg("workers"))
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["device"] == worker && w["check_catalog"] == true)
    };
    let mut peer = connect();
    wait(|| peer.0.try_wait().unwrap().is_some() || online());
    if peer.0.try_wait().unwrap().is_some() {
        let mut error = String::new();
        std::io::Read::read_to_string(&mut peer.0.stderr.take().unwrap(), &mut error).unwrap();
        assert!(error.contains("Bubblewrap"), "{error}");
        return;
    }
    let list = chat(cli().args([
        "chat",
        "--thread",
        "named-checks",
        "--worker",
        worker,
        "/check list",
    ]));
    assert!(list.contains("unit (default)") && list.contains("lint"));
    assert!(!list.contains("/usr/bin/printf"));
    assert!(
        !cli()
            .args(["chat", "--worker", worker, "/check unknown"])
            .output()
            .unwrap()
            .status
            .success()
    );
    for (command, expected, unexpected) in [
        ("/check", "unit fixture", "lint fixture"),
        ("/check lint", "lint fixture", "unit fixture"),
        (
            "/schedule check nightly-lint 60 --using lint",
            "lint fixture",
            "unit fixture",
        ),
    ] {
        let run = output(cli().args([
            "chat",
            "--thread",
            "named-checks",
            "--worker",
            worker,
            "--detach",
            command,
        ]));
        let run = run["run"].as_str().unwrap();
        let events = || output(cli().args(["log", "named-checks"]));
        let mut review = Value::Null;
        wait(|| {
            review = events()
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["run"] == run && entry["kind"] == "approval")
                .map(|entry| entry["data"].clone())
                .unwrap_or(Value::Null);
            !review.is_null()
        });
        let diff = review["diff"].as_str().unwrap();
        assert!(diff.contains(expected) && !diff.contains(unexpected));
        assert!(
            !events()
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["run"] == run && entry["kind"] == "receipt")
        );
        output(cli().args(["approve", review["id"].as_str().unwrap()]));
        wait(|| {
            events()
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["run"] == run && entry["kind"] == "completed")
        });
        if command.starts_with("/schedule") {
            wait(|| {
                output(cli().args(["schedule", "reviews", "nightly-lint"]))
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| {
                        entry["check"]["output"].as_str().is_some_and(|text| {
                            text.contains(expected) && !text.contains(unexpected)
                        })
                    })
            });
        } else {
            assert!(
                events()
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["run"] == run
                        && entry["kind"] == "completed"
                        && entry["data"].as_str().unwrap().contains(expected))
            );
        }
    }
    let listed = output(cli().args(["schedule", "list"]));
    assert_eq!(listed[0]["check_name"], "lint");
    let reviews = || output(cli().args(["schedule", "reviews", "nightly-lint"]));
    let first_tick = reviews()[0]["occurrence"].as_u64().unwrap();
    drop(peer);
    wait(|| !online());
    std::fs::write(&config, r#"["/usr/bin/printf","new default fixture"]"#).unwrap();
    let _peer = connect();
    wait(online);
    output(cli().args(["schedule", "pause", "nightly-lint"]));
    let db = rusqlite::Connection::open(state.path().join("home/gateway.sqlite3")).unwrap();
    db.busy_timeout(Duration::from_secs(3)).unwrap();
    db.execute(
        "UPDATE goal_schedules SET next_at=?1 WHERE name='nightly-lint'",
        [first_tick + 1],
    )
    .unwrap();
    wait(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            > first_tick
    });
    output(cli().args(["schedule", "resume", "nightly-lint"]));
    wait(|| reviews()[0]["check"]["state"] == "paused");
    assert!(
        !reviews()[0]["check"]["output"]
            .as_str()
            .unwrap()
            .contains("new default fixture")
    );
    assert_eq!(
        output(cli().args(["schedule", "list"]))[0]["state"],
        "paused"
    );
    assert_eq!(output(cli().arg("usage"))["requests"], 0);
}

#[test]
fn scheduled_registered_checks_pin_review_and_never_replay_interrupted_occurrences() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let fixture = tempfile::Builder::new()
        .prefix("meowfik-scheduled-check-")
        .tempdir()
        .unwrap();
    let root = fixture.path().join("workspace");
    let home = fixture.path().join("state");
    let check = fixture.path().join("check.json");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("status.txt"), "scheduled fixture result\n").unwrap();
    std::fs::write(&check, r#"["/usr/bin/cat","status.txt"]"#).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}");
    let cli = || command(&home, &base);
    let serve = || {
        launch(cli().args([
            "serve",
            "--provider",
            "offline",
            "--run-schedules",
            "--port",
            &port.to_string(),
        ]))
    };
    let gateway = serve();
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let token = fixture.path().join("worker.token");
    let worker = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let worker = worker["device"].as_str().unwrap();
    let connect = || {
        Process(
            cli()
                .env("MEOWFIK_TOKEN_FILE", &token)
                .args(["worker", "--root"])
                .arg(&root)
                .arg("--check-config")
                .arg(&check)
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    };
    let online = || {
        output(cli().arg("workers"))
            .as_array()
            .unwrap()
            .iter()
            .any(|record| record["device"] == worker && record["check"] == true)
    };
    let mut peer = connect();
    wait(|| peer.0.try_wait().unwrap().is_some() || online());
    if peer.0.try_wait().unwrap().is_some() {
        let mut error = String::new();
        std::io::Read::read_to_string(&mut peer.0.stderr.take().unwrap(), &mut error).unwrap();
        assert!(error.contains("Bubblewrap"), "{error}");
        eprintln!("Scheduled check test requires Bubblewrap: {error}");
        return;
    }
    let unix = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    let request = |id: &str, text: &str| {
        output(cli().args([
            "chat", "--thread", "checks", "--worker", worker, "--id", id, "--detach", text,
        ]))["run"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let event = |run: &str, kind: &str| {
        let mut data = None;
        wait(|| {
            data = output(cli().args(["log", "checks"]))
                .as_array()
                .unwrap()
                .iter()
                .find(|event| event["run"] == run && event["kind"] == kind)
                .map(|event| event["data"].clone());
            data.is_some()
        });
        data.unwrap()
    };
    let reviews = |name: &str| output(cli().args(["schedule", "reviews", name]));
    let start = unix() - 125;
    let text = format!("/schedule check status 1 {start}");
    let enrollment = request("enroll-status", &text);
    let approval = event(&enrollment, "approval");
    assert_eq!(approval["worker"], worker);
    assert!(approval["diff"].as_str().unwrap().contains("/usr/bin/cat"));
    assert!(approval["diff"].as_str().unwrap().contains("every 1 min"));
    assert_eq!(output(cli().args(["schedule", "list"])), json!([]));
    output(cli().args(["approve", approval["id"].as_str().unwrap()]));
    assert_eq!(event(&enrollment, "receipt")["operation"], approval["id"]);
    event(&enrollment, "completed");
    assert_eq!(request("enroll-status", &text), enrollment);
    wait(|| reviews("status")[0]["check"]["state"] == "completed");
    let completed = reviews("status");
    assert_eq!(completed.as_array().unwrap().len(), 1);
    assert_eq!(completed[0]["coalesced"], 2);
    assert!(
        completed[0]["check"]["output"]
            .as_str()
            .unwrap()
            .contains("scheduled fixture result")
    );
    assert_eq!(
        output(cli().args(["schedule", "list"]))[0]["check_worker"],
        worker
    );
    let other = fixture.path().join("other.token");
    output(
        cli()
            .args(["pair", "--role", "operator", "--out"])
            .arg(&other),
    );
    let private = cli()
        .env("MEOWFIK_TOKEN_FILE", &other)
        .args(["schedule", "reviews", "status"])
        .output()
        .unwrap();
    assert!(!private.status.success());
    assert!(!String::from_utf8_lossy(&private.stdout).contains("scheduled fixture result"));

    drop(peer);
    wait(|| !online());
    std::fs::write(&check, r#"["/usr/bin/sleep","5"]"#).unwrap();
    let peer = connect();
    wait(online);
    // Move one occurrence due in the disposable database without waiting a minute.
    let db = rusqlite::Connection::open(home.join("gateway.sqlite3")).unwrap();
    db.busy_timeout(Duration::from_secs(3)).unwrap();
    db.execute(
        "UPDATE goal_schedules SET next_at=?1 WHERE name='status'",
        [unix() - 2],
    )
    .unwrap();
    let slow = request("enroll-slow", "/schedule check slow 1");
    output(cli().args(["approve", event(&slow, "approval")["id"].as_str().unwrap()]));
    event(&slow, "completed");
    wait(|| reviews("status")[0]["check"]["state"] == "paused");
    assert!(
        reviews("status")[0]["check"]["output"]
            .as_str()
            .unwrap()
            .contains("registered command changed")
    );
    wait(|| reviews("slow")[0]["check"]["state"] == "running");
    let interrupted = reviews("slow")[0]["check"]["operation"].clone();
    drop(db);
    drop(gateway);
    drop(peer);
    let previous = rusqlite::Connection::open(home.join("gateway.sqlite3")).unwrap();
    previous
        .execute_batch(
            "ALTER TABLE scheduled_check_bindings DROP COLUMN check_name; PRAGMA user_version=16;",
        )
        .unwrap();
    drop(previous);
    let _restarted = serve();
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let after = reviews("slow");
    assert_eq!(after.as_array().unwrap().len(), 1);
    assert_eq!(after[0]["check"]["operation"], interrupted);
    assert_eq!(after[0]["check"]["state"], "interrupted");
    let _peer = connect();
    wait(online);
    assert_eq!(reviews("slow"), after);
    assert_eq!(output(cli().arg("usage"))["requests"], 0);

    let snapshot = fixture.path().join("gateway.backup");
    output(cli().args(["backup", "--out"]).arg(&snapshot));
    let restored = fixture.path().join("restored");
    output(
        command(&restored, &base)
            .args(["restore", "--from"])
            .arg(snapshot),
    );
    let copy = rusqlite::Connection::open(restored.join("gateway.sqlite3")).unwrap();
    let status: String = copy
        .query_row(
            "SELECT state FROM goal_schedules WHERE name='slow'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "paused");
    output(cli().args(["revoke", worker]));
    assert_eq!(output(cli().args(["schedule", "list"])), json!([]));
    assert_eq!(reviews("slow"), after);
}

#[test]
fn scheduled_goal_review_delivers_once_to_its_owner_and_pauses_on_restore() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state, &url);
    let serve = |enabled: bool| {
        let mut c = cli();
        c.args([
            "serve",
            "--provider",
            "offline",
            "--port",
            &port.to_string(),
        ]);
        if enabled {
            c.arg("--run-schedules");
        }
        launch(&mut c)
    };
    let ready = || cli().arg("model-status").output().unwrap().status.success();
    let gateway = serve(false);
    wait(ready);
    let token = temp.path().join("peer.token");
    let peer = || {
        let mut c = cli();
        c.env("MEOWFIK_TOKEN_FILE", &token);
        c
    };
    let _ = output(
        cli()
            .args(["pair", "--role", "operator", "--out"])
            .arg(&token),
    );
    let viewer = temp.path().join("viewer.token");
    let _ = output(
        cli()
            .args(["pair", "--role", "viewer", "--out"])
            .arg(&viewer),
    );
    assert!(
        !cli()
            .env("MEOWFIK_TOKEN_FILE", &viewer)
            .arg("inbox")
            .output()
            .unwrap()
            .status
            .success()
    );
    chat(cli().args(["chat","--thread","shipping",r#"/goal add {"objective":"Publish package","acceptance":"Build verified","checkpoint":{"summary":"Inspect latest check","due_in_minutes":0}}"#]));
    chat(peer().args(["chat","--thread","shipping",r#"/goal add {"objective":"Other operator's goal","acceptance":"Owner reviewed","checkpoint":{"summary":"Peer-only checkpoint","due_in_minutes":0}}"#]));
    let add = || {
        output(cli().args([
            "schedule",
            "add",
            "daily-check",
            "--thread",
            "shipping",
            "--every-minutes",
            "1440",
            "--starts-at",
            "0",
        ]))
    };
    assert_eq!(add(), add());
    assert_eq!(
        output(cli().arg("model-status"))["schedules_enabled"],
        false
    );
    assert_eq!(output(cli().arg("inbox")), json!([]));
    assert_eq!(output(peer().args(["schedule", "list"])), json!([]));
    assert!(
        !peer()
            .args(["schedule", "pause", "daily-check"])
            .output()
            .unwrap()
            .status
            .success()
    );
    drop(gateway);

    let gateway = serve(true);
    wait(ready);
    wait(|| output(cli().arg("inbox")).as_array().unwrap().len() == 1);
    let inbox = output(cli().arg("inbox"));
    assert_eq!(inbox[0]["goal"], 1);
    assert_eq!(inbox[0]["thread"], "shipping");
    assert_eq!(inbox[0]["checkpoint"], "Inspect latest check");
    assert_eq!(output(peer().arg("inbox")), json!([]));
    let review = output(cli().args(["schedule", "reviews", "daily-check"]));
    assert_eq!(review.as_array().unwrap().len(), 1);
    assert!(review[0]["coalesced"].as_u64().unwrap() > 1);
    assert_eq!(review[0]["notifications"], 1);
    assert_eq!(output(cli().arg("usage"))["requests"], 0);
    assert!(
        !peer()
            .args(["inbox", "read", "1"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let read = output(cli().args(["inbox", "read", "1"]));
    assert_eq!(output(cli().args(["inbox", "read", "1"])), read);
    assert_eq!(output(cli().args(["inbox", "list", "--unread"])), json!([]));
    assert_eq!(
        output(cli().args(["inbox", "list", "--after", "1"])),
        json!([])
    );

    let snapshot = temp.path().join("scheduled.sqlite3");
    output(cli().args(["backup", "--out"]).arg(&snapshot));
    drop(gateway);
    let _restarted = serve(true);
    wait(ready);
    assert_eq!(
        output(cli().args(["schedule", "reviews", "daily-check"])),
        review
    );
    assert_eq!(output(cli().arg("inbox"))[0]["read_at"], read["read_at"]);
    drop(_restarted);

    let restored = temp.path().join("restored");
    let restore = || command(&restored, &url);
    output(restore().args(["restore", "--from"]).arg(&snapshot));
    let _restored = launch(restore().args([
        "serve",
        "--provider",
        "offline",
        "--run-schedules",
        "--port",
        &port.to_string(),
    ]));
    let restored_cli = || {
        let mut c = restore();
        c.env("MEOWFIK_TOKEN_FILE", state.join("operator.token"));
        c
    };
    wait(|| {
        restored_cli()
            .arg("model-status")
            .output()
            .unwrap()
            .status
            .success()
    });
    assert_eq!(
        output(restored_cli().args(["schedule", "list"]))[0]["state"],
        "paused"
    );
    assert_eq!(
        output(restored_cli().args(["schedule", "reviews", "daily-check"])),
        review
    );
    assert_eq!(
        output(restored_cli().arg("inbox"))[0]["read_at"],
        read["read_at"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forks_pin_completed_context_without_moving_source_approvals() {
    use axum::{Json, Router, routing::post};
    let provider = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/infer", provider.local_addr().unwrap());
    let (capture, mut requests) = tokio::sync::mpsc::channel::<Value>(8);
    let mock = Router::new().route("/infer", post(move |Json(body): Json<Value>| {
        let capture = capture.clone();
        async move {
            capture.send(body).await.unwrap();
            "data: {\"choices\":[{\"delta\":{\"content\":\"Fork fixture answer\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
        }
    }));
    let fixture = tokio::spawn(async move { axum::serve(provider, mock).await.unwrap() });
    let state = tempfile::tempdir().unwrap();
    let project = tempfile::Builder::new()
        .prefix("fork-workspace")
        .tempdir()
        .unwrap();
    let different = tempfile::Builder::new()
        .prefix("fork-other")
        .tempdir()
        .unwrap();
    let draft = project.path().join("note.txt");
    std::fs::write(&draft, "original line").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("home"), &url);
    let serve = || {
        launch(cli().args([
            "serve",
            "--port",
            &port.to_string(),
            "--endpoint",
            &endpoint,
            "--model",
            "fork-fixture",
            "--no-api-key",
        ]))
    };
    let ready = || cli().arg("threads").output().unwrap().status.success();
    let gateway = serve();
    wait(ready);
    let token = state.path().join("worker.token");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let id = grant["device"].as_str().unwrap();
    let worker = |root: &Path| {
        launch(
            cli()
                .env("MEOWFIK_TOKEN_FILE", &token)
                .args(["worker", "--root"])
                .arg(root)
                .arg("--allow-edits"),
        )
    };
    let connected = || output(cli().arg("workers")).to_string().contains(id);
    let project_worker = worker(project.path());
    wait(connected);
    let prompt =
        |thread, text| chat(cli().args(["chat", "--thread", thread, "--worker", id, text]));
    let log = |thread| output(cli().args(["log", thread]));
    let start_fork = |target| output(cli().args(["fork", "parent", target, "--worker", id]));
    let completed = || {
        log("parent")
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "completed")
            .map(|e| e["run"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    prompt("parent", "first portable exchange");
    requests.try_recv().unwrap();
    prompt("parent", "second portable exchange");
    requests.try_recv().unwrap();
    let source_runs = completed();
    prompt("parent", "/remember inventory parent-only fact");
    let edit = output(cli().args([
        "chat",
        "--thread",
        "parent",
        "--worker",
        id,
        "--detach",
        r#"/replace {"path":"note.txt","old":"original line","new":"reviewed line"}"#,
    ]));
    wait(|| {
        log("parent")
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "approval")
    });
    let event = log("parent");
    let approval = event
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "approval")
        .unwrap()["data"]["id"]
        .as_str()
        .unwrap();
    assert!(
        !cli()
            .args([
                "fork",
                "parent",
                "pending",
                "--worker",
                id,
                "--at",
                edit["run"].as_str().unwrap()
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    let viewer = state.path().join("viewer.token");
    output(
        cli()
            .args(["pair", "--role", "viewer", "--out"])
            .arg(&viewer),
    );
    assert!(
        !cli()
            .env("MEOWFIK_TOKEN_FILE", viewer)
            .args(["fork", "parent", "viewer-branch", "--worker", id])
            .output()
            .unwrap()
            .status
            .success()
    );

    let latest = start_fork("branch");
    assert_eq!(latest["basis"], source_runs[1]);
    assert_eq!(latest["turns"], 2);
    let marker = log("branch");
    assert_eq!(marker.as_array().unwrap().len(), 1);
    assert_eq!(marker[0]["kind"], "forked");
    assert_eq!(marker[0]["data"], latest);
    let earlier = output(cli().args([
        "fork",
        "parent",
        "older",
        "--worker",
        id,
        "--at",
        &source_runs[0],
    ]));
    assert_eq!(earlier["basis"], source_runs[0]);
    assert_eq!(earlier["turns"], 1);
    assert!(
        !cli()
            .args(["chat", "--thread", "branch", "I have no worker"])
            .output()
            .unwrap()
            .status
            .success()
    );
    prompt("branch", "inventory first branch prompt");
    let body = requests.try_recv().unwrap().to_string();
    assert!(body.contains("first portable exchange") && body.contains("second portable exchange"));
    assert!(!body.contains("parent-only fact") && !body.contains("original line"));
    prompt("older", "continue from earlier");
    let earlier_body = requests.try_recv().unwrap().to_string();
    assert!(
        earlier_body.contains("first portable exchange")
            && !earlier_body.contains("second portable exchange")
    );
    assert_eq!(std::fs::read_to_string(&draft).unwrap(), "original line");
    let active = output(cli().arg("threads"));
    assert!(
        active
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["thread"] == "parent"
                && t["state"] == "approval"
                && t["approval"] == approval)
    );
    output(cli().args(["approve", approval]));
    wait(|| {
        std::fs::read_to_string(&draft).unwrap() == "reviewed line"
            && log("parent")
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["run"] == edit["run"] && e["kind"] == "completed")
    });
    prompt("parent", "new source exchange after the fork");
    requests.try_recv().unwrap();
    assert_eq!(start_fork("branch"), latest);
    drop(project_worker);
    drop(gateway);

    let _gateway = serve();
    wait(ready);
    let wrong_worker = worker(different.path());
    wait(connected);
    assert!(
        !cli()
            .args([
                "chat",
                "--thread",
                "branch",
                "--worker",
                id,
                "wrong workspace"
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    drop(wrong_worker);
    wait(|| !connected());
    let _matching_worker = worker(project.path());
    wait(connected);
    prompt("branch", "continue my branch after restart");
    let resumed = requests.try_recv().unwrap().to_string();
    assert!(
        resumed.contains("inventory first branch prompt")
            && resumed.contains("second portable exchange")
    );
    assert!(
        !resumed.contains("new source exchange after the fork")
            && !resumed.contains("continue from earlier")
    );
    fixture.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_context_and_fact_edits_follow_the_registered_workspace() {
    use axum::{Json, Router, extract::Path as RoutePath, routing::post};
    let provider = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", provider.local_addr().unwrap());
    let (capture, mut requests) = tokio::sync::mpsc::channel::<(String, Value)>(8);
    let mock = Router::new().route("/{route}", post(move |RoutePath(route): RoutePath<String>, Json(body): Json<Value>| {
        let capture = capture.clone();
        async move {
            capture.send((route, body)).await.unwrap();
            "data: {\"choices\":[{\"delta\":{\"content\":\"Fixture reply\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
        }
    }));
    let fixture = tokio::spawn(async move { axum::serve(provider, mock).await.unwrap() });
    let state = tempfile::tempdir().unwrap();
    let alpha = tempfile::Builder::new().prefix("alpha").tempdir().unwrap();
    let beta = tempfile::Builder::new().prefix("beta").tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("home"), &url);
    let serve = |model: &str, context: &str| {
        launch(cli().args([
            "serve",
            "--port",
            &port.to_string(),
            "--endpoint",
            &format!("{endpoint}/{model}"),
            "--model",
            model,
            "--no-api-key",
            "--context-bytes",
            context,
        ]))
    };
    let ready = || cli().arg("threads").output().unwrap().status.success();
    let gateway = serve("first-model", "131072");
    wait(ready);
    let token = state.path().join("worker.token");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let id = grant["device"].as_str().unwrap();
    let worker = |root: &Path| {
        launch(
            cli()
                .env("MEOWFIK_TOKEN_FILE", &token)
                .args(["worker", "--root"])
                .arg(root),
        )
    };
    let connected = || output(cli().arg("workers")).to_string().contains(id);
    let alpha_worker = worker(alpha.path());
    wait(connected);

    chat(cli().args(["chat", "/remember inventory public-language-rust"]));
    chat(cli().args([
        "chat",
        "--thread",
        "other",
        "/remember inventory other-thread-decoy",
    ]));
    chat(cli().args([
        "chat",
        "--worker",
        id,
        "/remember inventory alpha-secret-marker",
    ]));
    let older = format!("oldest alpha transcript {}", "history ".repeat(1200));
    chat(cli().args(["chat", "--worker", id, &older]));
    assert_eq!(requests.try_recv().unwrap().0, "first-model");
    chat(cli().args(["chat", "--worker", id, "inventory first alpha transcript"]));
    let (_, first) = requests.try_recv().unwrap();
    let first = first.to_string();
    assert!(first.contains("alpha-secret-marker") && first.contains("public-language-rust"));
    assert!(!first.contains("other-thread-decoy"));
    for args in [
        vec!["chat", "/remember-workspace target-platform x86_64"],
        vec![
            "chat",
            "--worker",
            id,
            "/remember-workspace invalid.key x86_64",
        ],
    ] {
        assert!(!cli().args(args).output().unwrap().status.success());
    }
    let saved = chat(cli().args([
        "chat",
        "--worker",
        id,
        "/remember-workspace target-platform x86_64",
    ]));
    assert!(saved.contains("preference #4"), "{saved}");
    let correction = output(cli().args([
        "chat",
        "--thread",
        "alpha-preferences",
        "--worker",
        id,
        "--detach",
        "/correct 4 1 ARM64",
    ]));
    let correction_run = correction["run"].as_str().unwrap();
    wait(|| {
        output(cli().args(["log", "alpha-preferences"]))
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["run"] == correction_run && event["kind"] == "completed")
    });
    assert!(
        !cli()
            .args([
                "chat",
                "--worker",
                id,
                "/remember-workspace target-platform RISC-V"
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !cli()
            .args(["chat", "--worker", id, "/correct 4 1 stale-preference"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(requests.try_recv().is_err());
    drop(alpha_worker);
    drop(gateway);

    let _gateway = serve("resume-model", "8192");
    wait(ready);
    let beta_worker = worker(beta.path());
    wait(connected);
    chat(cli().args([
        "chat",
        "--worker",
        id,
        "/remember inventory beta-secret-marker",
    ]));
    chat(cli().args(["chat", "--worker", id, "inventory first beta transcript"]));
    let (route, second) = requests.try_recv().unwrap();
    assert_eq!(route, "resume-model");
    assert_eq!(second["model"], "resume-model");
    let second = second.to_string();
    assert!(!second.contains("alpha-secret-marker") && !second.contains("first alpha transcript"));
    assert!(second.contains("beta-secret-marker") && second.contains("public-language-rust"));
    let facts = chat(cli().args(["chat", "--worker", id, "/memory"]));
    assert!(facts.contains("beta-secret-marker") && !facts.contains("alpha-secret-marker"));
    for edit in ["/correct 3 1 corrupt another project", "/forget 3"] {
        assert!(
            !cli()
                .args(["chat", "--worker", id, edit])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    for edit in ["/correct 4 2 corrupt assigned platform", "/forget 4"] {
        assert!(
            !cli()
                .args([
                    "chat",
                    "--thread",
                    "alpha-preferences",
                    "--worker",
                    id,
                    edit
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    let beta_no_alpha = chat(cli().args(["chat", "--worker", id, "/recall target platform"]));
    assert!(!beta_no_alpha.contains("ARM64"));
    chat(cli().args([
        "chat",
        "--worker",
        id,
        "/remember-workspace target-platform RISC-V",
    ]));
    chat(cli().args([
        "chat",
        "--thread",
        "beta-release",
        "--worker",
        id,
        "Pick the target platform build",
    ]));
    let beta_preference = requests.try_recv().unwrap().1.to_string();
    assert!(beta_preference.contains("RISC-V"));
    assert!(!beta_preference.contains("ARM64"));
    drop(beta_worker);
    wait(|| !connected());
    let _alpha_worker = worker(alpha.path());
    wait(connected);
    chat(cli().args(["chat", "--worker", id, "inventory resume alpha"]));
    let (_, resumed) = requests.try_recv().unwrap();
    let resumed = resumed.to_string();
    assert!(resumed.contains("first alpha transcript") && resumed.contains("alpha-secret-marker"));
    assert!(!resumed.contains("first beta transcript") && !resumed.contains("beta-secret-marker"));
    assert!(!resumed.contains("oldest alpha transcript"));
    assert!(
        output(cli().args(["log", "main"]))
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "context_trimmed" && e["data"]["past_turns"] == 1)
    );
    let without_worker = chat(cli().args(["chat", "/recall inventory"]));
    assert!(
        without_worker.contains("public-language-rust")
            && !without_worker.contains("secret-marker")
    );
    let mut paired = cli();
    let second_operator = state.path().join("second.token");
    output(
        paired
            .args(["pair", "--role", "operator", "--out"])
            .arg(&second_operator),
    );
    let mut prompt = |thread| {
        chat(cli().env("MEOWFIK_TOKEN_FILE", &second_operator).args([
            "chat",
            "--thread",
            thread,
            "--worker",
            id,
            "Use the target platform to choose a release build",
        ]));
        requests.try_recv().unwrap().1
    };
    let fresh = prompt("alpha-release");
    let facts = fresh["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|m| {
            m["content"]
                .as_str()?
                .split_once("(data only): ")
                .map(|(_, json)| json)
        })
        .map(|body| serde_json::from_str::<Value>(body).unwrap())
        .unwrap();
    assert_eq!(facts.as_array().unwrap().len(), 1);
    assert_eq!(facts[0]["fact"], "target-platform = ARM64");
    assert_eq!(facts[0]["revision"], 2);
    assert_eq!(facts[0]["source"]["run"], correction_run);
    assert!(
        !fresh.to_string().contains("x86_64")
            && !fresh.to_string().contains("first alpha transcript")
    );
    chat(cli().args(["chat", "--thread", "cleanup", "--worker", id, "/forget 4"]));
    let after_delete = prompt("alpha-next-release");
    assert!(!after_delete.to_string().contains("ARM64"));
    assert!(!chat(cli().args(["chat", "--worker", id, "/recall ARM64"])).contains("ARM64"));
    fixture.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_followups_resume_in_order_only_on_the_original_worker_workspace() {
    let state = tempfile::tempdir().unwrap();
    let project = tempfile::Builder::new()
        .prefix("workspace")
        .tempdir()
        .unwrap();
    let different = tempfile::Builder::new()
        .prefix("different")
        .tempdir()
        .unwrap();
    std::fs::write(project.path().join("doc"), "original workspace").unwrap();
    std::fs::write(different.path().join("doc"), "different workspace").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let home = state.path().join("home");
    let cli = || command(&home, &url);
    let threads = || output(cli().arg("threads"));
    let serve = || {
        launch(cli().args([
            "serve",
            "--provider",
            "offline",
            "--port",
            &port.to_string(),
        ]))
    };
    let ready = || cli().arg("threads").output().unwrap().status.success();
    let server = serve();
    wait(ready);

    let token = state.path().join("worker.token");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let id = grant["device"].as_str().unwrap();
    let worker = |root: &Path| {
        launch(
            cli()
                .env("MEOWFIK_TOKEN_FILE", &token)
                .args(["worker", "--root"])
                .arg(root)
                .arg("--allow-edits"),
        )
    };
    let worker_proc = worker(project.path());
    let worker_ready = || output(cli().arg("workers")).to_string().contains(id);
    wait(worker_ready);
    let current = output(cli().args([
        "chat",
        "--detach",
        "--worker",
        id,
        r#"/replace {"path":"doc","old":"original workspace","new":"changed"}"#,
    ]));
    wait(|| threads()[0]["state"] == "approval");
    let approval = threads()[0]["approval"].as_str().unwrap().to_owned();
    let enqueue = |request: &str, text: &str| {
        output(cli().args([
            "chat",
            "--detach",
            "--enqueue",
            "--worker",
            id,
            "--id",
            request,
            text,
        ]))
    };
    let first = enqueue("queued-first", "/read doc");
    let second = enqueue("queued-second", "/remember follow-up completed");
    let cancelled = enqueue("queued-cancel", "/remember cancelled item executed");
    output(cli().args(["cancel", cancelled["run"].as_str().unwrap()]));
    let peer = state.path().join("peer.token");
    let grant = output(
        cli()
            .args(["pair", "--role", "operator", "--out"])
            .arg(&peer),
    );
    let revoked = output(cli().env("MEOWFIK_TOKEN_FILE", &peer).args([
        "chat",
        "--detach",
        "--enqueue",
        "--worker",
        id,
        "/remember revoked item executed",
    ]));
    output(cli().args(["revoke", grant["device"].as_str().unwrap()]));
    assert_eq!(threads()[0]["run"], current["run"]);
    assert_eq!(threads()[0]["approval"], approval);
    assert_eq!(threads()[0]["queued"], 2);
    assert_eq!(enqueue("queued-first", "/read doc"), first);
    let snapshot = state.path().join("snapshot.sqlite3");
    output(cli().args(["backup", "--out"]).arg(&snapshot));
    rusqlite::Connection::open(&snapshot)
        .unwrap()
        .execute_batch("DROP TABLE thread_inference; DROP TABLE child_runs; DROP INDEX inference_by_run; DROP INDEX runs_by_workspace; PRAGMA user_version=12;")
        .unwrap();

    drop(worker_proc);
    drop(server);
    let restarted = serve();
    wait(ready);
    assert_eq!(threads()[0]["state"], "queued");
    assert_eq!(threads()[0]["run"], first["run"]);
    assert!(
        !cli()
            .args(["approve", &approval])
            .output()
            .unwrap()
            .status
            .success()
    );
    let wrong_worker = worker(different.path());
    wait(worker_ready);
    sleep(Duration::from_millis(800));
    assert_eq!(threads()[0]["queued"], 2);
    assert!(
        !cli()
            .args(["chat", "--detach", "/help"])
            .output()
            .unwrap()
            .status
            .success()
    );
    drop(wrong_worker);
    drop(restarted);
    let fixture = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture_url = format!(
        "http://{}/v1/chat/completions",
        fixture.local_addr().unwrap()
    );
    let changed_route = launch(
        cli()
            .env("MEOWFIK_MODEL", "other-route")
            .env("MEOWFIK_API_KEY", "fixture")
            .env("MEOWFIK_ENDPOINT", fixture_url)
            .args(["serve", "--port", &port.to_string()]),
    );
    wait(ready);
    let matching_worker = worker(project.path());
    wait(worker_ready);
    sleep(Duration::from_millis(650));
    assert_eq!(threads()[0]["queued"], 2);
    drop(matching_worker);
    drop(changed_route);
    let restarted = serve();
    wait(ready);
    let matching_worker = worker(project.path());
    wait(|| threads()[0]["run"] == second["run"] && threads()[0]["state"] == "completed");

    let auth = std::fs::read_to_string(home.join("operator.token")).unwrap();
    let journal: Vec<Value> = reqwest::Client::new()
        .get(format!("{url}/v1/threads/main/events"))
        .bearer_auth(auth.trim())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let seq = |run: &Value, kind: &str| {
        journal
            .iter()
            .find(|e| e["run"] == run["run"] && e["kind"] == kind)
            .unwrap()["seq"]
            .as_u64()
            .unwrap()
    };
    assert!(seq(&current, "failed") < seq(&first, "user"));
    assert!(seq(&first, "completed") < seq(&second, "user"));
    assert!(journal.iter().any(|e| e["run"] == first["run"]
        && e["kind"] == "completed"
        && e["data"] == "original workspace"));
    for item in [&cancelled, &revoked] {
        assert_eq!(
            journal
                .iter()
                .filter(|e| e["run"] == item["run"])
                .map(|e| e["kind"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["queued", "cancelled"]
        );
    }
    assert_eq!(
        std::fs::read_to_string(project.path().join("doc")).unwrap(),
        "original workspace"
    );
    drop(matching_worker);
    drop(restarted);
    let restored_home = state.path().join("restored");
    let restored = || command(&restored_home, &url);
    output(restored().args(["restore", "--from"]).arg(&snapshot));
    let _restored_server = launch(restored().args([
        "serve",
        "--provider",
        "offline",
        "--port",
        &port.to_string(),
    ]));
    let restored_cli = || {
        let mut cmd = restored();
        cmd.env("MEOWFIK_TOKEN_FILE", home.join("operator.token"));
        cmd
    };
    wait(|| {
        restored_cli()
            .arg("threads")
            .output()
            .unwrap()
            .status
            .success()
    });
    assert_eq!(output(restored_cli().arg("threads"))[0]["queued"], 0);
    let restored_journal = output(restored_cli().args(["log", "main"]));
    for item in [&first, &second] {
        assert!(
            restored_journal
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["run"] == item["run"]
                    && e["kind"] == "cancelled"
                    && e["data"]["reason"] == "restored from backup; submit again to run")
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_retires_only_the_matching_approval_and_leaves_dispatched_work_alone() {
    use futures_util::{SinkExt, StreamExt};
    use sha2::{Digest, Sha256};
    use tokio_tungstenite::{
        MaybeTlsStream, WebSocketStream, connect_async,
        tungstenite::{Message, client::IntoClientRequest},
    };
    type Wire = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
    async fn receive(wire: &mut Wire) -> Value {
        loop {
            match tokio::time::timeout(Duration::from_secs(7), wire.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
            {
                Message::Text(text) => return serde_json::from_str(&text).unwrap(),
                Message::Ping(_) => wire.flush().await.unwrap(),
                frame => panic!("unexpected worker frame: {frame:?}"),
            }
        }
    }
    async fn reply(wire: &mut Wire, job: &Value, value: &str) {
        wire.send(Message::Text(
            json!({"id":job["id"],"result":{"Ok":value}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    }
    let state = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("state"), &url);
    let _server = launch(cli().args([
        "serve",
        "--provider",
        "offline",
        "--port",
        &port.to_string(),
    ]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let token = state.path().join("worker.token");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let worker = grant["device"].as_str().unwrap();
    let peer_token = state.path().join("peer.token");
    output(
        cli()
            .args(["pair", "--role", "operator", "--out"])
            .arg(&peer_token),
    );
    let peer = || {
        let mut peer = cli();
        peer.env("MEOWFIK_TOKEN_FILE", &peer_token);
        peer
    };
    let bearer = std::fs::read_to_string(token).unwrap();
    let connect = |scope: String| {
        let bearer = bearer.clone();
        async move {
            let mut request = format!(
                "ws://127.0.0.1:{port}/v1/worker?edits=true&receipts=true&workspace={scope}"
            )
            .into_client_request()
            .unwrap();
            request.headers_mut().insert(
                "Authorization",
                format!("Bearer {}", bearer.trim()).parse().unwrap(),
            );
            connect_async(request).await.unwrap().0
        }
    };
    let original_scope = "a".repeat(64);
    let other_scope = "b".repeat(64);
    let ready = |scope: &str| {
        wait(|| {
            output(cli().arg("workers"))
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["workspace"] == scope)
        })
    };
    let mut wire = connect(original_scope.clone()).await;
    ready(&original_scope);
    let replace = |new: &str| format!(r#"/replace {{"path":"doc","old":"before","new":"{new}"}}"#);
    let initial = output(cli().args([
        "chat",
        "--thread",
        "work",
        "--worker",
        worker,
        "--detach",
        &replace("old-proposal"),
    ]));
    let old = initial["run"].as_str().unwrap();
    let read = receive(&mut wire).await;
    assert_eq!(read["op"]["op"], "read");
    reply(&mut wire, &read, "before").await;
    let log = || output(cli().args(["log", "work"]));
    let approval = |run: &str| {
        let mut approval = None;
        wait(|| {
            approval = log()
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["run"] == run && e["kind"] == "approval")
                .and_then(|e| e["data"]["id"].as_str())
                .map(str::to_owned);
            approval.is_some()
        });
        approval.unwrap()
    };
    let obsolete = approval(old);
    let submit = |thread: &str, target: &str, id: &str, text: &str| {
        let mut c = peer();
        c.args([
            "chat", "--thread", thread, "--worker", worker, "--steer", target, "--id", id,
            "--detach", text,
        ]);
        c
    };
    let rejected = submit("other", old, "wrong-scope", &replace("other-thread"))
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("does not match this thread"));
    drop(wire);
    wait(|| output(cli().arg("workers")).as_array().unwrap().is_empty());
    let changed = connect(other_scope.clone()).await;
    ready(&other_scope);
    let rejected = submit("work", old, "wrong-workspace", &replace("other-workspace"))
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("worker workspace"));
    assert!(
        !log()
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["run"] == old && e["kind"] == "cancelled")
    );
    drop(changed);
    wait(|| output(cli().arg("workers")).as_array().unwrap().is_empty());
    let mut wire = connect(original_scope.clone()).await;
    ready(&original_scope);

    let replacement = replace("new-proposal");
    let corrected = output(&mut submit("work", old, "replace-active", &replacement));
    let current = corrected["run"].as_str().unwrap();
    assert_ne!(current, old);
    assert_eq!(
        output(&mut submit("work", old, "replace-active", &replacement)),
        corrected
    );
    assert!(
        !cli()
            .args(["approve", &obsolete])
            .output()
            .unwrap()
            .status
            .success()
    );
    let read = receive(&mut wire).await;
    assert_eq!(read["op"]["op"], "read");
    reply(&mut wire, &read, "before").await;
    let approval = approval(current);
    output(cli().args(["approve", &approval]));
    let dispatched = receive(&mut wire).await;
    assert_eq!(dispatched["id"], approval);
    assert_eq!(dispatched["op"]["contents"], "new-proposal");
    let rejected = submit("work", current, "executing", &replace("wrong"))
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("approved operation to finish"));
    let sha = format!("{:x}", Sha256::digest(b"new-proposal"));
    reply(&mut wire, &dispatched, &sha).await;
    wait(|| {
        log()
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["run"] == current && e["kind"] == "completed")
    });
    let journal = log();
    let events = journal.as_array().unwrap();
    let cancellation = events
        .iter()
        .find(|e| e["run"] == old && e["kind"] == "cancelled")
        .unwrap();
    assert_eq!(cancellation["data"]["replacement"], current);
    assert_eq!(cancellation["seq"], corrected["after"]);
    assert_eq!(events.iter().filter(|e| e["kind"] == "receipt").count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_stops_the_old_inference_stream_before_publishing_any_more_text() {
    use axum::{Json, Router, body::Body, routing::post};
    use futures_util::StreamExt;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    struct StopFlag(Arc<AtomicBool>);
    impl Drop for StopFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let old_closed = Arc::new(AtomicBool::new(false));
    let stream_flag = old_closed.clone();
    let service = Router::new().route("/infer",post(move |Json(body):Json<Value>| {
        let flag = stream_flag.clone();
        async move {
            let prompt = body["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap();
            if prompt == "Obsolete request" {
                let guard = StopFlag(flag);
                let delta = futures_util::stream::once(async { Ok::<_,std::convert::Infallible>("data: {\"choices\":[{\"delta\":{\"content\":\"Old fragment\"}}]}\n\n") });
                let pending = futures_util::stream::once(async move {
                    let _guard = guard;
                    std::future::pending::<Result<&str,std::convert::Infallible>>().await
                });
                Body::from_stream(delta.chain(pending))
            } else {
                assert_eq!(prompt,"Corrected request");
                assert!(!body.to_string().contains("Old fragment"));
                Body::from("data: {\"choices\":[{\"delta\":{\"content\":\"Replacement answer\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/infer", listener.local_addr().unwrap());
    let fixture = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    let state = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("state"), &url);
    let _server = launch(cli().args([
        "serve",
        "--port",
        &port.to_string(),
        "--endpoint",
        &endpoint,
        "--model",
        "fixture",
        "--no-api-key",
    ]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let obsolete = output(cli().args(["chat", "--detach", "Obsolete request"]));
    let run = obsolete["run"].as_str().unwrap();
    let events = || output(cli().args(["log", "main"]));
    wait(|| {
        events()
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "delta" && event["data"] == "Old fragment")
    });
    assert!(
        chat(cli().args(["chat", "--steer", run, "Corrected request"]))
            .contains("Replacement answer")
    );
    wait(|| old_closed.load(Ordering::SeqCst));
    let actual = events();
    let mut old_events = actual
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["run"] == run);
    assert_eq!(old_events.next_back().unwrap()["kind"], "cancelled");
    assert!(!old_events.any(|event| event["kind"] == "completed"));
    fixture.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browser_reviews_input_hands_off_control_and_never_replays_a_lost_click() {
    use axum::{Json, Router, routing::post};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use futures_util::{SinkExt, StreamExt};
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;
    use tokio_tungstenite::{
        MaybeTlsStream, WebSocketStream, connect_async,
        tungstenite::{Message, client::IntoClientRequest},
    };

    type Wire = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
    async fn receive(socket: &mut Wire) -> Value {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(7), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match frame {
                Message::Text(text) => return serde_json::from_str(&text).unwrap(),
                Message::Ping(_) => socket.flush().await.unwrap(),
                frame => panic!("unexpected worker frame: {frame:?}"),
            }
        }
    }
    async fn reply(socket: &mut Wire, job: &Value, value: String) {
        socket
            .send(Message::Text(
                json!({"id":job["id"],"result":{"Ok":value}})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
    }

    let session = "f5188337-ca7f-4d73-aa0e-1a8a02344da6";
    let source = "https://example.org/release";
    let snapshot = "a".repeat(64);
    let request = |epoch| json!({"session":session,"epoch":epoch,"action":{"snapshot":snapshot,"button":"Show Linux","heading":"Linux downloads"}});
    let model_input = request(1).to_string();
    let search_input = json!({"session":session,"epoch":4,"action":{
        "snapshot":"c".repeat(64),"field":"Filter builds","value":"aarch64","heading":"aarch64 results"
    }});
    let filter_template = search_input.clone();
    let fake = Router::new().route("/model", post(move |Json(body): Json<Value>| {
        let model_input = model_input.clone();
        let mut search_arguments = filter_template.clone();
        async move {
            let tools = body["tools"].as_array().unwrap();
            if tools.iter().any(|t| t["function"]["name"] == "browser_search_fill") {
                if let Some(tool) = body["messages"].as_array().unwrap().last().filter(|m| m["role"] == "tool") {
                    assert!(tool["content"].as_str().unwrap().contains("Search input and results verified"));
                    return format!("data: {}\n\ndata: [DONE]\n\n",json!({"choices":[{"delta":{"content":"Verified aarch64 results"},"finish_reason":"stop"}]}));
                }
                let facts = body["messages"].as_array().unwrap().iter()
                    .filter_map(|message| message["content"].as_str())
                    .find_map(|text| text.split_once("(data only): "))
                    .map(|(_, data)| serde_json::from_str::<Value>(data).unwrap()).unwrap();
                let preference = facts.as_array().unwrap().iter()
                    .find(|fact| fact["key"] == "target-platform").unwrap();
                assert_eq!(preference["revision"], 2);
                assert_eq!(preference["source"]["thread"], "platform-intake");
                let platform = preference["fact"].as_str().unwrap().strip_prefix("target-platform = ").unwrap();
                search_arguments["action"]["value"] = json!(platform);
                search_arguments["action"]["heading"] = json!(format!("{platform} results"));
                return format!("data: {}\n\ndata: [DONE]\n\n",json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"fixture-fill","function":{"name":"browser_search_fill","arguments":search_arguments.to_string()}}]},"finish_reason":"tool_calls"}]}));
            }
            let click = tools.iter().find(|t| t["function"]["name"] == "browser_click").unwrap();
            assert!(click["function"]["parameters"]["properties"]["action"]["properties"].get("row").is_none());
            assert!(tools.iter().any(|t| t["function"]["name"] == "browser_follow_link"));
            format!("data: {}\n\ndata: [DONE]\n\n",json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"fixture-click","function":{"name":"browser_click","arguments":model_input}}]},"finish_reason":"tool_calls"}]}))
        }
    }));
    let model = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", model.local_addr().unwrap());
    let model = tokio::spawn(async move { axum::serve(model, fake).await.unwrap() });
    let state = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("state"), &url);
    let _server = launch(cli().args([
        "serve",
        "--port",
        &port.to_string(),
        "--endpoint",
        &endpoint,
        "--model",
        "fixture",
        "--no-api-key",
    ]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let token = state.path().join("worker.token");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let worker = grant["device"].as_str().unwrap().to_owned();
    let operator_token = state.path().join("operator.token");
    let operator = output(
        cli()
            .args(["pair", "--role", "operator", "--out"])
            .arg(&operator_token),
    );
    let bearer = std::fs::read_to_string(token).unwrap();
    let workspace = "f".repeat(64);
    let connect = |updated| {
        let bearer = &bearer;
        let workspace = &workspace;
        let capabilities = if updated {
            "&browser_row_click=true&browser_search_fill=true"
        } else {
            ""
        };
        async move {
            let mut request = format!(
                "ws://127.0.0.1:{port}/v1/worker?edits=false&workspace={workspace}&public_browser=true&browser_sessions=true&browser_links=true&browser_frames=true&browser_scroll=true{capabilities}"
            )
            .into_client_request()
            .unwrap();
            request.headers_mut().insert(
                "Authorization",
                format!("Bearer {}", bearer.trim()).parse().unwrap(),
            );
            connect_async(request).await.unwrap().0
        }
    };
    let mut wire = connect(false).await;
    wait(|| {
        output(cli().arg("workers"))
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["device"] == worker && w["browser_sessions"] == true)
    });
    let report = |controller: &str, epoch, outcome, text: &str| {
        json!({
            "session":session,"source":source,"controller":controller,"epoch":epoch,
            "observation":{"snapshot":snapshot,"text":text,"outcome":outcome,"resources":1}
        })
    };

    let first = output(cli().args([
        "chat",
        "--thread",
        "work",
        "--worker",
        &worker,
        "--detach",
        &format!("/browser open {source}"),
    ]));
    let job = receive(&mut wire).await;
    assert_eq!(job["op"]["op"], "navigateinspect");
    reply(&mut wire, &job, source.into()).await;
    let approval = |run: &str| {
        let mut approval = None;
        wait(|| {
            approval = output(cli().args(["log", "work"]))
                .as_array()
                .unwrap()
                .iter()
                .find(|event| event["run"] == run && event["kind"] == "approval")
                .and_then(|event| event["data"]["id"].as_str())
                .map(str::to_owned);
            approval.is_some()
        });
        approval.unwrap()
    };
    let finished = |run: &str, kind: &str| {
        wait(|| {
            output(cli().args(["log", "work"]))
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["run"] == run && event["kind"] == kind)
        });
    };
    let run = first["run"].as_str().unwrap();
    output(cli().args(["approve", &approval(run)]));
    let opened = receive(&mut wire).await;
    assert_eq!(opened["op"]["op"], "browseropen");
    reply(
        &mut wire,
        &opened,
        report("agent", 1, "snapshot", "Show Linux").to_string(),
    )
    .await;
    finished(run, "completed");

    let viewer_path = state.path().join("viewer.token");
    output(
        cli()
            .args(["pair", "--role", "viewer", "--out"])
            .arg(&viewer_path),
    );
    let viewer_key = std::fs::read_to_string(&viewer_path).unwrap();
    let denied = reqwest::Client::new()
        .post(format!("{url}/v1/browser/{worker}/control"))
        .bearer_auth(viewer_key.trim())
        .json(&json!({"thread":"work","session":session,"action":"frame"}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), reqwest::StatusCode::FORBIDDEN);
    let denied_scroll = reqwest::Client::new()
        .post(format!("{url}/v1/browser/{worker}/scroll"))
        .bearer_auth(viewer_key.trim())
        .json(&json!({"thread":"work","session":session,"epoch":1,"sequence":1,"direction":"down"}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied_scroll.status(), reqwest::StatusCode::FORBIDDEN);
    // The fake worker's 16×16 blue JPEG exercises the operator transport and file export.
    let jpeg = concat!(
        "/9j/4AAQSkZJRgABAgAAAQABAAD//gAPTGF2YzYzLjEuMTAyAP/bAEMACAQEBAQEBQUFBQUF",
        "BgYGBgYGBgYGBgYGBgcHBwgICAcHBwYGBwcICAgICQkJCAgICAkJCgoKDAwLCw4ODhERFP/EAEwAAQEAAAAAAAAAAAAAAAAAAAAH",
        "AQEBAAAAAAAAAAAAAAAAAAAFBxABAAAAAAAAAAAAAAAAAAAAABEBAAAAAAAAAAAAAAAAAAAAAP/AABEIABAAEAMBIgACEQADEQD/2gAMAwEAAhEDEQA/AI4Av4p//9k="
    );
    let jpeg_bytes = STANDARD.decode(jpeg).unwrap();
    let digest = format!("{:x}", Sha256::digest(&jpeg_bytes));
    let export = state.path().join("viewport.jpg");
    let mut capture = cli();
    capture
        .args([
            "browser", "frame", session, "--thread", "work", "--worker", &worker, "--out",
        ])
        .arg(&export);
    let capture = tokio::task::spawn_blocking(move || output(&mut capture));
    let frame = receive(&mut wire).await;
    assert_eq!(frame["op"]["session"], session);
    assert_eq!(frame["op"]["thread"], "work");
    assert_eq!(frame["op"]["command"]["action"], "frame");
    reply(&mut wire, &frame, json!({"session":session,"source":source,"controller":"agent","epoch":1,
        "captured_at":1,"sequence":1,"sha256":digest,"capture":{"width":16,"height":16,"jpeg":jpeg}}).to_string()).await;
    let saved = capture.await.unwrap();
    assert_eq!(saved["sha256"], digest);
    assert_eq!(std::fs::read(&export).unwrap(), jpeg_bytes);
    assert_eq!(
        std::fs::metadata(&export).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        !output(cli().args(["log", "work"]))
            .to_string()
            .contains(jpeg)
    );

    let agent = output(cli().args([
        "chat",
        "--thread",
        "work",
        "--worker",
        &worker,
        "--detach",
        "Find a download",
    ]));
    let run = agent["run"].as_str().unwrap();
    let preflight = receive(&mut wire).await;
    assert_eq!(preflight["op"]["command"]["method"], "check_click");
    assert_eq!(preflight["op"]["command"]["agent"], true);
    reply(
        &mut wire,
        &preflight,
        report("agent", 1, "snapshot", "Show Linux").to_string(),
    )
    .await;
    let stale = approval(run);
    let mut takeover = cli();
    takeover.env("MEOWFIK_TOKEN_FILE", &operator_token).args([
        "browser", "take", session, "--thread", "work", "--worker", &worker,
    ]);
    let takeover = tokio::task::spawn_blocking(move || output(&mut takeover));
    let taken = receive(&mut wire).await;
    assert_eq!(taken["op"]["command"]["action"], "take");
    assert_eq!(taken["op"]["device"], operator["device"]);
    reply(
        &mut wire,
        &taken,
        report("operator", 2, "snapshot", "Show Linux").to_string(),
    )
    .await;
    assert_eq!(takeover.await.unwrap()["epoch"], 2);
    finished(run, "cancelled");
    let mut scroll = cli();
    scroll.env("MEOWFIK_TOKEN_FILE", &operator_token).args([
        "browser",
        "scroll",
        session,
        "--thread",
        "work",
        "--worker",
        &worker,
        "--epoch",
        "2",
        "--sequence",
        "3",
        "--direction",
        "down",
    ]);
    let scroll = tokio::task::spawn_blocking(move || output(&mut scroll));
    let scrolled = receive(&mut wire).await;
    assert_eq!(scrolled["op"]["session"], session);
    assert_eq!(scrolled["op"]["device"], operator["device"]);
    assert_eq!(scrolled["op"]["thread"], "work");
    assert_eq!(
        scrolled["op"]["command"],
        json!({"method":"scroll","epoch":2,"sequence":3,"direction":"down"})
    );
    reply(
        &mut wire,
        &scrolled,
        json!({"session":session,"epoch":2,"sequence":3,
        "movement":{"outcome":"unchanged","before":0,"after":0},"viewport":null})
        .to_string(),
    )
    .await;
    assert_eq!(scroll.await.unwrap()["movement"]["outcome"], "unchanged");
    assert!(
        !cli()
            .args(["approve", &stale])
            .output()
            .unwrap()
            .status
            .success()
    );

    let input = format!("/browser click {}", request(2));
    let submit = |id: &str, input: &str| {
        output(cli().env("MEOWFIK_TOKEN_FILE", &operator_token).args([
            "chat", "--thread", "work", "--worker", &worker, "--id", id, "--detach", input,
        ]))
    };
    let mut fill = json!({"session":session,"epoch":2,"action":{
        "snapshot":snapshot,"field":"Filter builds","value":"ARM64","heading":"ARM64 results"
    }});
    let unavailable = submit("unsupported-fill", &format!("/browser fill {fill}"));
    finished(unavailable["run"].as_str().unwrap(), "failed");
    let mut scoped = request(2);
    scoped["action"]["row"] = json!("ARM64");
    let unsupported = submit("unsupported-row", &format!("/browser click {scoped}"));
    let run = unsupported["run"].as_str().unwrap();
    finished(run, "failed");
    assert!(
        output(cli().args(["log", "work"]))
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["run"] == run
                && event["kind"] == "failed"
                && event["data"]
                    .as_str()
                    .unwrap()
                    .contains("update the selected worker"))
    );
    let click = submit("operator-click", &input);
    let run = click["run"].as_str().unwrap();
    let check = receive(&mut wire).await;
    assert_eq!(check["op"]["command"]["method"], "check_click");
    assert_eq!(check["op"]["command"]["agent"], false);
    assert!(check["op"]["command"]["action"].get("row").is_none());
    reply(
        &mut wire,
        &check,
        report("operator", 2, "snapshot", "Show Linux").to_string(),
    )
    .await;
    let approved = approval(run);
    output(cli().args(["approve", &approved]));
    let action = receive(&mut wire).await;
    assert_eq!(action["id"], approved);
    assert_eq!(action["op"]["command"]["method"], "click");
    reply(
        &mut wire,
        &action,
        report("operator", 2, "verified", "Linux downloads").to_string(),
    )
    .await;
    finished(run, "completed");
    assert_eq!(submit("operator-click", &input)["run"], run);
    let events = output(cli().args(["log", "work"]));
    assert_eq!(
        events
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "receipt" && e["data"]["operation"] == approved)
            .count(),
        1
    );
    assert!(
        output(cli().args(["log", "work"]))
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["run"] == agent["run"] && e["kind"] == "cancelled")
    );

    let destination = "https://example.org/arm64";
    let link = json!({"session":session,"epoch":2,"action":{
        "snapshot":snapshot,"link":"ARM64 downloads","url":destination
    }});
    let link_command = format!("/browser follow {link}");
    let follow = submit("follow-arm64", &link_command);
    let run = follow["run"].as_str().unwrap();
    let check = receive(&mut wire).await;
    assert_eq!(check["op"]["command"]["method"], "check_link");
    assert_eq!(check["op"]["command"]["action"]["url"], destination);
    reply(
        &mut wire,
        &check,
        report("operator", 2, "verified", "ARM64 downloads").to_string(),
    )
    .await;
    let reviewed = approval(run);
    let journal = output(cli().args(["log", "work"]));
    let event = journal
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["data"]["id"] == reviewed)
        .unwrap();
    assert_eq!(event["data"]["path"], destination);
    assert!(event["data"]["diff"].as_str().unwrap().contains(source));
    assert!(
        tokio::time::timeout(Duration::from_millis(250), receive(&mut wire))
            .await
            .is_err()
    );
    output(cli().args(["approve", &reviewed]));
    let navigation = receive(&mut wire).await;
    assert_eq!(navigation["id"], reviewed);
    assert_eq!(navigation["op"]["command"]["method"], "follow_link");
    assert_eq!(navigation["op"]["command"]["action"]["url"], destination);
    assert!(
        !cli()
            .args(["cancel", run])
            .output()
            .unwrap()
            .status
            .success()
    );
    let snapshot_2 = "b".repeat(64);
    let updated_report = |outcome| {
        let mut state = report("operator", 3, outcome, "ARM64 documentation");
        state["source"] = json!(destination);
        state["observation"]["snapshot"] = json!(snapshot_2);
        state.to_string()
    };
    reply(&mut wire, &navigation, updated_report("verified")).await;
    finished(run, "completed");
    assert_eq!(submit("follow-arm64", &link_command)["run"], run);
    assert!(
        output(cli().args(["log", "work"]))
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "receipt"
                && e["data"]["operation"] == reviewed
                && e["data"]["verified"] == true)
    );

    let mut different = request(3);
    different["action"]["snapshot"] = json!(snapshot_2);
    different["action"]["heading"] = json!("ARM64 details");
    let different = format!("/browser click {different}");
    let uncertain = submit("lost-click", &different);
    let run = uncertain["run"].as_str().unwrap();
    let check = receive(&mut wire).await;
    assert_eq!(check["op"]["command"]["method"], "check_click");
    reply(&mut wire, &check, updated_report("snapshot")).await;
    let approved = approval(run);
    output(cli().args(["approve", &approved]));
    let in_flight = receive(&mut wire).await;
    assert_eq!(in_flight["id"], approved);
    assert_eq!(in_flight["op"]["command"]["method"], "click");
    drop(wire);
    finished(run, "failed");
    let events = output(cli().args(["log", "work"]));
    assert!(events.as_array().unwrap().iter().any(|event| {
        event["run"] == run
            && event["kind"] == "failed"
            && event["data"]
                .as_str()
                .is_some_and(|text| text.contains("outcome uncertain"))
    }));
    wait(|| output(cli().arg("workers")).as_array().unwrap().is_empty());
    let mut wire = connect(true).await;
    assert_eq!(submit("lost-click", &different)["run"], run);
    let next = tokio::time::timeout(Duration::from_millis(400), async {
        while let Some(Ok(frame)) = wire.next().await {
            if let Message::Text(data) = frame {
                return data.to_string();
            }
            wire.flush().await.unwrap();
        }
        panic!("reconnected browser worker closed unexpectedly")
    })
    .await;
    assert!(
        next.is_err(),
        "browser operation replayed after disconnect: {next:?}"
    );

    scoped["epoch"] = json!(3);
    scoped["action"]["snapshot"] = json!(snapshot_2);
    let scoped_action = submit("row-click", &format!("/browser click {scoped}"));
    let run = scoped_action["run"].as_str().unwrap();
    let check = receive(&mut wire).await;
    assert_eq!(check["op"]["command"]["action"], scoped["action"]);
    reply(&mut wire, &check, updated_report("snapshot")).await;
    let approved = approval(run);
    let events = output(cli().args(["log", "work"]));
    let review = events
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["data"]["id"] == approved)
        .unwrap();
    let diff = review["data"]["diff"].as_str().unwrap();
    assert!(diff.contains("the row with cell \"ARM64\""));
    assert!(diff.contains(destination));
    assert!(diff.contains(&snapshot_2));
    output(cli().args(["approve", &approved]));
    let action = receive(&mut wire).await;
    assert_eq!(action["id"], approved);
    assert_eq!(action["op"]["command"]["action"], scoped["action"]);
    reply(&mut wire, &action, updated_report("verified")).await;
    finished(run, "completed");

    fill["epoch"] = json!(3);
    fill["action"]["snapshot"] = json!(snapshot_2);
    let fill_command = format!("/browser fill {fill}");
    let fill_run = submit("search-fill", &fill_command);
    let run = fill_run["run"].as_str().unwrap();
    let check = receive(&mut wire).await;
    assert_eq!(check["op"]["command"]["method"], "check_search");
    assert_eq!(check["op"]["command"]["agent"], false);
    assert_eq!(check["op"]["device"], operator["device"]);
    assert_eq!(check["op"]["command"]["action"], fill["action"]);
    reply(&mut wire, &check, updated_report("snapshot")).await;
    let approved = approval(run);
    let events = output(cli().args(["log", "work"]));
    let diff = events
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["data"]["id"] == approved)
        .unwrap()["data"]["diff"]
        .as_str()
        .unwrap();
    for expected in ["Filter builds", "ARM64", destination, "ARM64 results"] {
        assert!(diff.contains(expected), "{diff}");
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(150), receive(&mut wire))
            .await
            .is_err()
    );
    output(cli().args(["approve", &approved]));
    let action = receive(&mut wire).await;
    assert_eq!(action["id"], approved);
    assert_eq!(action["op"]["command"]["method"], "fill_search");
    assert_eq!(action["op"]["command"]["action"], fill["action"]);
    assert!(
        !cli()
            .args(["cancel", run])
            .output()
            .unwrap()
            .status
            .success()
    );
    let mut filled: Value = serde_json::from_str(&updated_report("verified")).unwrap();
    filled["observation"]["snapshot"] = json!("c".repeat(64));
    filled["observation"]["text"] = json!("ARM64 results");
    reply(&mut wire, &action, filled.to_string()).await;
    finished(run, "completed");
    assert_eq!(submit("search-fill", &fill_command)["run"], run);
    assert!(
        tokio::time::timeout(Duration::from_millis(150), receive(&mut wire))
            .await
            .is_err()
    );

    let mut handback = cli();
    handback.env("MEOWFIK_TOKEN_FILE", &operator_token).args([
        "browser", "handback", session, "--thread", "work", "--worker", &worker,
    ]);
    let handback = tokio::task::spawn_blocking(move || output(&mut handback));
    let control = receive(&mut wire).await;
    assert_eq!(control["op"]["command"]["action"], "handback");
    filled["controller"] = json!("agent");
    filled["epoch"] = json!(4);
    filled["observation"]["outcome"] = json!("snapshot");
    reply(&mut wire, &control, filled.to_string()).await;
    assert_eq!(handback.await.unwrap()["epoch"], 4);
    let prefer = |input| {
        chat(cli().args([
            "chat",
            "--thread",
            "platform-intake",
            "--worker",
            &worker,
            input,
        ]))
    };
    assert!(prefer("/remember-workspace target-platform x86_64").contains("preference #1"));
    assert!(prefer("/correct 1 1 aarch64").contains("revision 2"));
    let agent_fill = submit(
        "agent-search",
        "Use the target platform to filter the available builds",
    );
    let run = agent_fill["run"].as_str().unwrap();
    let preflight = receive(&mut wire).await;
    assert_eq!(preflight["op"]["command"]["agent"], true);
    assert_eq!(preflight["op"]["command"]["action"], search_input["action"]);
    reply(&mut wire, &preflight, filled.to_string()).await;
    let approved = approval(run);
    output(cli().args(["approve", &approved]));
    let action = receive(&mut wire).await;
    assert_eq!(action["id"], approved);
    assert_eq!(action["op"]["command"]["method"], "fill_search");
    filled["observation"]["outcome"] = json!("verified");
    filled["observation"]["snapshot"] = json!("d".repeat(64));
    filled["observation"]["text"] = json!("aarch64 results");
    reply(&mut wire, &action, filled.to_string()).await;
    finished(run, "completed");
    model.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn public_search_reviews_exact_query_and_passes_unvisited_model_results() {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode, header::LOCATION},
        response::IntoResponse,
        routing::{any, post},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let hits = Arc::new(AtomicUsize::new(0));
    let redirected = Arc::new(AtomicUsize::new(0));
    let search_hits = hits.clone();
    let redirect_hits = redirected.clone();
    let routes = Router::new().route("/search", post(move |headers: HeaderMap, Json(body): Json<Value>| {
        let hits = search_hits.clone();
        async move {
            assert_eq!(headers["x-subscription-token"], "fixture-search-key");
            assert!(!headers.contains_key("authorization"));
            assert_eq!(body["count"], 5);
            assert_eq!(body["spellcheck"], false);
            assert_eq!(body["result_filter"], json!(["web"]));
            hits.fetch_add(1, Ordering::SeqCst);
            if body["q"] == "redirect fixture" {
                return (StatusCode::FOUND, [(LOCATION,"/redirected")]).into_response();
            }
            assert_eq!(body["q"], "UNO Q ARM64 + Linux");
            Json(json!({"web":{"results":[
                {"title":"Setup\u{001b}","url":"https://example.org/setup?a=example#details","description":"Verified by neither browser nor agent"},
                {"title":"duplicate","url":"https://example.org/setup?a=example"},
                {"title":"bad URL","url":"file:///home/demo/private"},
                {"title":"credential URL","url":"https://user:secret@example.org/"}
            ]}})).into_response()
        }
    })).route("/redirected", any(move || {
        redirect_hits.fetch_add(1, Ordering::SeqCst);
        async { Json(json!({"type":"search"})) }
    })).route("/infer",post(|headers:HeaderMap,Json(body):Json<Value>|async move {
        assert_eq!(headers["authorization"], "Bearer fixture-inference-key");
        assert!(!headers.contains_key("x-subscription-token"));
        let last = body["messages"].as_array().unwrap().last().unwrap();
        let (delta, finish) = if last["role"] == "tool" {
            let report:Value=serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
            assert_eq!(report["source_status"], "unvisited_candidates");
            assert_eq!(report["results"].as_array().unwrap().len(), 1);
            assert_eq!(report["results"][0]["url"], "https://example.org/setup?a=example");
            (json!({"content":"Model received unvisited search candidates"}), "stop")
        } else {
            assert!(body["tools"].as_array().unwrap().iter().any(|d|d["function"]["name"]=="web_search"));
            assert!(!body["tools"].as_array().unwrap().iter().any(|d|d["function"]["name"]=="web_fetch"));
            (json!({"tool_calls":[{"id":"search-1","index":0,"function":{
                "name":"web_search","arguments":"{\"query\":\"UNO Q ARM64 + Linux\"}"
            }}]}), "tool_calls")
        };
        format!("data: {}\n\ndata: [DONE]\n\n",json!({"choices":[{"delta":delta,"finish_reason":finish}]}))
    }));
    let mock = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = format!("http://{}", mock.local_addr().unwrap());
    let mock = tokio::spawn(async move { axum::serve(mock, routes).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&home.path().join("state"), &url);
    let search_endpoint = format!("{service}/search");
    let _gateway = launch(
        cli()
            .env("FIXTURE_SEARCH_KEY", "fixture-search-key")
            .env("MEOWFIK_API_KEY", "fixture-inference-key")
            .args([
                "serve",
                "--port",
                &port.to_string(),
                "--model",
                "fixture",
                "--endpoint",
                &format!("{service}/infer"),
                "--web-search",
                "custom",
                "--web-search-endpoint",
                &search_endpoint,
                "--web-search-key-env",
                "FIXTURE_SEARCH_KEY",
            ]),
    );
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let review = |thread: &str, id: &str, message: &str, query: &str| {
        let turn =
            output(cli().args(["chat", "--thread", thread, "--id", id, "--detach", message]));
        let run = turn["run"].as_str().unwrap();
        let mut approval = None;
        wait(|| {
            approval = output(cli().args(["log", thread]))
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["run"] == run && entry["kind"] == "approval")
                .map(|entry| entry["data"].clone());
            approval.is_some()
        });
        let approval = approval.unwrap();
        assert_eq!(approval["path"], search_endpoint);
        let diff = approval["diff"].as_str().unwrap();
        assert!(diff.contains(query));
        assert!(!diff.contains("fixture-search-key"));
        approval["id"].as_str().unwrap().to_owned()
    };
    let approvals = review(
        "denied",
        "first",
        "/websearch UNO Q ARM64 + Linux",
        "UNO Q ARM64 + Linux",
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    output(cli().args(["deny", &approvals]));
    let approval = review(
        "model",
        "second",
        "Find setup sources",
        "UNO Q ARM64 + Linux",
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    output(cli().args(["approve", &approval]));
    wait(|| {
        output(cli().args(["log", "model"]))
            .as_array()
            .unwrap()
            .iter()
            .any(|event| {
                event["kind"] == "completed"
                    && event["data"] == "Model received unvisited search candidates"
            })
    });
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let approval = review(
        "redirect",
        "third",
        "/websearch redirect fixture",
        "redirect fixture",
    );
    output(cli().args(["approve", &approval]));
    wait(|| {
        output(cli().args(["log", "redirect"]))
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "failed")
    });
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert_eq!(redirected.load(Ordering::SeqCst), 0);
    mock.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_mcp_rechecks_schema_and_never_resends_an_uncertain_call() {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    #[derive(Default)]
    struct Counts {
        opened: AtomicUsize,
        closed: AtomicUsize,
        invoked: AtomicUsize,
        changed: AtomicBool,
    }
    let counts = Arc::new(Counts::default());
    let posted = counts.clone();
    let deleted = counts.clone();
    let routes = Router::new().route("/mcp", post(move |headers: HeaderMap, Json(body): Json<Value>| {
        let counts = posted.clone();
        async move {
            assert_eq!(headers["authorization"], "Bearer fixture-mcp-token");
            assert_eq!(headers["accept"], "application/json, text/event-stream");
            let method = body["method"].as_str().unwrap();
            if method == "initialize" {
                assert!(!headers.contains_key("mcp-session-id"));
                let index = counts.opened.fetch_add(1, Ordering::SeqCst) + 1;
                let session = format!("fixture-{index}");
                return ([("mcp-session-id",session)], Json(json!({
                    "jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}},
                }))).into_response();
            }
            assert_eq!(headers["mcp-protocol-version"], "2025-06-18");
            assert_eq!(headers["mcp-session-id"].to_str().unwrap(), format!("fixture-{}",counts.opened.load(Ordering::SeqCst)));
            match method {
                "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                "tools/list" => {
                    let description = if counts.changed.load(Ordering::SeqCst) { "Drifted" } else { "Fixture tool" };
                    Json(json!({"jsonrpc":"2.0","id":body["id"],"result":{"tools":[
                        {"name":"echo","description":description,"inputSchema":{"type":"object"}},
                    ]}})).into_response()
                }
                "tools/call" => {
                    assert_eq!(body["params"]["name"], "echo");
                    counts.invoked.fetch_add(1, Ordering::SeqCst);
                    let notice = "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}\r\n\r\n";
                    let result = if body["params"]["arguments"]["disconnect"] == true { String::new() } else {
                        "data: {\"jsonrpc\":\"2.0\",\r\ndata: \"id\":6,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"Remote tool result\"}]}}\r\n\r\n".into()
                    };
                    ([("content-type","text/event-stream")],format!("{notice}{result}")).into_response()
                }
                _ => panic!("unexpected MCP method {method}"),
            }
        }
    }).delete(move |headers: HeaderMap| {
        let counts = deleted.clone();
        async move {
            assert_eq!(headers["authorization"], "Bearer fixture-mcp-token");
            assert_eq!(headers["mcp-protocol-version"], "2025-06-18");
            assert!(headers["mcp-session-id"].to_str().unwrap().starts_with("fixture-"));
            counts.closed.fetch_add(1, Ordering::SeqCst);
            StatusCode::NO_CONTENT
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let mock = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("mcp.json");
    std::fs::write(&config, json!({"namespace":"remote","endpoint":endpoint,"token_env":"FIXTURE_MCP_TOKEN","allow":["echo"]}).to_string()).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&temp.path().join("state"), &url);
    let _gateway = launch(
        cli()
            .env("FIXTURE_MCP_TOKEN", "fixture-mcp-token")
            .args([
                "serve",
                "--provider",
                "offline",
                "--port",
                &port.to_string(),
                "--mcp",
            ])
            .arg(&config),
    );
    wait(|| cli().arg("threads").output().unwrap().status.success());
    assert_eq!(counts.opened.load(Ordering::SeqCst), 1);
    assert_eq!(counts.closed.load(Ordering::SeqCst), 1);
    let start =
        |id: &str, command: &str| output(cli().args(["chat", "--id", id, "--detach", command]));
    let decide = |run: &str| {
        let mut approval = None;
        wait(|| {
            approval = output(cli().args(["log", "main"]))
                .as_array()
                .unwrap()
                .iter()
                .find(|event| event["run"] == run && event["kind"] == "approval")
                .map(|event| event["data"].clone());
            approval.is_some()
        });
        let approval = approval.unwrap();
        let review = approval["diff"].as_str().unwrap();
        assert!(review.contains(&endpoint));
        assert!(!review.contains("fixture-mcp-token"));
        output(cli().args(["approve", approval["id"].as_str().unwrap()]));
    };
    let result = |run: &str, phase: &str| {
        let mut report = None;
        wait(|| {
            report = output(cli().args(["log", "main"]))
                .as_array()
                .unwrap()
                .iter()
                .find(|event| event["run"] == run && event["kind"] == phase)
                .map(|event| event["data"].clone());
            report.is_some()
        });
        report.unwrap()
    };
    let good = start("remote-one", "/mcp remote.echo {}");
    assert_eq!(counts.invoked.load(Ordering::SeqCst), 0);
    let run = good["run"].as_str().unwrap();
    decide(run);
    assert_eq!(result(run, "completed"), "Remote tool result");

    let command = "/mcp remote.echo {\"disconnect\":true}";
    let interrupted = start("remote-lost", command);
    let run = interrupted["run"].as_str().unwrap();
    decide(run);
    assert!(
        result(run, "failed")
            .as_str()
            .unwrap()
            .contains("outcome uncertain")
    );
    assert_eq!(start("remote-lost", command)["run"], run);
    assert_eq!(counts.invoked.load(Ordering::SeqCst), 2);

    let changed = start("remote-schema", "/mcp remote.echo {}");
    let run = changed["run"].as_str().unwrap();
    counts.changed.store(true, Ordering::SeqCst);
    decide(run);
    assert!(
        result(run, "failed")
            .as_str()
            .unwrap()
            .contains("definitions changed")
    );
    assert_eq!(counts.invoked.load(Ordering::SeqCst), 2);
    assert_eq!(counts.opened.load(Ordering::SeqCst), 4);
    assert_eq!(counts.closed.load(Ordering::SeqCst), 4);
    mock.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_resources_require_review_and_preserve_provenance_across_transports() {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    const REMOTE: &str = "memo://fixture/guide";
    let mode = Arc::new(AtomicUsize::new(0));
    let reads = Arc::new(AtomicUsize::new(0));
    let (remote_mode, remote_reads) = (mode.clone(), reads.clone());
    let router = Router::new()
        .route("/resources", post(move |headers: HeaderMap, Json(rpc): Json<Value>| {
            let mode = remote_mode.load(Ordering::SeqCst);
            let reads = remote_reads.clone();
            async move {
                assert_eq!(headers["authorization"], "Bearer fixture-resource-key");
                let result = match rpc["method"].as_str().unwrap() {
                    "initialize" => json!({"protocolVersion":"2025-06-18","capabilities":{"resources":{}}}),
                    "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
                    "resources/list" if rpc["params"]["cursor"].is_null() => json!({
                        "resources":[{"uri":"memo://fixture/private","name":"private"}],"nextCursor":"next"
                    }),
                    "resources/list" => {
                        assert_eq!(rpc["params"]["cursor"], "next");
                        let name = if mode == 1 { "changed" } else { "Guide" };
                        json!({"resources":[{"uri":REMOTE,"name":name,"mimeType":"text/plain","size":20+mode}]})
                    }
                    "resources/read" => {
                        assert_eq!(rpc["params"], json!({"uri":REMOTE}));
                        reads.fetch_add(1, Ordering::SeqCst);
                        if mode == 4 {
                            return ([( "content-type", "text/event-stream")],
                                "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}\n\n").into_response();
                        }
                        let uri = if mode == 2 { "memo://fixture/private" } else { REMOTE };
                        let text = if mode == 3 { "x".repeat(32769) } else { "Verified resource text".into() };
                        json!({"contents":[{"uri":uri,"mimeType":"text/plain","text":text}]})
                    }
                    other => panic!("unnegotiated resource RPC {other}"),
                };
                Json(json!({"jsonrpc":"2.0","id":rpc["id"],"result":result})).into_response()
            }
        }))
        .route("/infer", post(|Json(request): Json<Value>| async move {
            let messages = request["messages"].as_array().unwrap();
            assert!(messages[0]["content"].as_str().unwrap().contains("Fixture skill for MCP resource selection"));
            let tools = request["tools"].as_array().unwrap();
            let resource = tools.iter().find(|tool| tool["function"]["name"] == "read_mcp_resource").unwrap();
            assert_eq!(resource["function"]["parameters"]["properties"]["name"]["enum"],
                json!(["local.guide","remote.guide"]));
            assert!(!tools.iter().any(|tool| tool.to_string().contains("memo://")));
            let last = messages.last().unwrap();
            let (delta, finish) = if last["role"] == "tool" {
                let evidence = last["content"].as_str().unwrap();
                assert!(evidence.contains(REMOTE) && evidence.contains("Verified resource text"));
                (json!({"content":"The approved guide reached this turn."}), "stop")
            } else {
                assert_eq!(last["content"], "Read the approved guide");
                (json!({"tool_calls":[{"index":0,"id":"resource-call","function":{
                    "name":"read_mcp_resource","arguments":"{\"name\":\"remote.guide\"}"
                }}]}), "tool_calls")
            };
            format!("data: {}\n\ndata: [DONE]\n\n",
                json!({"choices":[{"delta":delta,"finish_reason":finish}]}))
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mock = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("resources.py");
    let counter = temp.path().join("stdio-reads.txt");
    std::fs::write(&script, r#"
import json, pathlib, sys
uri = "file:///fixture/guide"
for line in sys.stdin:
    cmd = json.loads(line)
    method = cmd["method"]
    if method == "notifications/initialized":
        continue
    if method == "initialize":
        result = {"protocolVersion":"2025-06-18","capabilities":{"resources":{"listChanged":True}}}
    elif method == "resources/list":
        print(json.dumps({"jsonrpc":"2.0","method":"notifications/resources/list_changed"}), flush=True)
        result = {"resources":[{"uri":uri,"name":"Local guide"}]}
    elif method == "resources/read":
        assert cmd["params"] == {"uri":uri}
        with pathlib.Path(sys.argv[1]).open("a") as file:
            file.write("read\n")
        result = {"contents":[{"uri":uri,"text":"Local resource text"}]}
    else:
        raise ValueError(method)
    print(json.dumps({"jsonrpc":"2.0","id":cmd["id"],"result":result}), flush=True)
"#).unwrap();
    let local = temp.path().join("local.json");
    let remote = temp.path().join("remote.json");
    std::fs::write(
        &local,
        json!({"namespace":"local","command":"/usr/bin/python3",
        "args":[script,counter],"allow_resources":{"guide":"file:///fixture/guide"}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        &remote,
        json!({"namespace":"remote","endpoint":format!("{base}/resources"),
        "token_env":"FIXTURE_RESOURCE_KEY","allow_resources":{"guide":REMOTE}})
        .to_string(),
    )
    .unwrap();
    let skills = temp.path().join("skills");
    std::fs::create_dir_all(skills.join("guide")).unwrap();
    std::fs::write(
        skills.join("guide/SKILL.md"),
        "Fixture skill for MCP resource selection",
    )
    .unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let home = temp.path().join("state");
    let cli = || command(&home, &url);
    let _gateway = launch(
        cli()
            .env("FIXTURE_RESOURCE_KEY", "fixture-resource-key")
            .args([
                "serve",
                "--port",
                &port.to_string(),
                "--model",
                "fixture",
                "--no-api-key",
                "--endpoint",
                &format!("{base}/infer"),
                "--skills",
            ])
            .arg(skills)
            .arg("--mcp")
            .arg(local)
            .arg("--mcp")
            .arg(remote),
    );
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let listing = chat(cli().args(["chat", "/mcp-resource"]));
    assert!(listing.contains("local.guide") && listing.contains(REMOTE));
    assert!(!listing.contains("memo://fixture/private"));
    let start = |id: &str, text: &str| {
        output(cli().args(["chat", "--id", id, "--detach", text]))["run"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let events = || {
        output(cli().args(["log", "main"]))
            .as_array()
            .unwrap()
            .clone()
    };
    let event = |run: &str, phase: &str| {
        let mut data = None;
        wait(|| {
            data = events()
                .into_iter()
                .find(|event| event["run"] == run && event["kind"] == phase)
                .map(|event| event["data"].clone());
            data.is_some()
        });
        data.unwrap()
    };
    let decide =
        |verb, approval: &Value| output(cli().args([verb, approval["id"].as_str().unwrap()]));
    let unknown = start("unknown", "/mcp-resource memo://fixture/private");
    assert!(
        event(&unknown, "failed")
            .as_str()
            .unwrap()
            .contains("not enrolled")
    );
    let denied = start("denied", "/mcp-resource local.guide");
    decide("deny", &event(&denied, "approval"));
    event(&denied, "denied");
    assert!(!counter.exists());
    let stdio = start("stdio", "/mcp-resource local.guide");
    decide("approve", &event(&stdio, "approval"));
    assert!(
        event(&stdio, "completed")
            .as_str()
            .unwrap()
            .contains("Local resource text")
    );
    assert_eq!(std::fs::read_to_string(&counter).unwrap(), "read\n");
    let command = "/mcp-resource remote.guide";
    for (state, name, expected) in [
        (1, "definition-drift", "definition changed"),
        (2, "wrong-uri", "different URI"),
        (3, "over-limit", "oversized MCP resource text"),
        (4, "disconnect", "outcome uncertain"),
    ] {
        let run = start(name, command);
        let approval = event(&run, "approval");
        assert_eq!(approval["resource_uri"], REMOTE);
        assert!(approval["diff"].as_str().unwrap().contains(&base));
        assert!(!approval.to_string().contains("fixture-resource-key"));
        mode.store(state, Ordering::SeqCst);
        assert_eq!(reads.load(Ordering::SeqCst), state.saturating_sub(2));
        decide("approve", &approval);
        assert!(event(&run, "failed").as_str().unwrap().contains(expected));
        assert_eq!(start(name, command), run);
        assert!(
            events()
                .iter()
                .all(|event| event["run"] != run || event["kind"] != "receipt")
        );
    }
    assert_eq!(reads.load(Ordering::SeqCst), 3);
    mode.store(0, Ordering::SeqCst);
    let modeled = start("skill-resource", "/skill guide Read the approved guide");
    event(&modeled, "skill");
    let approval = event(&modeled, "approval");
    assert!(
        approval["diff"]
            .as_str()
            .unwrap()
            .contains("Send the returned text to the model")
    );
    assert_eq!(reads.load(Ordering::SeqCst), 3);
    decide("approve", &approval);
    let receipt = event(&modeled, "receipt");
    assert_eq!(receipt["resource_uri"], REMOTE);
    assert_eq!(receipt["operation"], approval["id"]);
    assert_eq!(
        event(&modeled, "completed"),
        "The approved guide reached this turn."
    );
    assert_eq!(reads.load(Ordering::SeqCst), 4);
    mock.abort();
}

#[test]
fn opted_in_goal_reviews_report_due_checkpoints_without_model_usage() {
    let home = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&home.path().join("state"), &url);
    let gateway = |heartbeat: bool| {
        let mut command = cli();
        command.args([
            "serve",
            "--provider",
            "offline",
            "--port",
            &port.to_string(),
        ]);
        if heartbeat {
            command.arg("--heartbeat-goals");
        }
        launch(&mut command)
    };
    let initial = gateway(false);
    let ready = || cli().arg("threads").output().unwrap().status.success();
    wait(ready);
    let draft = json!({"objective":"Ship the terminal build","acceptance":"Checks pass",
        "checkpoint":{"summary":"Run release checks","due_in_minutes":0}});
    let added = format!("/goal add {draft}");
    assert!(chat(cli().args(["chat", "--id", "add-goal", &added])).contains("Created goal"));
    assert!(chat(cli().args(["chat", "--id", "add-goal", &added])).contains("Created goal"));
    let goals = || output(cli().arg("goals"));
    let listed = goals();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["revision"], 1);
    assert!(listed[0]["noticed_at"].is_null());
    assert_eq!(output(cli().args(["goals", "other"])), json!([]));
    let id = listed[0]["id"].as_u64().unwrap();
    assert_eq!(
        output(cli().args(["goals", "--before", &id.to_string()])),
        json!([])
    );
    let attempt = cli()
        .args([
            "chat",
            "--thread",
            "other",
            &format!("/goal complete {id} 1"),
        ])
        .output()
        .unwrap();
    assert!(!attempt.status.success());
    assert_eq!(goals()[0]["state"], "open");

    drop(initial);
    let current = gateway(true);
    wait(ready);
    wait(|| goals()[0]["noticed_at"].is_number());
    let noticed = goals()[0]["noticed_at"].clone();
    assert!(chat(cli().args(["chat", "/goals"])).contains("Run release checks · Due"));
    drop(current);
    let _current = gateway(true);
    wait(ready);
    assert_eq!(goals()[0]["noticed_at"], noticed);
    let revised = format!(
        "/goal revise {id} 1 {}",
        json!({"objective":"Ship the checked build", "acceptance":"Record a passing smoke test"})
    );
    assert!(chat(cli().args(["chat", &revised])).contains("revision 2"));
    assert!(goals()[0]["due_at"].is_null());
    assert!(goals()[0]["noticed_at"].is_null());
    assert!(
        !cli()
            .args(["chat", &format!("/goal complete {id} 1")])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(chat(cli().args(["chat", &format!("/goal complete {id} 2")])).contains("completed"));
    assert_eq!(goals()[0]["state"], "completed");
    assert!(chat(cli().args(["chat", &format!("/goal archive {id} 3")])).contains("archived"));
    assert_eq!(goals(), json!([]));
    assert_eq!(output(cli().arg("usage"))["requests"], 0);
}

#[test]
#[ignore = "requires Node, Chromium, installed browser dependencies, and unprivileged user namespaces"]
fn isolated_browser_preview_checks_freshness_and_verifies_single_click() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::Builder::new()
        .prefix("preview-")
        .tempdir()
        .unwrap();
    let trap = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    trap.set_nonblocking(true).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    std::fs::write(
        root.path().join("index.html"),
        format!(
            r#"
<!doctype html><html lang="en"><body>
<h1 id="title">Before JavaScript</h1>
<script>document.getElementById('title').textContent = 'Rendered after running JavaScript'</script>
<img src="http://{}/unexpected.png" alt="Image from the host">
<button type="button" onclick="document.getElementById('count').textContent = 'Downloads opened ' + (++window.opens)">
Download options</button>
<h2 id="count"></h2>
<table><tbody>
<tr><td>x86_64</td><td><button onclick="result.textContent = 'x86 selected'">Download</button></td></tr>
<tr><td>ARM64</td><td><button onclick="result.textContent = 'ARM64 selected'">Download</button></td></tr>
</tbody></table><h3 id="result">Select a build</h3>
<script>window.opens = 0</script>
</body></html>
"#,
            trap.local_addr().unwrap()
        ),
    )
    .unwrap();
    let fixture = state.path().join("browser.toml");
    let quote_path = |key| serde_json::to_string(&std::env::var(key).unwrap()).unwrap();
    std::fs::write(
        &fixture,
        format!(
            "html = \"index.html\"\nnode = {}\nplaywright_core = {}\nchromium = {}\n",
            quote_path("MEOWFIK_TEST_NODE"),
            quote_path("MEOWFIK_TEST_PLAYWRIGHT_CORE"),
            quote_path("MEOWFIK_TEST_CHROMIUM"),
        ),
    )
    .unwrap();
    let cli = || command(&state.path().join("home"), &url);
    let _gateway = launch(cli().args(["serve", "--port", &port.to_string()]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let token = state.path().join("worker.token");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let worker = grant["device"].as_str().unwrap();
    let _worker = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", &token)
            .args(["worker", "--root"])
            .arg(root.path())
            .arg("--browser-preview")
            .arg(&fixture),
    );
    wait(|| {
        output(cli().arg("workers"))
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["device"] == worker && row["preview"] == true)
    });
    let started = Instant::now();
    let rendered = chat(cli().args(["chat", "--worker", worker, "/preview"]));
    assert!(rendered.contains("Rendered index.html"));
    assert!(rendered.contains("heading \"Rendered after running JavaScript\""));
    assert!(rendered.contains("button \"Download options\""));
    assert!(!rendered.contains("Before JavaScript"));
    let elapsed = started.elapsed();
    let snapshot = rendered
        .lines()
        .find_map(|line| line.strip_prefix("Snapshot "))
        .unwrap();
    assert_eq!(snapshot.len(), 64);
    let action = |heading| {
        format!(
            "/preview click {}",
            json!({
                "snapshot":snapshot,"button":"Download options","heading":heading,
            })
        )
    };
    let propose = |request: &str, id: &str| {
        let turn =
            output(cli().args(["chat", "--worker", worker, "--id", id, "--detach", request]));
        let run = turn["run"].as_str().unwrap().to_owned();
        let log = || output(cli().args(["log", "main"]));
        let mut approval = None;
        wait(|| {
            approval = log().as_array().unwrap().iter().find_map(|event| {
                (event["run"] == run && event["kind"] == "approval").then(|| event["data"].clone())
            });
            approval.is_some()
        });
        let approval = approval.unwrap();
        assert!(approval["diff"].as_str().unwrap().contains(snapshot));
        (run, approval["id"].as_str().unwrap().to_owned())
    };
    let terminal = |run: &str, kind: &str| {
        let mut result = Value::Null;
        wait(|| {
            result = output(cli().args(["log", "main"]))
                .as_array()
                .unwrap()
                .iter()
                .find(|event| event["run"] == run && event["kind"] == kind)
                .map(|event| event["data"].clone())
                .unwrap_or(Value::Null);
            !result.is_null()
        });
        result
    };
    let click = action("Downloads opened 1");
    let (run, approval) = propose(&click, "denied-click");
    output(cli().args(["deny", &approval]));
    terminal(&run, "denied");
    assert!(
        !output(cli().args(["log", "main"]))
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["run"] == run && event["kind"] == "receipt")
    );

    let (run, approval) = propose(
        &action("Rendered after running JavaScript"),
        "already-visible",
    );
    output(cli().args(["approve", &approval]));
    assert_eq!(terminal(&run, "receipt")["outcome"], "already_visible");
    terminal(&run, "failed");

    let (run, approval) = propose(&click, "verified-click");
    output(cli().args(["approve", &approval]));
    let receipt = terminal(&run, "receipt");
    assert_eq!(receipt["outcome"], "verified");
    assert_ne!(receipt["snapshot"], snapshot);
    let completed = terminal(&run, "completed");
    assert!(completed.as_str().unwrap().contains("Downloads opened 1"));
    let retry = output(cli().args([
        "chat",
        "--worker",
        worker,
        "--id",
        "verified-click",
        "--detach",
        &click,
    ]));
    assert_eq!(retry["run"], run);
    assert_eq!(
        output(cli().args(["log", "main"]))
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["run"] == run && event["kind"] == "receipt")
            .count(),
        1
    );

    let scoped = format!(
        "/preview click {}",
        json!({"snapshot":snapshot,"row":"ARM64","button":"Download","heading":"ARM64 selected"})
    );
    let (run, approval) = propose(&scoped, "clicked-arm64-row");
    output(cli().args(["approve", &approval]));
    assert_eq!(terminal(&run, "receipt")["outcome"], "verified");
    let result = terminal(&run, "completed");
    assert!(result.as_str().unwrap().contains("ARM64 selected"));
    assert!(!result.as_str().unwrap().contains("x86 selected"));

    let (run, approval) = propose(&click, "stale-click");
    let index = root.path().join("index.html");
    let html = std::fs::read_to_string(&index).unwrap();
    std::fs::write(
        &index,
        html.replace("Rendered after running JavaScript", "New revision"),
    )
    .unwrap();
    output(cli().args(["approve", &approval]));
    assert_eq!(terminal(&run, "receipt")["outcome"], "stale");
    terminal(&run, "failed");

    assert_eq!(
        trap.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    eprintln!(
        "Cold isolated browser snapshot via worker and CLI: {:?}",
        elapsed
    );
}

#[test]
fn two_operators_worker_revoke_replay_and_stale_patch() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::Builder::new()
        .prefix("workspace")
        .tempdir()
        .unwrap();
    let file = root.path().join("test.txt");
    std::fs::write(&file, "before\n").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("home"), &url);
    let serve = || launch(cli().args(["serve", "--port", &port.to_string()]));
    let server = serve();
    let ready = || cli().arg("threads").output().unwrap().status.success();
    wait(ready);
    let device = |name: &str, role: &str| {
        let path = state.path().join(name);
        let id = output(cli().args(["pair", "--role", role, "--out"]).arg(&path));
        (id["device"].as_str().unwrap().to_owned(), path)
    };
    let (worker, token) = device("laptop", "worker");
    let (id, other) = device("second", "operator");
    let second = || {
        let mut c = cli();
        c.env("MEOWFIK_TOKEN_FILE", &other);
        c
    };
    assert!(
        !cli()
            .env("MEOWFIK_TOKEN_FILE", &token)
            .arg("threads")
            .output()
            .unwrap()
            .status
            .success()
    );
    let worker_proc = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", &token)
            .args(["worker", "--allow-edits", "--root"])
            .arg(root.path()),
    );
    wait(|| output(cli().arg("workers")).to_string().contains(&worker));
    let start = |key: &str| {
        let msg = format!(
            "/replace {}",
            json!({"path":"test.txt","old":"before","new":"after"})
        );
        output(cli().args(["chat", "--worker", &worker, "--id", key, "--detach", &msg]))
    };
    let log = || output(second().args(["log", "main"]));
    let run = start("first");
    assert_eq!(run, start("first"));
    wait(|| log().to_string().contains("approval"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "before\n");
    let approval = |events: Value| {
        events
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|v| v["kind"] == "approval")
            .unwrap()["data"]["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let first = approval(log());
    std::fs::write(&file, "external\n").unwrap();
    output(second().args(["approve", &first]));
    wait(|| log().to_string().contains("failed"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "external\n");
    std::fs::write(&file, "before\n").unwrap();
    start("next");
    wait(|| approval(log()) != first);
    let next = approval(log());
    output(second().args(["approve", &next]));
    assert!(
        !cli()
            .args(["deny", &next])
            .output()
            .unwrap()
            .status
            .success()
    );
    wait(|| log().to_string().contains("completed"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "after\n");
    let events = log();
    output(cli().args(["revoke", &id]));
    assert!(!second().arg("threads").output().unwrap().status.success());
    drop(worker_proc);
    drop(server);
    let _server = serve();
    wait(ready);
    assert_eq!(output(cli().args(["log", "main"])), events);
    assert_eq!(run, start("first"));
}

fn chat(c: &mut Command) -> String {
    let o = c.output().unwrap();
    assert!(
        o.status.success(),
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_stream_tool_roundtrip_and_truncated_dispatch() {
    use axum::{Json, Router, routing::post};
    use tokio::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/chat/completions", listener.local_addr().unwrap());
    let fake=Router::new().route("/chat/completions",post(|Json(body):Json<Value>|async move{
 let messages=body["messages"].as_array().unwrap();
 assert_eq!(body["tools"].as_array().unwrap().len(),2);
 assert!(messages[0]["content"].as_str().unwrap().contains("Meowfik"));
 assert!(messages[0]["content"].as_str().unwrap().contains("Use the right damn tool"));
 assert!(!messages[0]["content"].as_str().unwrap().contains("prefer pure path functions"));
 assert!(messages.iter().any(|m|m["role"]=="user"&&m["content"].as_str().is_some_and(|text|text.contains("prefer pure path functions"))));
 assert!(!body.to_string().contains("never-send"));
 let last=messages.last().unwrap();
 let frame=|delta:Value,finish:Value|format!("data: {}\r\n\r\n",json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]}));
 let mut s=String::new();
 if last["role"]=="tool"{
 assert_eq!(last["content"],"fixture text");
 assert_eq!(last["tool_call_id"],"abc");
 s+=&frame(json!({"content":"Hello "}),Value::Null);
 s+=&frame(json!({"content":"🌙"}),json!("stop"));
 s+="data: {\"choices\":[],\"usage\":{\"prompt_tokens\":90,\"completion_tokens\":8}}\n\n";
 }else{
 if last["content"]=="check board"{
 assert!(body.to_string().contains("arm64"));
 assert!(body.to_string().contains("Focus on portability"));
 }
 s+=&frame(json!({"tool_calls":[{"id":"abc","index":0,"function":{"name":"read","arguments":"{\"path\":\""}}]}),Value::Null);
 s+=&frame(json!({"tool_calls":[{"index":0,"function":{"arguments":"notes.txt\"}"}}]}),json!("tool_calls"));
 if last["content"]=="truncated"{return s}
 }
 s+="data: [DONE]\n\n";s
 }));
    let mock = tokio::spawn(async move { axum::serve(listener, fake).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::Builder::new()
        .prefix("workspace")
        .tempdir()
        .unwrap();
    std::fs::write(root.path().join("notes.txt"), "fixture text").unwrap();
    std::fs::write(root.path().join("AGENTS.md"), "prefer pure path functions").unwrap();
    let skills = home.path().join("skills");
    std::fs::create_dir_all(skills.join("review")).unwrap();
    std::fs::write(skills.join("review/SKILL.md"), "Focus on portability").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&home.path().join("state"), &url);
    let _server = launch(
        cli()
            .env("MEOWFIK_MODEL", "fixture")
            .env("MEOWFIK_API_KEY", "dummy")
            .env("MEOWFIK_ENDPOINT", endpoint)
            .args(["serve", "--port", &port.to_string(), "--skills"])
            .arg(skills),
    );
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let model = output(cli().arg("model-status"));
    assert_eq!(model["provider"], "custom");
    assert_eq!(model["model"], "fixture");
    let token = home.path().join("worker");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let id = grant["device"].as_str().unwrap();
    let _worker = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", &token)
            .args(["worker", "--project-instructions", "--root"])
            .arg(root.path()),
    );
    wait(|| output(cli().arg("workers")).to_string().contains(id));
    assert!(chat(cli().args(["chat", "/skills"])).contains("review"));
    chat(cli().args(["chat", "/remember board arm64"]));
    chat(cli().args(["chat", "/remember board never-send"]));
    chat(cli().args(["chat", "/forget 2"]));
    assert!(!chat(cli().args(["chat", "--thread", "other", "/recall board"])).contains("arm64"));
    let reply = chat(cli().args(["chat", "--worker", id, "/skill review check board"]));
    assert_eq!(reply.matches("Hello 🌙").count(), 1);
    let log = output(cli().args(["log", "main"]));
    assert!(
        log.as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "usage" && e["data"]["input"] == 90)
    );
    let fail = cli()
        .args(["chat", "--thread", "broken", "--worker", id, "truncated"])
        .output()
        .unwrap();
    assert!(!fail.status.success());
    let log = output(cli().args(["log", "broken"]));
    assert!(log.to_string().contains("before [DONE]"));
    assert!(!log.as_array().unwrap().iter().any(|e| e["kind"] == "tool"));
    mock.abort();
}

#[test]
fn stdio_tool_requires_a_fresh_decision() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("server.sh");
    let config = tmp.path().join("mcp.json");
    let marker = tmp.path().join("called");
    fs::write(&script,r#"set -eu
test -z "${MEOWFIK_API_KEY-}"
while read -r line; do
case "$line" in
 *'"method":"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"fixture","version":"1"}}}';;
 *'"method":"notifications/initialized"'*) ;;
 *'"method":"tools/list"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","inputSchema":{"type":"object","properties":{"value":{"type":"string"}},"required":["value"]}},{"name":"private","inputSchema":{"type":"object"}}]}}';;
 *'"method":"tools/call"'*) echo "$line" >> "$1"; echo '{"jsonrpc":"2.0","id":6,"result":{"content":[{"type":"text","text":"ok"}]}}';;
 *) exit 2;;
esac
done"#).unwrap();
    fs::write(
        &config,
        json!({"command":"/bin/sh","args":[script,marker],"allow":["echo"]}).to_string(),
    )
    .unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&tmp.path().join("state"), &url);
    let _server = launch(
        cli()
            .env("MEOWFIK_API_KEY", "fixture")
            .args(["serve", "--port", &port.to_string(), "--mcp"])
            .arg(&config),
    );
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let tools = chat(cli().args(["chat", "/mcp"]));
    assert!(tools.contains("echo") && !tools.contains("private"));
    assert!(
        !cli()
            .args(["chat", "/mcp private {}"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let turn = || {
        output(cli().args(["chat", "--detach", r#"/mcp echo {"value":"test"}"#]));
        let threads = || output(cli().arg("threads"));
        wait(|| threads()[0]["state"] == "approval");
        threads()[0]["approval"].as_str().unwrap().to_owned()
    };
    let first = turn();
    output(cli().args(["deny", &first]));
    let second = turn();
    assert!(!marker.exists());
    output(cli().args(["approve", &second]));
    wait(|| output(cli().arg("threads"))[0]["state"] == "completed");
    let calls = fs::read_to_string(marker).unwrap();
    assert_eq!(calls.lines().count(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&calls).unwrap()["params"]["arguments"]["value"],
        "test"
    );
}

#[test]
fn viewer_disconnect_cancel_and_restart_pending_review() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::Builder::new()
        .prefix("workspace")
        .tempdir()
        .unwrap();
    let file = root.path().join("doc");
    std::fs::write(&file, "unchanged").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("home"), &url);
    let serve = || launch(cli().args(["serve", "--port", &port.to_string()]));
    let ready = || cli().arg("threads").output().unwrap().status.success();
    let server = serve();
    wait(ready);
    let viewer = state.path().join("viewer");
    let grant = output(
        cli()
            .args(["pair", "--role", "viewer", "--out"])
            .arg(&viewer),
    );
    let mut sub = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", &viewer)
            .args(["attach", "main"])
            .stderr(Stdio::null()),
    );
    assert!(
        !cli()
            .env("MEOWFIK_TOKEN_FILE", &viewer)
            .args(["chat", "--detach", "/help"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let path = state.path().join("worker");
    let worker = output(cli().args(["pair", "--role", "worker", "--out"]).arg(&path));
    let id = worker["device"].as_str().unwrap();
    let worker_proc = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", path)
            .args(["worker", "--root"])
            .arg(root.path())
            .arg("--allow-edits"),
    );
    wait(|| output(cli().arg("workers")).to_string().contains(id));
    let start = || {
        let r = output(cli().args([
            "chat",
            "--detach",
            "--worker",
            id,
            r#"/replace {"path":"doc","old":"unchanged","new":"changed"}"#,
        ]));
        wait(|| output(cli().arg("threads"))[0]["state"] == "approval");
        r["run"].as_str().unwrap().to_owned()
    };
    let run = start();
    assert!(sub.0.try_wait().unwrap().is_none());
    output(cli().args(["revoke", grant["device"].as_str().unwrap()]));
    wait(|| sub.0.try_wait().unwrap().is_some());
    output(cli().args(["cancel", &run]));
    let _pending = start();
    let ticket = output(cli().arg("threads"))[0]["approval"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(worker_proc);
    drop(server);
    let _restarted = serve();
    wait(ready);
    assert_eq!(output(cli().arg("threads"))[0]["state"], "failed");
    assert!(
        !cli()
            .args(["approve", &ticket])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), "unchanged");
}

#[test]
fn json_attach_replays_only_missed_events_after_restart() {
    use std::io::{BufRead, BufReader};
    let state = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let cli = || {
        command(
            &state.path().join("state"),
            &format!("http://127.0.0.1:{port}"),
        )
    };
    let start = || launch(cli().args(["serve", "--port", &port.to_string()]));
    let ready = || cli().arg("threads").output().unwrap().status.success();
    let gateway = start();
    wait(ready);
    let mut follower = Process(
        cli()
            .args(["attach", "--json", "main"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let stdout = follower.0.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let event = || -> Value {
        serde_json::from_str(&rx.recv_timeout(Duration::from_secs(7)).unwrap()).unwrap()
    };
    output(cli().args(["chat", "--detach", "/remember survive restart"]));
    assert_eq!(event()["seq"], 1);
    assert_eq!(event()["seq"], 2);
    drop(gateway);
    let _restarted = start();
    wait(ready);
    output(cli().args(["chat", "--detach", "/recall restart"]));
    let after = event();
    assert_eq!(after["seq"], 3);
    assert_eq!(after["kind"], "user");
    let result = event();
    assert_eq!(result["seq"], 4);
    assert!(result["data"].as_str().unwrap().contains("survive restart"));
    drop(follower);
    reader.join().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_write_acknowledgment_is_reconciled_without_redispatch() {
    use futures_util::{SinkExt, StreamExt};
    use sha2::{Digest, Sha256};
    use tokio_tungstenite::{
        MaybeTlsStream, WebSocketStream, connect_async,
        tungstenite::{Message, client::IntoClientRequest},
    };

    async fn job(socket: &mut WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>) -> Value {
        loop {
            match tokio::time::timeout(Duration::from_secs(6), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
            {
                Message::Text(data) => return serde_json::from_str(&data).unwrap(),
                Message::Ping(_) => socket.flush().await.unwrap(),
                other => panic!("unexpected frame {other:?}"),
            }
        }
    }
    let state = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let cli = || {
        command(
            &state.path().join("state"),
            &format!("http://127.0.0.1:{port}"),
        )
    };
    let start = || launch(cli().args(["serve", "--port", &port.to_string()]));
    let ready = || cli().arg("threads").output().unwrap().status.success();
    let gateway = start();
    wait(ready);
    let file = state.path().join("worker-token");
    let grant = output(cli().args(["pair", "--role", "worker", "--out"]).arg(&file));
    let worker = grant["device"].as_str().unwrap();
    let bearer = std::fs::read_to_string(file).unwrap();
    let socket = || async {
        let mut r = format!("ws://127.0.0.1:{port}/v1/worker?edits=true&receipts=true")
            .into_client_request()
            .unwrap();
        r.headers_mut().insert(
            "Authorization",
            format!("Bearer {}", bearer.trim()).parse().unwrap(),
        );
        connect_async(r).await.unwrap().0
    };
    let mut writer = socket().await;
    wait(|| output(cli().arg("workers")).to_string().contains(worker));
    let target = state.path().join("doc");
    std::fs::write(&target, "before").unwrap();
    let response = output(cli().args([
        "chat",
        "--worker",
        worker,
        "--detach",
        r#"/replace {"path":"doc","old":"before","new":"after"}"#,
    ]));
    let run = response["run"].as_str().unwrap();
    let read = job(&mut writer).await;
    assert_eq!(read["op"]["op"], "read");
    writer
        .send(Message::Text(
            json!({"id":read["id"],"result":{"Ok":"before"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let thread = || output(cli().arg("threads"))[0].clone();
    wait(|| thread()["state"] == "approval");
    output(cli().args(["approve", thread()["approval"].as_str().unwrap()]));
    let write = job(&mut writer).await;
    assert_eq!(write["op"]["op"], "apply");
    let operation = write["id"].as_str().unwrap();
    std::fs::write(&target, write["op"]["contents"].as_str().unwrap()).unwrap();
    drop(gateway);
    drop(writer);
    let _restarted = start();
    wait(ready);
    assert_eq!(thread()["state"], "failed");
    assert_eq!(
        output(cli().args(["reconcile", run]))["effects"][0]["state"],
        "unknown"
    );

    let mut journal = socket().await;
    wait(|| output(cli().arg("workers")).to_string().contains(worker));
    let check = || {
        Process(
            cli()
                .args(["reconcile", run])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    };
    for (sha, state) in [
        ("garbled".into(), "unknown"),
        (format!("{:x}", Sha256::digest(b"after")), "confirmed"),
    ] {
        let mut check = check();
        let query = job(&mut journal).await;
        assert_eq!(query["op"], json!({"op":"receipt","operation":operation}));
        let lookup = json!({"state":"applied","sha256":sha}).to_string();
        journal
            .send(Message::Text(
                json!({"id":query["id"],"result":{"Ok":lookup}})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        let mut buf = String::new();
        std::io::Read::read_to_string(&mut check.0.stdout.take().unwrap(), &mut buf).unwrap();
        assert!(check.0.wait().unwrap().success());
        assert_eq!(
            serde_json::from_str::<Value>(&buf).unwrap()["effects"][0]["state"],
            state
        );
    }
    assert_eq!(
        output(cli().args(["reconcile", run]))["effects"][0]["state"],
        "confirmed"
    );
    let events = output(cli().args(["log", "main"]));
    assert_eq!(
        events
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "recovered_receipt")
            .count(),
        1
    );
    assert_eq!(thread()["state"], "failed");
    assert_eq!(std::fs::read_to_string(target).unwrap(), "after");
}

#[test]
fn cancelling_a_running_check_releases_the_worker() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::Builder::new()
        .prefix("cancel-check-")
        .tempdir()
        .unwrap();
    std::fs::write(root.path().join("doc"), "fixture").unwrap();
    let config = state.path().join("check.json");
    std::fs::write(&config, r#"["/usr/bin/sleep","9"]"#).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("state"), &url);
    let _gateway = launch(cli().args(["serve", "--port", &port.to_string()]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let token = state.path().join("token");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let id = grant["device"].as_str().unwrap();
    let mut worker = Process(
        cli()
            .env("MEOWFIK_TOKEN_FILE", token)
            .args(["worker", "--root"])
            .arg(root.path())
            .arg("--check-config")
            .arg(config)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    wait(|| {
        worker.0.try_wait().unwrap().is_some()
            || output(cli().arg("workers")).to_string().contains(id)
    });
    if worker.0.try_wait().unwrap().is_some() {
        let mut error = String::new();
        std::io::Read::read_to_string(&mut worker.0.stderr.take().unwrap(), &mut error).unwrap();
        assert!(error.contains("Bubblewrap"), "{error}");
        eprintln!("Running-check test requires Bubblewrap: {error}");
        return;
    }
    let started = output(cli().args(["chat", "--detach", "--worker", id, "/check"]));
    let run = started["run"].as_str().unwrap();
    let status = || output(cli().arg("threads"))[0].clone();
    wait(|| status()["state"] == "approval");
    output(cli().args(["approve", status()["approval"].as_str().unwrap()]));
    wait(|| status()["state"] == "executing");
    sleep(Duration::from_millis(300));
    let t = Instant::now();
    output(cli().args(["cancel", run]));
    assert_eq!(status()["state"], "cancelled");
    assert!(chat(cli().args(["chat", "--worker", id, "/read doc"])).contains("fixture"));
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "check did not release worker promptly"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn output_budget_holds_missing_usage_through_restart() {
    use axum::{Json, Router, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/chat", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let route_count = calls.clone();
    let router=Router::new().route("/chat",post(move |headers:axum::http::HeaderMap,Json(body):Json<Value>|{
        let route_count=route_count.clone();
        async move {
            assert!(!headers.contains_key("authorization"));
            match route_count.fetch_add(1,Ordering::SeqCst) {
                0=>{
                    assert_eq!(body["max_tokens"],4);
                    concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"okay\"},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3}}\n\n",
                        "data: [DONE]\n\n"
                    )
                }
                1=>{
                    assert_eq!(body["max_tokens"],2);
                    "data: {\"choices\":[{\"delta\":{\"content\":\"interrupted\"},\"finish_reason\":null}]}\n\n"
                }
                _=>panic!("exhausted budget reached provider")
            }
        }
    }));
    let mock = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&home.path().join("state"), &url);
    let start = || {
        launch(cli().args([
            "serve",
            "--port",
            &port.to_string(),
            "--provider",
            "custom",
            "--endpoint",
            &endpoint,
            "--model",
            "fixture",
            "--no-api-key",
            "--max-output-tokens",
            "4",
            "--daily-output-tokens",
            "5",
        ]))
    };
    let gateway = start();
    let ready = || cli().arg("threads").output().unwrap().status.success();
    wait(ready);
    assert!(chat(cli().args(["chat", "first"])).contains("okay"));
    assert_eq!(output(cli().arg("usage"))["output_remaining"], 2);
    assert!(
        !cli()
            .args(["chat", "second"])
            .output()
            .unwrap()
            .status
            .success()
    );
    drop(gateway);
    let _restarted = start();
    wait(ready);
    let usage = output(cli().arg("usage"));
    assert_eq!(usage["output_reported"], 3);
    assert_eq!(usage["output_reserved"], 2);
    assert_eq!(usage["output_remaining"], 0);
    assert_eq!(usage["requests"], 2);
    let blocked = cli().args(["chat", "third"]).output().unwrap();
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stdout).contains("token budget exhausted"));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    mock.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inference_spend_reserves_across_concurrent_turns_cancellation_and_restart() {
    use axum::{Json, Router, body::Body, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/chat", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let provider_calls = calls.clone();
    let closed = Arc::new(AtomicBool::new(false));
    let stream_closed = closed.clone();
    struct StreamEnd(Arc<AtomicBool>);
    impl Drop for StreamEnd {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let router = Router::new().route("/chat", post(move |Json(body): Json<Value>| {
        let index = provider_calls.fetch_add(1, Ordering::SeqCst);
        let stream_closed = stream_closed.clone();
        async move {
            if index == 0 {
                assert_eq!(body["max_tokens"], 4);
                return Body::from(concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"settled\"},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
                    "data: [DONE]\n\n"
                ));
            }
            assert_eq!(index, 1, "a rejected run reached the provider");
            assert_eq!(body["max_tokens"], 3);
            let first = futures_util::stream::once(async {
                Ok::<_, std::convert::Infallible>("data: {\"choices\":[{\"delta\":{\"content\":\"waiting\"}}]}\n\n")
            });
            use futures_util::StreamExt;
            let stream_end = StreamEnd(stream_closed);
            let pending = futures_util::stream::once(async move {
                let _stream_end = stream_end;
                std::future::pending::<Result<&str, std::convert::Infallible>>().await
            });
            Body::from_stream(first.chain(pending))
        }
    }));
    let mock = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("providers.toml");
    std::fs::write(
        &config,
        format!(
            r#"
[profiles.default]
provider = "custom"
endpoint = "{endpoint}"
model = "fixture"
no_api_key = true
max_output_tokens = 4
daily_spend_microusd = 24

[profiles.default.pricing]
input_token_ceiling = 10
input_microusd_per_million = 1000000
output_microusd_per_million = 2000000
"#
        ),
    )
    .unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&home.path().join("state"), &url);
    let launch_gateway = || {
        launch(
            cli()
                .args(["serve", "--port", &port.to_string(), "--inference-config"])
                .arg(&config),
        )
    };
    let gateway = launch_gateway();
    let ready = || cli().arg("threads").output().unwrap().status.success();
    wait(ready);
    let usage = || output(cli().arg("usage"));
    assert!(chat(cli().args(["chat", "first"])).contains("settled"));
    assert_eq!(usage()["cost_estimated_microusd"], 7);
    assert_eq!(usage()["cost_remaining_microusd"], 17);
    let second = output(cli().args(["chat", "--thread", "waiting", "--detach", "second"]));
    let run = second["run"].as_str().unwrap();
    wait(|| {
        output(cli().args(["log", "waiting"]))
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "delta" && event["data"] == "waiting")
    });
    assert_eq!(usage()["cost_reserved_microusd"], 16);
    let assert_rejected = || {
        let blocked = cli()
            .args(["chat", "--thread", "other", "blocked"])
            .output()
            .unwrap();
        assert!(!blocked.status.success());
        assert!(String::from_utf8_lossy(&blocked.stdout).contains("spend budget exhausted"));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    };
    assert_rejected();
    output(cli().args(["cancel", run]));
    wait(|| closed.load(Ordering::SeqCst));
    assert_eq!(usage()["cost_reserved_microusd"], 16);
    drop(gateway);
    let _restored = launch_gateway();
    wait(ready);
    assert_eq!(usage()["cost_remaining_microusd"], 1);
    assert_rejected();
    let cost = chat(cli().args(["chat", "/cost"]));
    assert!(cost.contains("Estimated $0.000007 · held $0.000016"));
    mock.abort();
}

#[test]
fn acp_uses_scoped_worker_and_gateway_approvals() {
    use std::io::{BufRead, BufReader, Write};
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::Builder::new()
        .prefix("acp-fixture-")
        .tempdir()
        .unwrap();
    let target = root.path().join("doc");
    std::fs::write(&target, "before").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("state"), &url);
    let _gateway = launch(cli().args(["serve", "--port", &port.to_string()]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let token = state.path().join("worker");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let worker = grant["device"].as_str().unwrap();
    let _worker = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", token)
            .args(["worker", "--allow-edits", "--root"])
            .arg(root.path()),
    );
    wait(|| output(cli().arg("workers")).to_string().contains(worker));
    let open_bridge = || {
        Process(
            cli()
                .args(["acp", "--worker", worker, "--root"])
                .arg(root.path())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    };
    let mut bridge = open_bridge();
    let mut input = bridge.0.stdin.take().unwrap();
    let stdout = bridge.0.stdout.take().unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if sender
                .send(serde_json::from_str::<Value>(&line.unwrap()).unwrap())
                .is_err()
            {
                break;
            }
        }
    });
    let mut send = |v: Value| writeln!(input, "{v}").unwrap();
    let next = || receiver.recv_timeout(Duration::from_secs(6)).unwrap();
    let rpc = |id, method: &str, params: Value| json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
    send(rpc(1, "initialize", json!({"protocolVersion":1})));
    assert_eq!(next()["result"]["protocolVersion"], 1);
    send(rpc(
        2,
        "session/new",
        json!({"cwd":state.path(),"mcpServers":[]}),
    ));
    assert_eq!(next()["error"]["code"], -32602);
    send(rpc(
        3,
        "session/new",
        json!({"cwd":root.path(),"mcpServers":[]}),
    ));
    let session = next()["result"]["sessionId"].as_str().unwrap().to_owned();
    let request = |id, old, new| {
        rpc(
            id,
            "session/prompt",
            json!({"sessionId":session,"prompt":[
                {"type":"text","text":format!("/replace {}",json!({"path":"doc","old":old,"new":new}))}
            ]}),
        )
    };
    send(request(4, "before", "after"));
    let await_approval = || {
        let t = Instant::now();
        loop {
            let frame = next();
            if frame["params"]["update"]["content"]["text"]
                .as_str()
                .is_some_and(|text| text.contains("Approval required"))
            {
                let threads = output(cli().arg("threads"));
                assert_eq!(threads[0]["thread"], session);
                return threads[0]["approval"].as_str().unwrap().to_owned();
            }
            assert!(t.elapsed() < Duration::from_secs(6));
        }
    };
    let permit = await_approval();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "before");
    output(cli().args(["approve", &permit]));
    loop {
        let frame = next();
        if frame["id"] == 4 {
            assert_eq!(frame["result"]["stopReason"], "end_turn", "{frame}");
            break;
        }
    }
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "after");
    send(request(5, "after", "wrong"));
    let permit = await_approval();
    send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}));
    loop {
        let frame = next();
        if frame["id"] == 5 {
            assert_eq!(frame["result"]["stopReason"], "cancelled", "{frame}");
            break;
        }
    }
    assert!(
        !cli()
            .args(["approve", &permit])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(std::fs::read_to_string(target).unwrap(), "after");
    drop(bridge);
    reader.join().unwrap();
    let mut bridge = open_bridge();
    let mut stdin = bridge.0.stdin.take().unwrap();
    let mut stdout = BufReader::new(bridge.0.stdout.take().unwrap());
    let mut next = || {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };
    writeln!(
        stdin,
        "{}",
        rpc(6, "initialize", json!({"protocolVersion":1}))
    )
    .unwrap();
    assert_eq!(next()["result"]["agentCapabilities"]["loadSession"], true);
    writeln!(
        stdin,
        "{}",
        rpc(7, "session/list", json!({"cwd":root.path()}))
    )
    .unwrap();
    assert_eq!(next()["result"]["sessions"][0]["sessionId"], session);
    writeln!(
        stdin,
        "{}",
        rpc(
            8,
            "session/load",
            json!({"sessionId":session,"cwd":root.path(),"mcpServers":[]})
        )
    )
    .unwrap();
    let mut restored = false;
    loop {
        let frame = next();
        if frame["id"] == 8 {
            assert!(frame.get("result").is_some(), "{frame}");
            break;
        }
        if frame["params"]["update"]["sessionUpdate"] == "agent_message_chunk" {
            restored |= frame["params"]["update"]["content"]["text"]
                .as_str()
                .unwrap_or_default()
                .contains("Updated doc");
        }
    }
    assert!(restored);
    writeln!(
        stdin,
        "{}",
        rpc(
            9,
            "session/resume",
            json!({"sessionId":session,"cwd":root.path()})
        )
    )
    .unwrap();
    assert_eq!(next()["id"], 9);
}

#[test]
fn memory_migrates_and_requires_the_current_thread_and_revision() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("state");
    std::fs::DirBuilder::new().create(&dir).unwrap();
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    {
        let db = rusqlite::Connection::open(dir.join("gateway.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE VIRTUAL TABLE memory USING fts5(thread UNINDEXED,fact);
            INSERT INTO memory(rowid,thread,fact) VALUES (7,'main','board is x86');
            PRAGMA user_version=4;",
        )
        .unwrap();
    }
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&dir, &url);
    let start = || launch(cli().args(["serve", "--port", &port.to_string()]));
    let ready = || cli().arg("threads").output().unwrap().status.success();
    let gateway = start();
    wait(ready);
    assert!(chat(cli().args(["chat", "/memory"])).contains(r#""revision":1"#));
    assert!(
        !cli()
            .args(["chat", "--thread", "other", "/correct 7 1 board is fake"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(chat(cli().args(["chat", "/correct 7 1 board is ARM64"])).contains("revision 2"));
    assert!(
        !cli()
            .args(["chat", "/correct 7 1 board is stale"])
            .output()
            .unwrap()
            .status
            .success()
    );
    drop(gateway);
    let _restarted = start();
    wait(ready);
    let recalled = chat(cli().args(["chat", "/recall board"]));
    assert!(recalled.contains("board is ARM64") && recalled.contains(r#""revision":2"#));
    assert!(!chat(cli().args(["chat", "--thread", "other", "/recall board"])).contains("ARM64"));
    chat(cli().args(["chat", "/forget 7"]));
    assert!(chat(cli().args(["chat", "/remember new board fact"])).contains("fact #8"));
    assert!(
        !cli()
            .args(["chat", "/correct 7 2 old board"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn reviewed_undo_survives_worker_restart_and_protects_later_edits() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::Builder::new()
        .prefix("undo-fixture-")
        .tempdir()
        .unwrap();
    let target = root.path().join("doc");
    let unrelated = root.path().join("local-notes");
    std::fs::write(&target, "original").unwrap();
    std::fs::write(&unrelated, "keep my local work").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("state"), &url);
    let _gateway = launch(cli().args(["serve", "--port", &port.to_string()]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let token = state.path().join("worker");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let worker = grant["device"].as_str().unwrap();
    let launch_worker = || {
        launch(
            cli()
                .env("MEOWFIK_TOKEN_FILE", &token)
                .args(["worker", "--allow-edits", "--checkpoints", "--root"])
                .arg(root.path()),
        )
    };
    let local_worker = launch_worker();
    let connected = || output(cli().arg("workers")).to_string().contains(worker);
    wait(connected);
    let run = |thread: &str, text: &str| {
        output(cli().args([
            "chat", "--detach", "--thread", thread, "--worker", worker, text,
        ]))
    };
    let approve = |run: &str| {
        let status = || {
            output(cli().arg("threads"))
                .as_array()
                .unwrap()
                .iter()
                .find(|thread| thread["run"] == run)
                .unwrap()
                .clone()
        };
        wait(|| status()["state"] == "approval");
        output(cli().args(["approve", status()["approval"].as_str().unwrap()]));
        wait(|| status()["state"] == "completed");
    };
    let result = run(
        "main",
        r#"/replace {"path":"doc","old":"original","new":"edited"}"#,
    );
    approve(result["run"].as_str().unwrap());
    let events = output(cli().args(["log", "main"]));
    let receipt = events
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["kind"] == "receipt")
        .unwrap();
    let request = format!("/undo {}", receipt["data"]["operation"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "edited");
    drop(local_worker);
    wait(|| !connected());
    let _restarted = launch_worker();
    wait(connected);

    assert!(
        !cli()
            .args(["chat", "--thread", "other", "--worker", worker, &request])
            .output()
            .unwrap()
            .status
            .success()
    );
    std::fs::write(&target, "edited externally").unwrap();
    assert!(
        !cli()
            .args(["chat", "--worker", worker, &request])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "edited externally"
    );
    std::fs::write(&target, "edited").unwrap();
    let restore = run("main", &request);
    approve(restore["run"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(target).unwrap(), "original");
    assert_eq!(
        std::fs::read_to_string(unrelated).unwrap(),
        "keep my local work"
    );
}

#[test]
fn patch_checks_every_file_before_writing_and_records_separate_receipts() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::Builder::new()
        .prefix("patch-fixture-")
        .tempdir()
        .unwrap();
    let left = root.path().join("left.txt");
    let right = root.path().join("right.txt");
    std::fs::write(&left, "left before").unwrap();
    std::fs::write(&right, "right before").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("state"), &url);
    let _gateway = launch(cli().args(["serve", "--port", &port.to_string()]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let token = state.path().join("worker");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let worker = grant["device"].as_str().unwrap();
    let _worker = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", token)
            .args(["worker", "--allow-edits", "--root"])
            .arg(root.path()),
    );
    wait(|| output(cli().arg("workers")).to_string().contains(worker));
    let patch = format!(
        "/patch {}",
        json!([
            {"path":"left.txt","old":"before","new":"after"},
            {"path":"right.txt","old":"before","new":"after"}
        ])
    );
    let thread = || output(cli().arg("threads"))[0].clone();
    let review = || {
        output(cli().args(["chat", "--detach", "--worker", worker, &patch]));
        wait(|| thread()["state"] == "approval");
        thread()["approval"].as_str().unwrap().to_owned()
    };
    let stale = review();
    std::fs::write(&right, "edited externally").unwrap();
    output(cli().args(["approve", &stale]));
    wait(|| thread()["state"] == "failed");
    assert_eq!(std::fs::read_to_string(&left).unwrap(), "left before");
    assert_eq!(
        std::fs::read_to_string(&right).unwrap(),
        "edited externally"
    );
    let failure = output(cli().args(["log", "main"]));
    assert!(failure.as_array().unwrap().iter().any(|e| {
        e["kind"] == "failed"
            && e["data"]
                .as_str()
                .unwrap()
                .contains("patch stopped before writing")
    }));

    std::fs::write(&right, "right before").unwrap();
    let fresh = review();
    output(cli().args(["approve", &fresh]));
    wait(|| thread()["state"] == "completed");
    assert_eq!(std::fs::read_to_string(left).unwrap(), "left after");
    assert_eq!(std::fs::read_to_string(right).unwrap(), "right after");
    let events = output(cli().args(["log", "main"]));
    let receipts = events
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "receipt")
        .collect::<Vec<_>>();
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[0]["data"]["path"], "left.txt");
    assert_eq!(receipts[1]["data"]["path"], "right.txt");
    assert_ne!(
        receipts[0]["data"]["operation"],
        receipts[1]["data"]["operation"]
    );
}

#[test]
fn mcp_namespaces_route_approved_calls_to_distinct_servers() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("paged.sh");
    fs::write(&script,r#"set -eu
while read -r line; do
case "$line" in
 *'"method":"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"fixture","version":"1"}}}';;
 *'"method":"notifications/initialized"'*) ;;
 *'"method":"tools/list"'*'"cursor":"second"'*) echo '{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"echo","inputSchema":{"type":"object"}}]}}';;
 *'"method":"tools/list"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[],"nextCursor":"second"}}';;
 *'"method":"tools/call"'*) echo "$line" >> "$1"; echo '{"jsonrpc":"2.0","id":6,"result":{"content":[{"type":"text","text":"ok"}]}}';;
 *) exit 2;;
esac
done"#).unwrap();
    let config = |name: &str| {
        let path = tmp.path().join(format!("{name}.json"));
        let marker = tmp.path().join(name);
        fs::write(
            &path,
            json!({"namespace":name,"command":"/bin/sh","args":[script,marker],"allow":["echo"]})
                .to_string(),
        )
        .unwrap();
        (path, marker)
    };
    let (alpha, alpha_marker) = config("alpha");
    let (beta, beta_marker) = config("beta");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&tmp.path().join("state"), &url);
    let _server = launch(
        cli()
            .args(["serve", "--port", &port.to_string(), "--mcp"])
            .arg(alpha)
            .arg("--mcp")
            .arg(beta),
    );
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let catalog = chat(cli().args(["chat", "/mcp"]));
    assert!(catalog.contains("mcp_alpha__echo") && catalog.contains("mcp_beta__echo"));
    let check = |tool: &str, marker: &Path| {
        output(cli().args(["chat", "--detach", &format!("/mcp {tool}.echo {{}}")]));
        let status = || output(cli().arg("threads"))[0].clone();
        wait(|| status()["state"] == "approval");
        assert!(!marker.exists());
        output(cli().args(["approve", status()["approval"].as_str().unwrap()]));
        wait(|| status()["state"] == "completed");
        let command = fs::read_to_string(marker).unwrap();
        assert_eq!(command.lines().count(), 1);
        assert_eq!(
            serde_json::from_str::<Value>(&command).unwrap()["params"]["name"],
            "echo"
        );
    };
    check("alpha", &alpha_marker);
    assert!(!beta_marker.exists());
    check("beta", &beta_marker);
    assert!(
        !cli()
            .args(["chat", "/mcp echo {}"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn worker_reconnects_with_no_job_replay_and_stops_on_revocation() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::Builder::new()
        .prefix("worker-reconnect-")
        .tempdir()
        .unwrap();
    std::fs::write(root.path().join("doc"), "fixture").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("state"), &url);
    let start = || launch(cli().args(["serve", "--port", &port.to_string()]));
    let ready = || cli().arg("threads").output().unwrap().status.success();
    let gateway = start();
    wait(ready);
    let token = state.path().join("worker");
    let grant = output(
        cli()
            .args(["pair", "--role", "worker", "--out"])
            .arg(&token),
    );
    let id = grant["device"].as_str().unwrap();
    let mut worker = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", token)
            .args(["worker", "--reconnect", "--search", "--root"])
            .arg(root.path()),
    );
    let connected = || {
        cli().arg("workers").output().is_ok_and(|output| {
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains(id)
        })
    };
    wait(connected);
    assert!(chat(cli().args(["chat", "--worker", id, "/read doc"])).contains("fixture"));
    let found = chat(cli().args(["chat", "--worker", id, "/search fixture"]));
    assert!(found.contains(r#""path":"doc""#) && found.contains(r#""line":1"#));
    let before = output(cli().args(["log", "main"]));
    drop(gateway);
    let _restarted = start();
    wait(ready);
    wait(connected);
    assert_eq!(output(cli().args(["log", "main"])), before);
    assert!(chat(cli().args(["chat", "--worker", id, "/read doc"])).contains("fixture"));
    output(cli().args(["revoke", id]));
    wait(|| worker.0.try_wait().unwrap().is_some());
}

#[test]
fn backup_restores_live_gateway_state_without_overwriting() {
    use std::os::unix::fs::MetadataExt;
    let fixture = tempfile::tempdir().unwrap();
    let original = fixture.path().join("original");
    let restored = fixture.path().join("restored");
    let snapshot = fixture.path().join("gateway-backup.sqlite3");
    let reserve_port = || {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };
    let port = reserve_port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&original, &url);
    let _gateway = launch(cli().args(["serve", "--port", &port.to_string()]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    chat(cli().args(["chat", "/remember board from snapshot"]));
    output(cli().args(["backup", "--out"]).arg(&snapshot));
    assert_eq!(std::fs::metadata(&snapshot).unwrap().mode() & 0o777, 0o600);
    assert!(
        !cli()
            .args(["backup", "--out"])
            .arg(&snapshot)
            .output()
            .unwrap()
            .status
            .success()
    );
    chat(cli().args(["chat", "/remember board after snapshot"]));

    let restore = || command(&restored, &url);
    output(restore().args(["restore", "--from"]).arg(&snapshot));
    assert!(
        !restore()
            .args(["restore", "--from"])
            .arg(&snapshot)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!restored.join("operator.token").exists());
    output(
        restore()
            .args(["pair", "--role", "operator", "--out"])
            .arg(restored.join("operator.token")),
    );
    let second_port = reserve_port();
    let second_url = format!("http://127.0.0.1:{second_port}");
    let second = || command(&restored, &second_url);
    let _restarted = launch(second().args(["serve", "--port", &second_port.to_string()]));
    wait(|| second().arg("threads").output().unwrap().status.success());
    let facts = chat(second().args(["chat", "/recall board"]));
    assert!(facts.contains("board from snapshot"));
    assert!(!facts.contains("board after snapshot"));
}

#[test]
fn web_fetch_requires_an_enrolled_origin_and_an_approved_url() {
    let state = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&state.path().join("state"), &url);
    let _gateway = launch(cli().args([
        "serve",
        "--port",
        &port.to_string(),
        "--web-origin",
        "https://example.org",
    ]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    assert!(
        !cli()
            .args(["chat", "/fetch https://not-registered.invalid/"])
            .output()
            .unwrap()
            .status
            .success()
    );
    output(cli().args([
        "chat",
        "--detach",
        "/fetch https://example.org/docs?q=fixture",
    ]));
    let status = || output(cli().arg("threads"))[0].clone();
    wait(|| status()["state"] == "approval");
    let permit = status()["approval"].as_str().unwrap().to_owned();
    let events = output(cli().args(["log", "main"]));
    let approval = events
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["kind"] == "approval")
        .unwrap();
    assert_eq!(
        approval["data"]["path"],
        "https://example.org/docs?q=fixture"
    );
    output(cli().args(["deny", &permit]));
    assert_eq!(status()["state"], "denied");
    let events = output(cli().args(["log", "main"]));
    assert!(
        !events
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "receipt")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_creates_reviewed_file_and_parent_integrates_without_overwriting_a_race() {
    use axum::{Json, Router, routing::post};
    let api = Router::new().route("/model", post(|Json(body): Json<Value>| async move {
        let last = body["messages"].as_array().unwrap().last().unwrap();
        let (delta, finish) = if last["role"] == "tool" {
            assert!(last["content"].as_str().unwrap().contains("Created new.txt"));
            (json!({"content":"Created the requested file"}), "stop")
        } else {
            assert!(body["tools"].as_array().unwrap().iter().any(|tool| tool["function"]["name"] == "create"));
            (json!({"tool_calls":[{"index":0,"id":"make-file","function":{"name":"create",
                "arguments":json!({"path":"new.txt","contents":"hello from child\n"}).to_string()}}]}), "tool_calls")
        };
        format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[{"delta":delta,"finish_reason":finish}]}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let model = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let temp = tempfile::Builder::new()
        .prefix("create-workflow-")
        .tempdir()
        .unwrap();
    let root = temp.path().join("primary");
    let under = temp.path().join("children");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&under).unwrap();
    git_fixture(&root, &["init", "-b", "main"]);
    git_fixture(&root, &["commit", "--allow-empty", "-m", "Initialize"]);
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&temp.path().join("state"), &url);
    output(
        cli()
            .args(["worktree", "add", "feature", "--root"])
            .arg(&root)
            .arg("--under")
            .arg(&under),
    );
    let _gateway = launch(cli().args([
        "serve",
        "--port",
        &port,
        "--model",
        "fixture",
        "--endpoint",
        &endpoint,
        "--no-api-key",
        "--max-steps",
        "2",
    ]));
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let pair = |name| {
        let token = temp.path().join(name);
        let device = output(
            cli()
                .args(["pair", "--role", "worker", "--out"])
                .arg(&token),
        )["device"]
            .as_str()
            .unwrap()
            .to_owned();
        (device, token)
    };
    let (primary, token) = pair("primary.token");
    let _primary = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", token)
            .args(["worker", "--allow-edits", "--root"])
            .arg(&root)
            .arg("--worktree-parent")
            .arg(&under),
    );
    let (_, token) = pair("child.token");
    let child_root = under.join("feature");
    let _child = launch(
        cli()
            .env("MEOWFIK_TOKEN_FILE", token)
            .args(["worker", "--allow-edits", "--git-inspect", "--root"])
            .arg(&child_root)
            .arg("--git-common-dir")
            .arg(root.join(".git")),
    );
    wait(|| output(cli().arg("workers")).as_array().unwrap().len() == 2);
    let begin = |text: &str| {
        output(cli().args([
            "chat", "--thread", "parent", "--worker", &primary, "--detach", text,
        ]))["run"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let event = |thread: &str, run: &str, kind: &str| {
        let mut found = None;
        wait(|| {
            found = output(cli().args(["log", thread]))
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["run"] == run && row["kind"] == kind)
                .cloned();
            found.is_some()
        });
        found.unwrap()["data"].clone()
    };
    let confirm = |review: &Value| {
        output(cli().args(["approve", review["id"].as_str().unwrap()]));
    };
    let denied = begin(r#"/create {"path":"denied.txt","contents":"rejected"}"#);
    let review = event("parent", &denied, "approval");
    output(cli().args(["deny", review["id"].as_str().unwrap()]));
    event("parent", &denied, "denied");
    assert!(!root.join("denied.txt").exists());
    let parent = begin("/delegate auto Create the fixture file");
    confirm(&event("parent", &parent, "approval"));
    let child = event("parent", &parent, "child_started");
    let thread = child["thread"].as_str().unwrap();
    let child_run = child["run"].as_str().unwrap();
    let review = event(thread, child_run, "approval");
    assert_eq!(review["base"], "absent");
    assert!(
        review["diff"]
            .as_str()
            .unwrap()
            .contains("+hello from child")
    );
    assert!(!child_root.join("new.txt").exists());
    confirm(&review);
    event("parent", &parent, "completed");
    assert_eq!(
        std::fs::read_to_string(child_root.join("new.txt")).unwrap(),
        "hello from child\n"
    );
    let integrate = || begin(&format!("/integrate {child_run}"));
    let stale = integrate();
    let review = event("parent", &stale, "approval");
    std::fs::write(root.join("new.txt"), "concurrent owner edit").unwrap();
    confirm(&review);
    event("parent", &stale, "failed");
    assert_eq!(
        std::fs::read_to_string(root.join("new.txt")).unwrap(),
        "concurrent owner edit"
    );
    std::fs::remove_file(root.join("new.txt")).unwrap();
    let merged = integrate();
    confirm(&event("parent", &merged, "approval"));
    event("parent", &merged, "completed");
    assert_eq!(
        std::fs::read_to_string(root.join("new.txt")).unwrap(),
        "hello from child\n"
    );
    let again = integrate();
    assert!(
        event("parent", &again, "completed")
            .as_str()
            .unwrap()
            .contains("already contains")
    );
    model.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discovered_model_selection_reaches_inference_and_persists() {
    use axum::{
        Json, Router,
        routing::{get, post},
    };
    let app = Router::new()
        .route("/v1/models", get(|| async { Json(json!({"data":[{"id":"configured"},{"id":"vendor/ember:free"}]})) }))
        .route("/v1/chat/completions", post(|Json(body): Json<Value>| async move {
            assert_eq!(body["model"], "vendor/ember:free");
            format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[{"delta":{"content":"selected discovered model"},"finish_reason":"stop"}]}))
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let mock = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("state");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let url = format!("http://127.0.0.1:{port}");
    let cli = || command(&home, &url);
    let start = || {
        launch(cli().args([
            "serve",
            "--port",
            &port,
            "--endpoint",
            &endpoint,
            "--model",
            "configured",
            "--no-api-key",
        ]))
    };
    let mut gateway = start();
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let catalog = output(cli().args(["model", "list"]));
    let name = catalog["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["model"] == "vendor/ember:free")
        .unwrap()["profile"]
        .as_str()
        .unwrap()
        .to_owned();
    let selected = output(cli().args(["model", "use", &name]));
    assert_eq!(selected["active"]["model"], "vendor/ember:free");
    let response = cli().args(["chat", "Hello"]).output().unwrap();
    assert!(response.status.success());
    assert!(String::from_utf8_lossy(&response.stdout).contains("selected discovered model"));
    gateway.0.kill().unwrap();
    gateway.0.wait().unwrap();
    gateway = start();
    wait(|| cli().arg("threads").output().unwrap().status.success());
    let selected = output(cli().args(["model", "list"]));
    assert_eq!(selected["active"]["model"], "vendor/ember:free");
    assert_eq!(selected["stale"], false);
    drop(gateway);
    mock.abort();
}
