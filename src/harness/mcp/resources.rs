use super::*;

pub(super) fn descriptor_digest(item: &Value) -> String {
    hash(
        &json!({
            "uri":item["uri"],"name":item["name"],"title":item["title"],
            "description":item["description"],"mimeType":item["mimeType"],
            "audience":item["annotations"]["audience"],
        })
        .to_string(),
    )
}

pub(super) fn validate(resources: &BTreeMap<String, String>) -> Result<()> {
    let mut uris = HashSet::new();
    ensure!(
        resources.len() <= 16
            && resources.iter().all(|(name, uri)| {
                valid(name)
                    && name.len() <= 32
                    && !name.contains('.')
                    && uri.len() <= 1024
                    && clean(uri) == *uri
                    && !uri.chars().any(char::is_whitespace)
                    && reqwest::Url::parse(uri).is_ok_and(|parsed| {
                        parsed.username().is_empty() && parsed.password().is_none()
                    })
                    && uris.insert(uri)
            }),
        "expected distinct MCP resource names and absolute URIs without embedded credentials"
    );
    Ok(())
}

impl Registry {
    pub fn resource_list(&self) -> String {
        if self.resources.is_empty() {
            return "No MCP text resources are enrolled.".into();
        }
        self.resources
            .iter()
            .map(|(name, (_, uri))| format!("{name} · {uri}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub async fn read_resource(
        &self,
        db: &Db,
        run: &str,
        name: &str,
        model: bool,
    ) -> Result<String> {
        let (server, uri) = self
            .resources
            .get(name)
            .context("MCP resource is not enrolled")?;
        self.servers[*server]
            .read_resource(db, run, name, uri, model)
            .await
    }
}

impl Mcp {
    async fn read_resource(
        &self,
        db: &Db,
        run: &str,
        name: &str,
        uri: &str,
        model: bool,
    ) -> Result<String> {
        let descriptor = self
            .resources
            .get(uri)
            .context("MCP resource descriptor is unavailable")?;
        let transport = match &self.config.transport {
            Transport::Http(endpoint) => format!("Endpoint {}", endpoint.url()),
            Transport::Stdio { .. } => "Gateway stdio server".into(),
        };
        let use_text = if model {
            "Send the returned text to the model for this turn."
        } else {
            "Show the returned text in this thread."
        };
        db.request(run, json!({
            "worker":"gateway MCP","path":name,"resource_uri":uri,
            "resource_descriptor":descriptor,
            "diff":format!("Read one enrolled MCP resource\n{name}\n{uri}\n{transport}\n{use_text}")
        }))?;
        while !db.approval_ready(run)? {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let (operation, response) = timeout(Duration::from_secs(20), async {
            let (mut session, capabilities) = Session::open(&self.config).await?;
            let result = async {
                let listed = session
                    .list(&capabilities, Catalog::Resources, 2, &[uri])
                    .await?;
                ensure!(
                    listed
                        .get(uri)
                        .is_some_and(|live| descriptor_digest(live) == *descriptor),
                    "MCP resource definition changed, restart and review"
                );
                let operation = db
                    .claim(run, store::Claim::External)?
                    .context("MCP approval unavailable")?;
                let response = session.rpc(6, "resources/read", json!({"uri":uri})).await?;
                Ok::<_, anyhow::Error>((operation, response))
            }
            .await;
            session.close().await;
            result
        })
        .await
        .context("MCP resource deadline exceeded")??;
        let text = resource_text(&response, uri)?;
        db.applied(
            run,
            json!({
                "operation":operation,"tool":"mcp_resource_read","path":name,
                "resource_uri":uri,"result_sha256":hash(&text)
            }),
        )?;
        Ok(format!("MCP resource {name}\n{uri}\n\n{}", clean(&text)))
    }
}

fn resource_text(response: &Value, uri: &str) -> Result<String> {
    let contents = response["contents"]
        .as_array()
        .filter(|items| (1..=8).contains(&items.len()))
        .context("expected one to eight MCP resource text blocks")?;
    let mut output = String::new();
    for (index, item) in contents.iter().enumerate() {
        ensure!(item["uri"] == uri, "MCP resource returned a different URI");
        ensure!(
            item.get("blob").is_none(),
            "only MCP resource text is supported"
        );
        let text = item["text"]
            .as_str()
            .context("malformed MCP resource text")?;
        ensure!(
            output.len() + text.len() + usize::from(index > 0) <= workspace::LIMIT,
            "oversized MCP resource text"
        );
        if index > 0 {
            output.push('\n');
        }
        output.push_str(text);
    }
    Ok(output)
}
