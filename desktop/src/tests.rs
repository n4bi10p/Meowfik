use super::*;
use meowfik::State;
use std::time::Duration;
use webkit6::{SnapshotOptions, SnapshotRegion};

async fn wait(web: &webkit6::WebView, condition: &str) -> Result<()> {
    for _ in 0..60 {
        glib::timeout_future(Duration::from_millis(100)).await;
        if web
            .evaluate_javascript_future(condition, None, None)
            .await
            .is_ok_and(|v| v.to_boolean())
        {
            return Ok(());
        }
    }
    let body = web
        .evaluate_javascript_future("document.body.innerText", None, None)
        .await?;
    anyhow::bail!("Timed out waiting for {condition}\n{}", body.to_str())
}

async fn capture(web: &webkit6::WebView, name: &str) -> Result<()> {
    if let Some(dir) = std::env::var_os("MEOWFIK_CAPTURE_DIR") {
        let image = web
            .snapshot_future(
                SnapshotRegion::Visible,
                SnapshotOptions::TRANSPARENT_BACKGROUND,
            )
            .await?;
        image.save_to_png(PathBuf::from(dir).join(name))?;
    }
    Ok(())
}

#[test]
fn saved_theme_survives_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("theme.json");
    assert_eq!(read_theme(&path), Theme::Mono);
    for name in ["mono", "ocean", "dusk", "ember", "solid"] {
        let theme: Theme = serde_json::from_value(name.into())?;
        save_theme(&path, theme)?;
        assert_eq!(serde_json::to_value(read_theme(&path))?, name);
    }
    fs::write(&path, b"broken")?;
    assert_eq!(read_theme(&path), Theme::Mono);
    Ok(())
}

#[test]
#[ignore = "opens a GTK window on the current display"]
fn desktop_handoff() -> Result<()> {
    gtk::init()?;
    let app = gtk::Application::new(
        Some("io.meowfik.Desktop"),
        gio::ApplicationFlags::NON_UNIQUE,
    );
    app.register(gio::Cancellable::NONE)?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("session.db");
    let mut cli = Store::open(&path)?;
    let web = show(
        &app,
        Arc::new(Mutex::new(Session {
            store: Store::open(&path)?,
            principal: "desktop".into(),
        })),
        dir.path().join("theme.json"),
    );
    glib::MainContext::default().block_on(check_review(&web, &mut cli))
}

async fn interact(web: &webkit6::WebView, script: &str) -> Result<()> {
    web.evaluate_javascript_future(script, None, None).await?;
    Ok(())
}

async fn check_review(web: &webkit6::WebView, cli: &mut Store) -> Result<()> {
    wait(web, "document.querySelector('main.home') && $('themes').querySelectorAll('[role=radio]').length === 5").await?;
    assert!(cli.current()?.is_none());
    for name in ["mono", "ocean", "dusk", "ember", "solid", "mono"] {
        interact(web, &format!("theme('{name}')")).await?;
        glib::timeout_future(Duration::from_millis(320)).await;
        capture(web, &format!("home-{name}.png")).await?;
    }
    interact(web, "$('options').click()").await?;
    wait(web, "!$('settings').hidden && $('themes').querySelector('[role=radio]:last-child').getBoundingClientRect().right <= $('settings').getBoundingClientRect().right").await?;
    capture(web, "appearance.png").await?;
    interact(
        web,
        "$('options').click(); $('choices').children[1].click(); $('send').click()",
    )
    .await?;
    wait(
        web,
        "document.querySelector('#status')?.className === 'pending'",
    )
    .await?;
    wait(
        web,
        "innerWidth < 851 || innerHeight < 500 ||
        document.querySelector('#allow').getBoundingClientRect().bottom <=
        document.querySelector('.scroll').getBoundingClientRect().bottom",
    )
    .await?;
    capture(web, "review.png").await?;
    interact(web, "$('allow').click()").await?;
    wait(web, "$('status').className === 'completed'").await?;
    assert_eq!(cli.timeout_ms()?, 5000);

    interact(web, "$('prompt').value='5s'; $('help').click()").await?;
    wait(
        web,
        "$('guide').open && document.activeElement === $('presets')",
    )
    .await?;
    glib::timeout_future(Duration::from_millis(220)).await;
    capture(web, "worker.png").await?;
    interact(web, "$('presets').click()").await?;
    glib::timeout_future(Duration::from_millis(280)).await;
    wait(
        web,
        "$('guide').getBoundingClientRect().top >= 0 &&
        Math.abs($('guide').getBoundingClientRect().bottom + 8 -
          $('composer').getBoundingClientRect().top) < 2 &&
        $('presetList').querySelector('[aria-pressed=true]').dataset.value === '5s'",
    )
    .await?;
    capture(web, "presets.png").await?;
    interact(web, "$('presetList').querySelector('button').click()").await?;
    wait(
        web,
        "!$('guide').open && $('prompt').value === '1s' && document.activeElement === $('prompt')",
    )
    .await?;
    assert_eq!(cli.current()?.unwrap().state, State::Completed);

    interact(
        web,
        "$('prompt').value='Set timeout to 12s'; $('send').click()",
    )
    .await?;
    wait(web, "$('after').textContent === '12000'").await?;
    capture(web, "second.png").await?;
    let run = cli.current()?.unwrap();
    assert_eq!(run.state, State::Pending);
    cli.send(
        "cli",
        "vote",
        Command::Approve {
            run_id: run.id,
            allow: false,
        },
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
    )?;
    wait(web, "$('status').className === 'denied'").await?;
    assert_eq!(cli.timeout_ms()?, 5000);
    interact(web, "$('history').click()").await?;
    wait(
        web,
        "!$('activity').hidden && $('events').children.length === 2",
    )
    .await?;
    capture(web, "denied.png").await?;
    interact(web, "theme('dusk'); $('history').click(); $('search').value='5s'; $('search').oninput(); $('runs').firstChild.click()").await?;
    wait(web, "$('runs').children.length === 1 && $('status').className === 'completed' && $('actions').hidden").await?;
    capture(web, "dusk.png").await?;
    interact(
        web,
        "theme('solid'); $('newRun').click(); $('prompt').value='bad input'; $('send').click()",
    )
    .await?;
    wait(
        web,
        "!$('error').hidden && getComputedStyle($('silk')).display === 'none'",
    )
    .await?;
    assert_eq!(cli.current()?.unwrap().state, State::Denied);
    Ok(())
}
