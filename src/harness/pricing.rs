use super::*;

const TOKENS_PER_MILLION: u64 = 1_000_000;
const MAX_RATE: u64 = 1_000_000_000;
pub const MAX_DAILY_SPEND: u64 = 1_000_000_000_000;

pub fn summary(usage: &Value) -> String {
    let count = |field: &str| usage[field].as_u64().unwrap_or_default();
    let dollars = |micros: u64| format!("${}.{:06}", micros / 1_000_000, micros % 1_000_000);
    let mut lines = vec![format!(
        "Today (UTC) · {} in / {} out tokens · {} output tokens held",
        count("input_reported"),
        count("output_reported"),
        count("output_reserved"),
    )];
    lines.push(format!(
        "Estimated {} · held {}",
        dollars(count("cost_estimated_microusd")),
        dollars(count("cost_reserved_microusd")),
    ));
    if let Some(limit) = usage["cost_limit_microusd"].as_u64() {
        lines.push(format!(
            "{} available of {}",
            dollars(count("cost_remaining_microusd")),
            dollars(limit)
        ));
    }
    let unpriced = count("cost_unpriced_requests");
    if unpriced > 0 {
        lines.push(format!("{unpriced} unpriced requests"));
    }
    let exceeded = count("cost_bound_exceeded_requests");
    if exceeded > 0 {
        lines.push(format!("{exceeded} requests exceeded a pricing bound"));
    }
    lines.join("\n")
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pricing {
    input_token_ceiling: u32,
    input_microusd_per_million: u64,
    output_microusd_per_million: u64,
}

impl Pricing {
    pub fn validate(self) -> Result<()> {
        ensure!(
            (1..=10_000_000).contains(&self.input_token_ceiling)
                && self.input_microusd_per_million <= MAX_RATE
                && self.output_microusd_per_million <= MAX_RATE,
            "inference price or billable input ceiling out of range"
        );
        Ok(())
    }

    pub fn fit(self, output: u32, available: u64) -> u32 {
        let input = u64::from(self.input_token_ceiling) * self.input_microusd_per_million;
        let allowance = available * TOKENS_PER_MILLION;
        if allowance < input {
            return 0;
        }
        match (allowance - input).checked_div(self.output_microusd_per_million) {
            Some(tokens) => tokens.min(output.into()) as u32,
            None => output,
        }
    }

    pub fn reserve(self, output: u32) -> u64 {
        self.cost(self.input_token_ceiling.into(), output.into())
    }

    // Usage is bounded at ingestion to one billion tokens per field.
    pub fn cost(self, input: u64, output: u64) -> u64 {
        let cost =
            input * self.input_microusd_per_million + output * self.output_microusd_per_million;
        cost.div_ceil(TOKENS_PER_MILLION)
    }

    pub fn exceeded(self, input: Option<u64>, output: Option<u64>, reserved_output: u32) -> bool {
        input.is_some_and(|tokens| tokens > self.input_token_ceiling.into())
            || output.is_some_and(|tokens| tokens > reserved_output.into())
    }

    pub fn router_price_filter(self) -> Value {
        json!({
            "prompt": self.input_microusd_per_million as f64 / TOKENS_PER_MILLION as f64,
            "completion": self.output_microusd_per_million as f64 / TOKENS_PER_MILLION as f64,
            "request": 0,
        })
    }
}
