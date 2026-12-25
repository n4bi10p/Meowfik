use super::*;
use client::ModelAction;

pub(super) fn parse(text: &str) -> Option<Result<ModelAction>> {
    let mut words = text.split_whitespace();
    if words.next()? != "/model" {
        return None;
    }
    Some(match (words.next(), words.next(), words.next()) {
        (None | Some("list"), None, None) => Ok(ModelAction::List),
        (Some("use"), Some(profile), None) => Ok(ModelAction::Use {
            profile: profile.into(),
        }),
        (Some("refresh"), None, None) => Ok(ModelAction::Refresh),
        (Some("reset"), None, None) => Ok(ModelAction::Reset),
        _ => Err(anyhow::anyhow!(
            "use /model list, /model use PROFILE, /model refresh or /model reset"
        )),
    })
}

pub(super) async fn call(
    client: &Client,
    thread: &str,
    worker: Option<&str>,
    action: ModelAction,
) -> Result<model_routes::Catalog> {
    tokio::time::timeout(
        Duration::from_secs(12),
        client.models(
            action,
            model_routes::Target {
                thread: thread.into(),
                worker: worker.map(str::to_owned),
            },
        ),
    )
    .await
    .context("model profile lookup timed out")?
}

pub(super) fn apply(view: &mut View, catalog: model_routes::Catalog) {
    view.model = Some(catalog.label());
    view.model_revision = catalog.revision;
}

pub(super) async fn refresh(view: &mut View, client: &Client, thread: &str, worker: Option<&str>) {
    match call(client, thread, worker, ModelAction::List).await {
        Ok(catalog) => apply(view, catalog),
        Err(_) => {
            view.model = Some("Model profile unavailable".into());
            view.model_revision = None;
        }
    }
}

pub(super) fn open_picker(view: &mut View, catalog: model_routes::Catalog) -> Result<()> {
    let current = catalog.selected.clone().unwrap_or_default();
    let rows = serde_json::to_value(&catalog.profiles)?;
    view.notice = catalog.discovery_notes.join(" · ");
    apply(view, catalog);
    view.picker = Some(Picker::new(Kind::Models, rows, current));
    Ok(())
}
