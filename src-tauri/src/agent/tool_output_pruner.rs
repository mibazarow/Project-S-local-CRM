// Tool-output pruning for the model-facing projection (B1.4). The rule is
// about the data, not the task: a tool result that a later, non-empty
// assistant turn already used is replaced by a short stub in the request.
// The stored transcript is untouched (chat/store.rs keeps the full text), the
// newest steps are never pruned, and in `auto` the batch must save enough
// tokens to be worth invalidating the provider's prompt cache.
//
// Two earlier schemes are deliberately not repeated: tying pruning to
// compaction (compaction is rare, so pruning almost never ran) and tying it
// to a "current task" pointer (the pointer reset after every call).
use crate::chat::context::{estimate_text_tokens, estimate_tokens};
use crate::llm::{ChatMessage, MessageContent, Role};

// Protected recent steps: the newest six assistant turns always keep their
// tool output intact (HARNES-S protectedRecentSteps).
pub const PROTECTED_RECENT_STEPS: usize = 6;
// Minimum batch saving in tokens before `auto` prunes anything. Sized from
// the prep-log estimate: a typical tool envelope is 1–3k tokens, so 4000 is
// roughly two large results — below that the cache invalidation costs more
// than the space saved.
pub const BATCH_THRESHOLD_TOKENS: usize = 4_000;
// Visible head kept in the stub, so the model still recognises the result.
pub const STUB_VISIBLE_CHARS: usize = 400;
// `reactive` only acts once the transcript is this far into the window.
pub const REACTIVE_TRIGGER_PERCENT: usize = 70;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    Reactive,
    Always,
    Auto,
}

impl Mode {
    // Unknown values (older app.json) fall back to the shipped default.
    pub fn parse(value: &str) -> Mode {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Mode::Off,
            "reactive" => Mode::Reactive,
            "always" => Mode::Always,
            _ => Mode::Auto,
        }
    }
}

// Which tool messages would be replaced and how much that saves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub stubs: Vec<usize>,
    pub saved_tokens: usize,
}

// Decides what to prune. `budget_tokens` is the model window (used only by
// `reactive`); `None` disables that trigger.
pub fn plan(messages: &[ChatMessage], mode: Mode, budget_tokens: Option<usize>) -> Plan {
    if mode == Mode::Off {
        return Plan::default();
    }
    if mode == Mode::Reactive {
        let over = budget_tokens
            .map(|budget| estimate_tokens(messages) * 100 > budget * REACTIVE_TRIGGER_PERCENT)
            .unwrap_or(false);
        if !over {
            return Plan::default();
        }
    }
    // Assistant turns counted from the end: a tool message inside the last
    // PROTECTED_RECENT_STEPS turns is too fresh to touch.
    let assistant_positions: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == Role::Assistant)
        .map(|(i, _)| i)
        .collect();

    let mut plan = Plan::default();
    for (index, message) in messages.iter().enumerate() {
        if message.role != Role::Tool {
            continue;
        }
        let later_assistants = assistant_positions.iter().filter(|&&p| p > index).count();
        if later_assistants < PROTECTED_RECENT_STEPS {
            continue;
        }
        if !used_by_a_later_answer(messages, index) {
            continue;
        }
        let Some(original) = message.text_content() else {
            continue;
        };
        if original.chars().count() <= STUB_VISIBLE_CHARS {
            continue;
        }
        let stub = stub_for(original);
        let saved = estimate_text_tokens(original).saturating_sub(estimate_text_tokens(&stub));
        plan.stubs.push(index);
        plan.saved_tokens += saved;
    }
    if mode == Mode::Auto && plan.saved_tokens < BATCH_THRESHOLD_TOKENS {
        return Plan::default();
    }
    plan
}

// A tool result is "used" when a later assistant turn carries non-empty text:
// the model demonstrably moved on and does not need the raw payload again.
fn used_by_a_later_answer(messages: &[ChatMessage], index: usize) -> bool {
    messages[index + 1..].iter().any(|m| {
        m.role == Role::Assistant
            && m.text_content().map(|t| !t.trim().is_empty()).unwrap_or(false)
    })
}

fn stub_for(original: &str) -> String {
    let head: String = original.chars().take(STUB_VISIBLE_CHARS).collect();
    let hidden = original.chars().count() - STUB_VISIBLE_CHARS;
    format!("{head}\n[вывод инструмента уже использован; скрыто {hidden} символов]")
}

// The pruned model-facing transcript. Never touches the stored rows: callers
// pass the view they built from the DB and keep the DB copy as-is.
pub fn prune(
    messages: Vec<ChatMessage>,
    mode: Mode,
    budget_tokens: Option<usize>,
) -> Vec<ChatMessage> {
    let plan = plan(&messages, mode, budget_tokens);
    if plan.stubs.is_empty() {
        return messages;
    }
    let mut out = messages;
    for index in plan.stubs {
        if let Some(content) = out[index].text_content() {
            out[index].content = Some(MessageContent::Text(stub_for(&content)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolCall;
    use serde_json::json;

    fn tool_result(id: &str, size: usize) -> ChatMessage {
        ChatMessage::tool_result(id, "x".repeat(size))
    }

    // user, then `steps` rounds of assistant(call)+tool(big), then a final
    // assistant answer — the shape of a real tool-using run.
    fn transcript(steps: usize) -> Vec<ChatMessage> {
        let mut messages = vec![ChatMessage::user("go")];
        for i in 0..steps {
            messages.push(ChatMessage::assistant_tool_calls(vec![ToolCall::new(
                format!("c{i}"),
                "fs_read".into(),
                json!({ "path": "a" }).to_string(),
            )]));
            messages.push(tool_result(&format!("c{i}"), 20_000));
        }
        messages.push(ChatMessage::assistant("готово"));
        messages
    }

    #[test]
    fn fresh_output_is_never_pruned() {
        let messages = transcript(3);
        let plan = plan(&messages, Mode::Always, None);
        assert!(plan.stubs.is_empty(), "{plan:?}");
    }

    #[test]
    fn used_output_beyond_the_protected_window_is_stubbed() {
        let messages = transcript(10);
        let plan = plan(&messages, Mode::Always, None);
        // 10 tool rounds + the final answer: the newest 6 assistant turns
        // protect the last five tool results, so five older ones are stubbed.
        assert_eq!(plan.stubs.len(), 5, "10 steps minus 6 protected: {plan:?}");
        assert!(plan.saved_tokens > 0);
        let pruned = prune(messages, Mode::Always, None);
        // The first tool message is a stub; the newest ones are intact.
        let first = pruned[2].text_content().unwrap();
        assert!(first.contains("скрыто"), "{first}");
        let newest = pruned[pruned.len() - 2].text_content().unwrap();
        assert!(!newest.contains("скрыто"));
    }

    #[test]
    fn auto_mode_skips_a_batch_below_the_threshold() {
        // Seven steps of tiny results: only one pruneable, saving far less
        // than BATCH_THRESHOLD_TOKENS.
        let mut messages = transcript(7);
        for m in messages.iter_mut() {
            if m.role == Role::Tool {
                *m = tool_result("c", 500);
            }
        }
        assert!(plan(&messages, Mode::Auto, None).stubs.is_empty());
        // Always mode still prunes the same transcript.
        assert!(!plan(&messages, Mode::Always, None).stubs.is_empty());
    }

    #[test]
    fn reactive_mode_waits_for_the_window_to_fill() {
        let messages = transcript(10);
        // Budget far above the transcript: nothing to do yet.
        assert!(plan(&messages, Mode::Reactive, Some(10_000_000)).stubs.is_empty());
        // A small window triggers it.
        assert!(!plan(&messages, Mode::Reactive, Some(1_000)).stubs.is_empty());
    }

    #[test]
    fn off_mode_never_prunes() {
        assert!(plan(&transcript(20), Mode::Off, Some(1)).stubs.is_empty());
    }

    #[test]
    fn the_stub_keeps_the_visible_head_and_the_transcript_is_unchanged() {
        let messages = transcript(10);
        let before = serde_json::to_string(&messages).unwrap();
        let pruned = prune(messages.clone(), Mode::Always, None);
        // The caller's vector is untouched (the DB copy stays full).
        assert_eq!(serde_json::to_string(&messages).unwrap(), before);
        let stub = pruned[2].text_content().unwrap();
        assert!(stub.starts_with(&"x".repeat(STUB_VISIBLE_CHARS)));
        assert!(stub.contains("скрыто"));
        assert!(stub.chars().count() < 1000);
    }

    #[test]
    fn mode_parsing_defaults_to_auto() {
        assert_eq!(Mode::parse("off"), Mode::Off);
        assert_eq!(Mode::parse("REACTIVE"), Mode::Reactive);
        assert_eq!(Mode::parse("always"), Mode::Always);
        assert_eq!(Mode::parse("auto"), Mode::Auto);
        assert_eq!(Mode::parse("bogus"), Mode::Auto);
    }
}
