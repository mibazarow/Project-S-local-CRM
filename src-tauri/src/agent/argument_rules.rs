// "You picked the wrong tool" rules (B3.3). Models regularly reach for a
// familiar name from another harness (`grep`, `read_file`, `ls`) or use a
// plausible-but-wrong argument (`query` instead of `pattern`). A bare
// validation error makes them repeat the same call; a hint that names the
// right tool and shows the call shape breaks the loop.
//
// The rules are DATA, not code: a tuple of (wrong thing, hint). Adding a rule
// is one line, and nothing here can change tool behavior — hints only ride
// error messages the model already receives.
use serde_json::Value;

// Unknown tool name -> the Project S tool that does the same job.
const WRONG_TOOL: [(&str, &str); 7] = [
    ("grep", "fs_grep"),
    ("rg", "fs_grep"),
    ("read_file", "fs_read"),
    ("write_file", "fs_write"),
    ("list_dir", "fs_list"),
    ("ls", "fs_list"),
    ("run_command", "bash"),
];

// Right tool, wrong argument name -> the declared name. Matched only when the
// declared name is absent, so a valid call is never "corrected".
const WRONG_ARG: [(&str, &str, &str); 6] = [
    ("fs_grep", "query", "pattern"),
    ("fs_read", "file", "path"),
    ("fs_read", "filename", "path"),
    ("fs_write", "text", "content"),
    ("bash", "cmd", "command"),
    ("edit_file", "new_text", "new_string"),
];

// The hint for an unknown tool name, when the name is a common miss.
pub fn unknown_tool_hint(name: &str) -> Option<String> {
    let target = WRONG_TOOL.iter().find(|(wrong, _)| *wrong == name)?.1;
    Some(format!(
        "`{name}` — это не инструмент Project S. Используй `{target}`; список инструментов: list_available_tools."
    ))
}

// The hint for a known tool whose arguments look like another tool's.
pub fn argument_hint(tool: &str, args: &Value) -> Option<String> {
    for (name, wrong, right) in WRONG_ARG {
        if name != tool {
            continue;
        }
        if args.get(wrong).is_some() && args.get(right).is_none() {
            return Some(format!(
                "у `{tool}` аргумент называется `{right}`, а не `{wrong}`; пример: {{\"{right}\": …}}."
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_familiar_foreign_tool_name_points_at_the_real_one() {
        let hint = unknown_tool_hint("grep").unwrap();
        assert!(hint.contains("fs_grep"), "{hint}");
        assert!(hint.contains("list_available_tools"), "{hint}");
        assert!(unknown_tool_hint("read_file").unwrap().contains("fs_read"));
        assert!(unknown_tool_hint("totally_made_up").is_none());
    }

    #[test]
    fn a_wrong_argument_name_gets_the_declared_one() {
        let hint = argument_hint("fs_grep", &json!({ "query": "TODO" })).unwrap();
        assert!(hint.contains("pattern"), "{hint}");
        // A valid call is never corrected.
        assert!(argument_hint("fs_grep", &json!({ "pattern": "TODO" })).is_none());
        // A call with both names is left to normal validation.
        assert!(argument_hint("fs_grep", &json!({ "query": "x", "pattern": "y" })).is_none());
        assert!(argument_hint("bash", &json!({ "cmd": "ls" })).unwrap().contains("command"));
        assert!(argument_hint("other", &json!({ "cmd": "ls" })).is_none());
    }
}
