use super::*;
use crate::harness::Reply as WorkerReply;
use axum::{Json, Router, routing::post};
use clap::Parser;
use client::{Client, Socket, receive};
use futures_util::SinkExt;
use tokio::{net::TcpListener, process::Command, task::JoinSet};
use tokio_tungstenite::tungstenite::Message;

const ORIGIN: &str = "https://release-fixture.example";
const PAGE: &str = "https://release-fixture.example/builds.html";
const ARM64_LINK: &str = "https://release-fixture.example/artifacts/linux-arm64.tar.gz";
const THREAD: &str = "release-search";

#[derive(Parser)]
struct GatewayOptions {
    #[command(flatten)]
    serve: gateway::ServeOptions,
}

fn loopback() -> Result<std::net::SocketAddr> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?)
}

async fn release_site(path: &Path) -> Result<(tokio::process::Child, reqwest::Client)> {
    std::fs::write(
        path.join("builds.html"),
        r#"<!doctype html><html lang="en"><body>
<h1>Linux release builds</h1>
<label>Filter builds <input type="search"></label>
<h2 id="status">Select a platform</h2>
<p id="counter">Filter events 0</p>
<a hidden id="arm64" href="https://release-fixture.example/artifacts/linux-arm64.tar.gz">ARM64 download</a>
<a hidden id="x86" href="https://release-fixture.example/artifacts/linux-x86_64.tar.gz">x86_64 download</a>
<script>
let inputs = 0
document.querySelector('input').addEventListener('input', ({ target }) => {
  document.getElementById('status').textContent = target.value + ' results'
  document.getElementById('counter').textContent = 'Filter events ' + ++inputs
  document.getElementById('arm64').hidden = target.value !== 'ARM64'
  document.getElementById('x86').hidden = target.value !== 'x86_64'
})
</script></body></html>"#,
    )?;
    let tls = tempfile::tempdir()?;
    let cert = tls.path().join("fixture.pem");
    let key = tls.path().join("fixture-key.pem");
    let generated = Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=release-fixture.example",
            "-addext",
            "subjectAltName=DNS:release-fixture.example",
            "-addext",
            "basicConstraints=critical,CA:FALSE",
            "-keyout",
        ])
        .arg(&key)
        .arg("-out")
        .arg(&cert)
        .output()
        .await?;
    ensure!(
        generated.status.success(),
        "test certificate creation failed"
    );
    let address = loopback()?;
    let mut server = Command::new("openssl")
        .args([
            "s_server",
            "-quiet",
            "-WWW",
            "-accept",
            &address.to_string(),
            "-cert",
        ])
        .arg(&cert)
        .arg("-key")
        .arg(&key)
        .current_dir(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()?;
    let transport = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .resolve("release-fixture.example", address)
        .add_root_certificate(reqwest::Certificate::from_pem(&std::fs::read(cert)?)?)
        .build()?;
    let document = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match transport.get(PAGE).send().await {
                Ok(response) => {
                    return response
                        .error_for_status()?
                        .text()
                        .await
                        .map_err(anyhow::Error::from);
                }
                Err(error) if server.try_wait()?.is_some() => return Err(error.into()),
                Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
            }
        }
    })
    .await?
    .context("release site setup")?;
    ensure!(
        document.contains("Linux release builds"),
        "unexpected release fixture"
    );
    Ok((server, transport))
}

async fn browser_worker(
    mut socket: Socket,
    browser: Browser,
    transport: reqwest::Client,
) -> Result<()> {
    let mut retained: Option<LiveSession> = None;
    loop {
        let WorkerFrame::Job(Job { id, op }) = receive(&mut socket).await? else {
            continue;
        };
        let result: Result<String> = async {
            match op {
                Op::NavigateInspect { url } => browser.inspect_navigation(&url),
                Op::BrowserOpen { url, thread } if url == PAGE && retained.is_none() => {
                    let site = Site::new(reqwest::Url::parse(&url)?, transport.clone());
                    let (page, initial) = browser.start_page(site, true).await?;
                    let (live, response) = LiveSession::attach(page, initial, &url, &thread)?;
                    retained = Some(live);
                    Ok(response)
                }
                Op::BrowserSession {
                    thread,
                    device,
                    session,
                    command,
                } => {
                    let live = retained
                        .as_mut()
                        .filter(|live| live.in_scope(&session, &thread))
                        .context("fixture browser scope mismatch")?;
                    live.command(&device, &id, command).await
                }
                _ => bail!("unexpected release fixture job"),
            }
        }
        .await;
        let response = WorkerReply {
            id,
            result: result.map_err(|error| error.to_string()),
        };
        socket
            .send(Message::Text(serde_json::to_string(&response)?.into()))
            .await?;
    }
}

async fn scripted_model(Json(body): Json<Value>) -> String {
    let messages = body["messages"].as_array().unwrap();
    let preference = messages
        .iter()
        .filter_map(|message| message["content"].as_str())
        .find_map(|text| text.split_once("(data only): "))
        .map(|(_, facts)| serde_json::from_str::<Value>(facts).unwrap())
        .unwrap();
    assert_eq!(preference[0]["source"]["thread"], "preferences");
    assert_eq!(preference[0]["revision"], 2);
    let platform = preference[0]["fact"]
        .as_str()
        .unwrap()
        .strip_prefix("target-platform = ")
        .unwrap();
    let last = messages.last().unwrap();
    let content = last["content"].as_str().unwrap();
    let (name, arguments) = if last["role"] == "user" {
        (
            "browser_snapshot",
            json!({"session": content.split_whitespace().last().unwrap()}),
        )
    } else if content.starts_with("Search input and results verified") {
        assert!(content.contains(&format!("{platform} results")));
        assert!(content.contains("Filter events 1"));
        let href = content
            .lines()
            .find_map(|line| line.trim().strip_prefix("- /url: "))
            .unwrap();
        return stream(
            json!({"content":format!("Verified {platform} release: {href}")}),
            "stop",
        );
    } else {
        let headline: Vec<_> = content.lines().next().unwrap().split_whitespace().collect();
        let epoch: u32 = headline.last().unwrap().parse().unwrap();
        let snapshot = content
            .lines()
            .find_map(|line| line.strip_prefix("Snapshot "))
            .unwrap();
        (
            "browser_search_fill",
            json!({
                "session":headline[1],"epoch":epoch,"action":{
                    "snapshot":snapshot,"field":"Filter builds","value":platform,
                    "heading":format!("{platform} results")
                }
            }),
        )
    };
    stream(
        json!({"tool_calls":[{"index":0,"id":name,"function":{
            "name":name,"arguments":arguments.to_string()
        }}]}),
        "tool_calls",
    )
}

fn stream(delta: Value, reason: &str) -> String {
    format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"delta":delta,"finish_reason":reason}]})
    )
}

async fn submit(client: &Client, thread: &str, worker: &str, input: &str) -> Result<String> {
    let accepted = client
        .submit(Turn {
            thread: thread.into(),
            id: uuid(),
            worker: Some(worker.into()),
            text: input.into(),
            worker_scope: None,
            model_revision: None,
            steer: None,
            enqueue: false,
        })
        .await?;
    Ok(accepted["run"].as_str().context("missing run")?.into())
}

async fn event(client: &Client, thread: &str, run: &str, kind: &str) -> Result<Event> {
    let mut feed = client.feed(thread, 0).await?;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let current: Event = receive(&mut feed).await?;
            if current.run == run {
                if current.kind == kind {
                    return Ok(current);
                }
                ensure!(
                    !current.terminal(),
                    "expected {kind}, received {}: {}",
                    current.kind,
                    current.data
                );
            }
        }
    })
    .await
    .with_context(|| format!("timed out waiting for {kind}"))?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires OpenSSL, Node, Chromium, Playwright and a cgroup v2 systemd user manager"]
async fn corrected_workspace_preference_survives_browser_takeover() -> Result<()> {
    let state = tempfile::tempdir()?;
    let home = state.path().join("gateway");
    let site = state.path().join("release-site");
    std::fs::create_dir(&site)?;
    let (_origin, transport) = release_site(&site).await?;
    let gateway_addr = loopback()?;
    let gateway_origin = format!("http://{gateway_addr}");
    let db = Db::open(&home)?;
    let primary_token = state.path().join("primary.token");
    let reviewer_token = state.path().join("reviewer.token");
    let worker_token = state.path().join("browser.token");
    db.pair("operator", &primary_token)?;
    db.pair("operator", &reviewer_token)?;
    let paired = db.pair("worker", &worker_token)?;
    let worker = paired["device"].as_str().unwrap();
    let primary = Client::fixture(&gateway_origin, &primary_token)?;
    let reviewer = Client::fixture(&gateway_origin, &reviewer_token)?;
    let connection = Client::fixture(&gateway_origin, &worker_token)?;

    let mut tasks = JoinSet::new();
    let provider = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/model", provider.local_addr()?);
    tasks.spawn(async move {
        axum::serve(
            provider,
            Router::new().route("/model", post(scripted_model)),
        )
        .await?;
        Ok(())
    });
    let inference = state.path().join("inference.toml");
    std::fs::write(
        &inference,
        format!(
            "[profiles.fixture]\nprovider = \"custom\"\nmodel = \"fixture\"\nendpoint = {endpoint:?}\nno_api_key = true\n"
        ),
    )?;
    let options = GatewayOptions::try_parse_from([
        "fixture",
        "--port",
        &gateway_addr.port().to_string(),
        "--inference-config",
        inference
            .to_str()
            .context("fixture config path is not UTF-8")?,
        "--inference-profile",
        "fixture",
    ])?;
    tasks.spawn(gateway::serve(home, options.serve));
    tokio::time::timeout(Duration::from_secs(5), async {
        while primary.threads().await.is_err() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    let socket = connection.socket(&format!(
        "worker?edits=false&workspace={}&public_browser=true&browser_sessions=true&browser_search_fill=true",
        "a".repeat(64),
    )).await?;
    let browser = Browser {
        html: None,
        origins: web_fetch::Web::from_origins(vec![ORIGIN.into()])?,
        node: std::env::var("MEOWFIK_TEST_NODE")?.into(),
        playwright_core: std::env::var("MEOWFIK_TEST_PLAYWRIGHT_CORE")?.into(),
        chromium: std::env::var("MEOWFIK_TEST_CHROMIUM")?.into(),
    };
    tasks.spawn(browser_worker(socket, browser, transport));
    tokio::time::timeout(Duration::from_secs(5), async {
        while primary.workers().await?.as_array().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;

    for command in [
        "/remember-workspace target-platform x86_64",
        "/correct 1 1 ARM64",
    ] {
        let run = submit(&primary, "preferences", worker, command).await?;
        event(&primary, "preferences", &run, "completed").await?;
    }
    let opened = submit(&primary, THREAD, worker, &format!("/browser open {PAGE}")).await?;
    let review = event(&reviewer, THREAD, &opened, "approval").await?;
    reviewer
        .decide("approve", review.data["id"].as_str().unwrap())
        .await?;
    let receipt = event(&primary, THREAD, &opened, "receipt").await?;
    let session = receipt.data["session"].as_str().unwrap();
    event(&primary, THREAD, &opened, "completed").await?;
    let prompt = format!("Use the target platform to find the download in browser {session}");
    let first = submit(&primary, THREAD, worker, &prompt).await?;
    let stale = event(&reviewer, THREAD, &first, "approval").await?;
    let control = |action| browser::Control {
        thread: THREAD.into(),
        session: session.into(),
        action,
    };
    let takeover = reviewer
        .browser(worker, control(ControlCommand::Take))
        .await?;
    assert_eq!(takeover["observation"]["outcome"], "snapshot");
    assert!(
        takeover["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Filter events 0")
    );
    event(&primary, THREAD, &first, "cancelled").await?;
    assert!(
        reviewer
            .decide("approve", stale.data["id"].as_str().unwrap())
            .await
            .is_err()
    );
    let returned = reviewer
        .browser(worker, control(ControlCommand::Handback))
        .await?;
    assert_eq!(returned["epoch"], 3);

    let resumed = submit(&primary, THREAD, worker, &prompt).await?;
    let approval = event(&reviewer, THREAD, &resumed, "approval").await?;
    assert_eq!(approval.data["browser_epoch"], 3);
    assert!(
        approval.data["diff"]
            .as_str()
            .unwrap()
            .contains("to \"ARM64\".")
    );
    reviewer
        .decide("approve", approval.data["id"].as_str().unwrap())
        .await?;
    let result = event(&primary, THREAD, &resumed, "receipt").await?;
    assert_eq!(result.data["tool"], "browser_search_fill");
    assert_eq!(result.data["outcome"], "verified");
    let replayed = event(&reviewer, THREAD, &resumed, "receipt").await?;
    assert_eq!(replayed.seq, result.seq);
    assert_eq!(replayed.data["operation"], result.data["operation"]);
    let completed = event(&primary, THREAD, &resumed, "completed").await?;
    assert_eq!(
        completed.data,
        format!("Verified ARM64 release: {ARM64_LINK}")
    );
    let logs = primary
        .request(&format!("threads/{THREAD}/events"), None)
        .await?;
    assert_eq!(
        logs.as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "receipt" && e["data"]["tool"] == "browser_search_fill")
            .count(),
        1
    );
    assert_eq!(std::fs::read_dir(site)?.count(), 1);
    Ok(())
}
