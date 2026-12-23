use super::*;
use std::time::Instant;

const COMMAND: &str = "use /compare LEFT RIGHT text|tool with two enrolled profiles";
const OUTPUT_TOKENS: u32 = 128;
const TOOL_NAME: &str = "select_item";
const ITEM: &str = "blue-mug";

#[derive(Clone, Copy)]
enum Fixture {
    Text,
    Tool,
}

impl Fixture {
    fn id(self) -> &'static str {
        match self {
            Self::Text => "text-v1",
            Self::Tool => "tool-v1",
        }
    }

    fn request(self) -> ([Value; 1], Option<Value>) {
        let (prompt, tools) = match self {
            Self::Text => (
                "Reply with exactly the lowercase word lavender and nothing else.",
                None,
            ),
            Self::Tool => (
                "Choose the blue mug from this catalog: red-plate, blue-mug, green-bowl. Call select_item once with its exact ID. Do not reply with prose.",
                Some(json!([{
                    "type":"function",
                    "function":{
                        "name":TOOL_NAME,
                        "description":"Select an item from the fictional catalog.",
                        "parameters":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false}
                    }
                }])),
            ),
        };
        ([json!({"role":"user","content":prompt})], tools)
    }

    fn judge(self, reply: &agent::Completion) -> Outcome {
        if reply.declined || reply.finish == "content_filter" {
            return Outcome::Declined;
        }
        if reply.finish == "length" {
            return Outcome::Truncated;
        }
        if !reply.valid_finish() {
            return Outcome::Incomplete;
        }
        let passed = match self {
            Self::Text => reply.finish == "stop" && reply.text.trim() == "lavender",
            Self::Tool => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Selection {
                    id: String,
                }
                reply.finish == "tool_calls"
                    && reply.text.trim().is_empty()
                    && reply.name == TOOL_NAME
                    && serde_json::from_str::<Selection>(&reply.args)
                        .is_ok_and(|item| item.id == ITEM)
            }
        };
        if passed {
            Outcome::Passed
        } else {
            Outcome::Mismatch
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Passed,
    Mismatch,
    Declined,
    Truncated,
    Incomplete,
    ProviderError,
}

impl Outcome {
    fn label(&self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Mismatch => "fixture mismatch",
            Self::Declined => "provider declined",
            Self::Truncated => "output limit",
            Self::Incomplete => "incomplete response",
            Self::ProviderError => "provider error",
        }
    }
}

#[derive(Serialize)]
struct Attempt<'a> {
    profile: &'a str,
    model: &'a str,
    provider: providers::Kind,
    origin: String,
    outcome: Outcome,
    http_status: Option<u16>,
    first_output_ms: Option<u64>,
    elapsed_ms: u64,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    estimated_microusd: Option<u64>,
}

impl Attempt<'_> {
    fn display(&self) -> String {
        let first = self
            .first_output_ms
            .map_or_else(|| "—".into(), |ms| format!("{ms} ms"));
        let tokens =
            |count: Option<u64>| count.map_or_else(|| "—".into(), |count| count.to_string());
        let status = self
            .http_status
            .map_or_else(String::new, |status| format!(" (HTTP {status})"));
        let spend = self
            .estimated_microusd
            .map_or_else(String::new, |micros| format!(" · {micros} µUSD estimated"));
        format!(
            "{} · {} · {}{} · first {} · total {} ms · {} in / {} out{}",
            self.profile,
            clean(self.model),
            self.outcome.label(),
            status,
            first,
            self.elapsed_ms,
            tokens(self.input_tokens),
            tokens(self.output_tokens),
            spend
        )
    }
}

pub(super) async fn run(s: &gateway::Server, id: &str, args: &str) -> Result<String> {
    let words: Vec<_> = args.split_whitespace().take(4).collect();
    let [left_name, right_name, case] = words.as_slice() else {
        bail!(COMMAND)
    };
    ensure!(
        left_name != right_name && valid(left_name) && valid(right_name),
        "{COMMAND}"
    );
    let fixture = match *case {
        "text" => Fixture::Text,
        "tool" => Fixture::Tool,
        _ => bail!(COMMAND),
    };
    let lookup = |name| {
        s.models
            .named(name)
            .and_then(|route| route.provider.as_deref())
            .with_context(|| format!("profile {name} is not enrolled"))
    };
    let left = lookup(left_name)?;
    let right = lookup(right_name)?;
    ensure!(
        !matches!(fixture, Fixture::Tool)
            || (left.config.tools_enabled && right.config.tools_enabled),
        "both profiles must support tools for the tool fixture"
    );
    let limit = OUTPUT_TOKENS
        .min(left.config.max_output_tokens)
        .min(right.config.max_output_tokens);
    let (messages, tools) = fixture.request();
    let [left_reservation, right_reservation] =
        s.db.reserve_comparison(id, [&left.config, &right.config], limit)?;
    let [a, b] =
        [(left, left_reservation), (right, right_reservation)].map(|(provider, reservation)| {
            measure(
                &s.db,
                id,
                fixture,
                provider,
                reservation,
                &messages,
                tools.as_ref(),
            )
        });
    let (a, b) = tokio::join!(a, b);
    let attempts = [a, b];
    s.db.event(
        id,
        "comparison",
        json!({"fixture":fixture.id(),"output_limit":limit,"attempts":attempts}),
    )?;
    Ok(format!(
        "Model comparison · {} · {} output tokens each\n{}\n{}",
        fixture.id(),
        limit,
        attempts[0].display(),
        attempts[1].display()
    ))
}

async fn measure<'a>(
    db: &Db,
    id: &str,
    fixture: Fixture,
    provider: &'a agent::Provider,
    reservation: store::InferenceReservation,
    messages: &[Value],
    tools: Option<&Value>,
) -> Attempt<'a> {
    let started = Instant::now();
    let config = &provider.config;
    let reply = provider
        .stream(messages, tools, db, id, &reservation, false)
        .await;
    let mut attempt = Attempt {
        profile: config.profile.as_deref().unwrap_or_default(),
        model: &config.model,
        provider: config.kind,
        origin: config.url.origin().ascii_serialization(),
        outcome: Outcome::ProviderError,
        http_status: None,
        first_output_ms: None,
        elapsed_ms: started.elapsed().as_millis() as u64,
        input_tokens: None,
        output_tokens: None,
        estimated_microusd: None,
    };
    match reply {
        Ok(reply) => {
            let bounded = |count: Option<u64>| count.filter(|count| *count <= 1_000_000_000);
            attempt.outcome = fixture.judge(&reply);
            attempt.first_output_ms = reply.first_output_ms;
            attempt.input_tokens = bounded(reply.usage.0);
            attempt.output_tokens = bounded(reply.usage.1);
            attempt.estimated_microusd = config
                .pricing
                .zip(attempt.input_tokens.zip(attempt.output_tokens))
                .map(|(price, (input, output))| price.cost(input, output));
        }
        Err(error) => {
            attempt.http_status = error
                .downcast_ref::<agent::ProviderStatus>()
                .map(|status| status.0.as_u16());
        }
    }
    attempt
}
