use anyhow::{Context, Result, ensure};
use clap::Parser;
use gtk::{gdk, gio, glib};
use meowfik::{Attach, Command, Store};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
use webkit6::{javascriptcore::Value, prelude::*};

#[derive(Parser)]
#[command(version, about = "Meowfik desktop · local scripted workspace")]
struct Args {
    #[arg(long, default_value = ".meowfik/demo.sqlite3")]
    db: PathBuf,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Sync { after: u64, submit: Option<Command> },
    Appearance { theme: Theme },
    Maximize,
    Close,
}

#[derive(Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Theme {
    #[default]
    Mono,
    Ocean,
    Dusk,
    Ember,
    Solid,
}

fn theme_file() -> PathBuf {
    glib::user_config_dir().join("meowfik").join("theme.json")
}

fn read_theme(path: &Path) -> Theme {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_theme(path: &Path, theme: Theme) -> Result<()> {
    fs::create_dir_all(path.parent().context("missing config directory")?)?;
    fs::write(path, serde_json::to_vec(&theme)?)?;
    Ok(())
}

struct Session {
    store: Store,
    principal: String,
}

impl Session {
    fn sync(&mut self, after: u64, submit: Option<Command>) -> Result<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        self.store.recover(now)?;
        if let Some(cmd) = submit {
            self.store
                .send(&self.principal, &Uuid::new_v4().to_string(), cmd, now)?;
            self.store.recover(now)?;
        }
        Ok(serde_json::to_string(
            &self.store.attach(Attach { after })?,
        )?)
    }
}

fn toggle_size(win: &gtk::ApplicationWindow) {
    if win.is_maximized() {
        win.unmaximize()
    } else {
        win.maximize()
    }
}

fn show(
    app: &gtk::Application,
    session: Arc<Mutex<Session>>,
    preferences: PathBuf,
) -> webkit6::WebView {
    let theme = read_theme(&preferences);
    let win = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Meowfik")
        .default_width(1180)
        .default_height(790)
        .decorated(false)
        .build();
    let css = gtk::CssProvider::new();
    css.load_from_string("window, webview { background: transparent; }");
    gtk::style_context_add_provider_for_display(
        &WidgetExt::display(&win),
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let bridge = webkit6::UserContentManager::new();
    let weak = win.downgrade();
    bridge.connect_script_message_with_reply_received(Some("meowfik"), move |_, input, reply| {
        let Some(win) = weak.upgrade() else {
            return false;
        };
        let Some(ctx) = input.context() else {
            return false;
        };
        let msg = input.to_str();
        if msg.len() > 2048 {
            reply.return_error_message("Message too long");
            return true;
        }
        match serde_json::from_str(&msg) {
            Ok(Request::Sync { after, submit }) => {
                let session = session.clone();
                let reply = reply.clone();
                glib::spawn_future_local(async move {
                    let result = gio::spawn_blocking(move || {
                        session
                            .lock()
                            .map_err(|_| anyhow::anyhow!("Session unavailable"))?
                            .sync(after, submit)
                    })
                    .await;
                    match result {
                        Ok(Ok(data)) => reply.return_value(&Value::from_json(&ctx, &data)),
                        Ok(Err(e)) => reply.return_error_message(&e.to_string()),
                        Err(_) => reply.return_error_message("Workspace task failed"),
                    }
                });
            }
            Ok(Request::Appearance { theme }) => match save_theme(&preferences, theme) {
                Ok(()) => reply.return_value(&Value::new_null(&ctx)),
                Err(e) => reply.return_error_message(&e.to_string()),
            },
            Ok(Request::Maximize) => {
                toggle_size(&win);
                reply.return_value(&Value::new_null(&ctx));
            }
            Ok(Request::Close) => {
                reply.return_value(&Value::new_null(&ctx));
                win.close();
            }
            Err(_) => reply.return_error_message("Invalid desktop request"),
        }
        true
    });
    assert!(bridge.register_script_message_handler_with_reply("meowfik", None));
    let web = webkit6::WebView::builder()
        .network_session(&webkit6::NetworkSession::new_ephemeral())
        .user_content_manager(&bridge)
        .build();
    web.set_background_color(&gdk::RGBA::TRANSPARENT);
    // The bridge belongs only to our bundled document.
    web.connect_decide_policy(|_, decision, kind| {
        if kind == webkit6::PolicyDecisionType::Response {
            return false;
        }
        let uri = decision
            .downcast_ref::<webkit6::NavigationPolicyDecision>()
            .and_then(|nav| nav.navigation_action())
            .and_then(|action| action.request())
            .and_then(|request| request.uri());
        if kind == webkit6::PolicyDecisionType::NavigationAction
            && uri.as_deref() == Some("about:blank")
        {
            return false;
        }
        decision.ignore();
        true
    });
    let gesture = gtk::GestureClick::new();
    gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = win.downgrade();
    gesture.connect_pressed(move |click, _, x, y| {
        let Some(win) = weak.upgrade() else { return };
        // Leave space for both positions of the sidebar button.
        if y > 45. || x < 65. || (232.0..297.0).contains(&x) || x > f64::from(win.width()) - 210. {
            return;
        }
        if let (Some(surface), Some(device)) = (
            win.surface().and_downcast::<gdk::Toplevel>(),
            click.current_event_device(),
        ) {
            surface.begin_move(&device, 1, x, y, click.current_event_time());
        }
    });
    web.add_controller(gesture);
    let html = include_str!("../ui/index.html")
        .replace(
            "<html lang=\"en\">",
            &format!(
                "<html lang=\"en\" data-theme={}>",
                serde_json::to_string(&theme).unwrap()
            ),
        )
        .replace("/*STYLES*/", include_str!("../ui/style.css"))
        .replace("/*GLISSE*/", include_str!("../ui/glass.bundle.js"))
        .replace("/*SCRIPT*/", include_str!("../ui/app.js"));
    web.load_html(&html, None);
    win.set_size_request(360, 420);
    win.set_child(Some(&web));
    win.present();
    web
}

fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(dir) = args.db.parent().filter(|p| !p.as_os_str().is_empty()) {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let store = Store::open(&args.db).context("Opening local demo")?;
    let session = Arc::new(Mutex::new(Session {
        store,
        principal: Uuid::new_v4().to_string(),
    }));
    let app = gtk::Application::new(
        Some("io.meowfik.Desktop"),
        gio::ApplicationFlags::NON_UNIQUE,
    );
    app.connect_activate(move |a| {
        show(a, session.clone(), theme_file());
    });
    ensure!(
        app.run_with_args(&["meowfik-desktop"]) == glib::ExitCode::SUCCESS,
        "Desktop exited with an error"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
