use super::*;

#[derive(Serialize, Default)]
pub struct Trimmed {
    pub past_turns: usize,
    pub tool_outputs: usize,
}

/// Keep the current task, instructions and tool-call IDs intact. Prefer recent
/// evidence when the request is too large for the selected endpoint.
pub fn fit(
    messages: &mut Vec<Value>,
    past_turns: &mut usize,
    tools_bytes: usize,
    limit: usize,
) -> Result<Trimmed> {
    let fits = |messages: &[Value]| -> Result<bool> {
        Ok(serde_json::to_vec(messages)?
            .len()
            .saturating_add(tools_bytes)
            <= limit)
    };
    let mut trimmed = Trimmed::default();
    if fits(messages)? {
        return Ok(trimmed);
    }
    while *past_turns > 0 {
        // The system instruction is first. History follows as user/assistant pairs.
        messages.drain(1..3);
        *past_turns -= 1;
        trimmed.past_turns += 1;
        if fits(messages)? {
            return Ok(trimmed);
        }
    }
    for index in 0..messages.len() {
        let message = &mut messages[index];
        if message["role"] != "tool" {
            continue;
        }
        let Some(text) = message["content"].as_str().filter(|s| s.len() > 1024) else {
            continue;
        };
        let head = text.floor_char_boundary(480);
        let tail = text.ceil_char_boundary(text.len() - 480);
        message["content"] = json!(format!(
            "{}\n[Shortened tool output. Omitted {} bytes.]\n{}",
            &text[..head],
            tail - head,
            &text[tail..],
        ));
        trimmed.tool_outputs += 1;
        if fits(messages)? {
            return Ok(trimmed);
        }
    }
    bail!(
        "context limit reached with active instructions and tool calls; shorten this task or raise the limit"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_old_pairs_and_trims_tool_text_without_breaking_the_call() -> Result<()> {
        let mut messages = vec![
            json!({"role":"system","content":"instructions"}),
            json!({"role":"user","content":"past request"}),
            json!({"role":"assistant","content":"past response"}),
            json!({"role":"user","content":"current task"}),
            json!({"role":"assistant","tool_calls":[{"id":"read-1","type":"function","function":{"name":"read","arguments":"{}"}}]}),
            json!({"role":"tool","tool_call_id":"read-1","content":format!("failure {} end","雪".repeat(4096))}),
        ];
        let mut past_turns = 1;
        let result = fit(&mut messages, &mut past_turns, 800, 2500)?;
        assert_eq!((result.past_turns, result.tool_outputs), (1, 1));
        assert_eq!(messages[0]["content"], "instructions");
        assert_eq!(messages[1]["content"], "current task");
        assert_eq!(
            messages[2]["tool_calls"][0]["id"],
            messages[3]["tool_call_id"]
        );
        let text = messages[3]["content"].as_str().unwrap();
        assert!(text.starts_with("failure") && text.ends_with("end"));
        assert!(text.contains("Shortened tool output"));
        assert!(fit(&mut messages, &mut past_turns, 800, 900).is_err());
        Ok(())
    }
}
