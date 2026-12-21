// User skill creation and the `create_skill` agent tool: write
// Settings/skills/user/<name>/SKILL.md through the same validation the
// loader applies, refusing builtin names and (without `overwrite`) existing
// user skills.

use crate::agent::result::{ToolErrorCode, ToolResult};
use crate::agent::tool::{PermissionPolicy, Tool, ToolClass, ToolCtx};
use crate::error::{AppError, Result};
use crate::paths;
use super::super::manifest::{discover, skill_info, SkillInfo};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

fn valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.ends_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

// One file written next to SKILL.md as part of a script skill (e.g. the
// python script the manifest's `entry:` points at).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillScriptFile {
    pub path: String,
    pub content: String,
}

// Everything a new user skill is made of. The plain `create` keeps the old
// kind+body surface; script skills may also declare the entrypoint, the
// script files themselves and the timeout, so the manifest stays complete.
#[derive(Debug, Clone)]
pub struct CreateSkillRequest<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub kind: Option<&'a str>,
    pub body: Option<&'a str>,
    pub entry: Option<&'a str>,
    pub scripts: &'a [SkillScriptFile],
    pub timeout_sec: Option<u64>,
    pub overwrite: bool,
}

// A script path lives inside the skill folder: relative, no traversal, never
// the manifest itself.
fn valid_script_path(raw: &str) -> bool {
    let p = Path::new(raw);
    !raw.trim().is_empty()
        && !p.is_absolute()
        && !p
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        && p.components().any(|c| matches!(c, Component::Normal(_)))
        && p != Path::new(paths::SKILL_FILE)
}

// Creates a user skill (SPEC 6.2 "создание скиллов"): writes
// Settings/skills/user/<name>/SKILL.md (plus any declared script files) and
// returns it once the loader confirms it parses. An existing user skill is
// only replaced with `overwrite`; a builtin of the same name is always
// refused (the user dir would shadow it, which the conflict rules already
// surface as an error).
pub fn create(
    wd: &Path,
    name: &str,
    description: &str,
    kind: Option<&str>,
    body: Option<&str>,
    overwrite: bool,
) -> Result<SkillInfo> {
    create_skill(
        wd,
        &CreateSkillRequest {
            name,
            description,
            kind,
            body,
            entry: None,
            scripts: &[],
            timeout_sec: None,
            overwrite,
        },
    )
}

pub fn create_skill(wd: &Path, req: &CreateSkillRequest<'_>) -> Result<SkillInfo> {
    let name = req.name;
    let description = req.description;
    if !valid_skill_name(name) {
        return Err(AppError::Invalid(format!(
            "invalid skill name \"{name}\": use lowercase letters, digits and hyphens"
        )));
    }
    let description = description.trim();
    if description.is_empty() || description.contains('\n') {
        return Err(AppError::Invalid("description must be one non-empty line".into()));
    }
    let kind = match req.kind.unwrap_or("instruction") {
        "instruction" => None,
        k @ ("script" | "extension") => Some(k),
        other => {
            return Err(AppError::Invalid(format!(
                "unknown skill type \"{other}\" (instruction|script|extension)"
            )))
        }
    };
    let entry = req.entry.map(str::trim).filter(|e| !e.is_empty());
    let has_extra = entry.is_some() || !req.scripts.is_empty() || req.timeout_sec.is_some();
    if has_extra && kind != Some("script") {
        return Err(AppError::Invalid(
            "entry, scripts and timeout_sec require kind=script".into(),
        ));
    }
    if let Some(e) = entry {
        if !valid_script_path(e) {
            return Err(AppError::Invalid(format!(
                "invalid script entry \"{e}\": must be a relative path inside the skill folder"
            )));
        }
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for file in req.scripts {
        if !valid_script_path(&file.path) {
            return Err(AppError::Invalid(format!(
                "invalid script path \"{}\": must be a relative path inside the skill folder",
                file.path
            )));
        }
        if !seen.insert(file.path.as_str()) {
            return Err(AppError::Invalid(format!(
                "duplicate script path \"{}\"",
                file.path
            )));
        }
    }
    if paths::skills_builtin_dir(wd).join(name).join(paths::SKILL_FILE).is_file() {
        return Err(AppError::Invalid(format!(
            "\"{name}\" conflicts with a builtin skill"
        )));
    }
    let dest = paths::skills_user_dir(wd).join(name);
    if dest.exists() {
        if !req.overwrite {
            return Err(AppError::Invalid(format!(
                "skill \"{name}\" already exists (pass overwrite to replace)"
            )));
        }
        fs::remove_dir_all(&dest)?;
    }
    let mut fm = format!("---\nname: {name}\ndescription: {description}\n");
    if let Some(k) = kind {
        fm.push_str(&format!("type: {k}\n"));
    }
    if let Some(e) = entry {
        fm.push_str(&format!("entry: {e}\n"));
    }
    if !req.scripts.is_empty() {
        fm.push_str("scripts:\n");
        for file in req.scripts {
            fm.push_str(&format!("  - {}\n", file.path));
        }
    }
    if let Some(t) = req.timeout_sec {
        fm.push_str(&format!("timeout_sec: {t}\n"));
    }
    fm.push_str("---\n");
    let body = req.body.unwrap_or("").trim();
    let text = if body.is_empty() {
        fm
    } else {
        format!("{fm}\n{body}\n")
    };
    let cleanup = |dest: &Path| {
        let _ = fs::remove_dir_all(dest);
    };
    fs::create_dir_all(&dest)?;
    fs::write(dest.join(paths::SKILL_FILE), &text)?;
    for file in req.scripts {
        let target: PathBuf = dest.join(&file.path);
        if let Some(parent) = target.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                cleanup(&dest);
                return Err(e.into());
            }
        }
        if let Err(e) = fs::write(&target, &file.content) {
            cleanup(&dest);
            return Err(e.into());
        }
    }
    match discover(wd).skills.iter().find(|s| s.name == name) {
        Some(manifest) => Ok(skill_info(manifest)),
        None => {
            cleanup(&dest);
            Err(AppError::Invalid("created skill failed validation in the loader".into()))
        }
    }
}

// The `create_skill` agent tool: creates a user skill through the same
// `create` logic the UI uses. Mutating with the Check policy (SPEC 6.2 Q20):
// every agent-initiated skill creation goes through the standard
// confirmation dialog — no silent skill creation, whether the user asked
// for a skill in chat or accepted a repeat-detector proposal. It only ever
// writes inside Settings/skills/user/. An existing user skill is replaced
// only with an explicit overwrite=true; builtin names are always refused.
pub struct CreateSkillTool;

impl Tool for CreateSkillTool {
    fn name(&self) -> &str {
        "create_skill"
    }
    fn description(&self) -> &str {
        "Create a user skill saved to Settings/skills/user/<name>/SKILL.md; it then appears in the skills list and loads via the skill tool.\nName: lowercase letters, digits and hyphens. kind defaults to instruction; for kind=script pass entry (relative script path, e.g. scripts/main.py), scripts (array of {path, content} files written into the skill folder; use this to create the script itself) and optional timeout_sec — the frontmatter keeps entry/scripts/timeout_sec so skill_exec finds the entrypoint. Fails if the name exists or clashes with a builtin; pass overwrite=true to replace an existing user skill (builtins are never replaced)."
    }
    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "description": { "type": "string" },
                "kind": { "type": "string", "enum": ["instruction", "script", "extension"] },
                "body": { "type": "string" },
                "entry": { "type": "string" },
                "scripts": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "content": { "type": "string" }
                        },
                        "required": ["path", "content"],
                        "additionalProperties": false
                    }
                },
                "timeout_sec": { "type": "integer" },
                "overwrite": { "type": "boolean" }
            },
            "required": ["name", "description"],
            "additionalProperties": false
        })
    }
    fn class(&self) -> ToolClass {
        ToolClass::Mutating
    }
    fn policy(&self) -> PermissionPolicy {
        PermissionPolicy::Check
    }
    fn danger_reason(&self, args: &Value, _ctx: &ToolCtx) -> Option<String> {
        let name = args["name"].as_str().unwrap_or("?");
        Some(format!(
            "Создание скилла «{name}» в Settings/skills/user/ — агент пишет новый SKILL.md"
        ))
    }
    fn execute(&self, args: &Value, ctx: &ToolCtx) -> Result<ToolResult> {
        let wd = ctx.working_dir.clone().ok_or(AppError::NotConfigured)?;
        let name = args["name"].as_str().unwrap_or_default();
        let description = args["description"].as_str().unwrap_or_default();
        let kind = args.get("kind").and_then(Value::as_str);
        let body = args.get("body").and_then(Value::as_str);
        let entry = args.get("entry").and_then(Value::as_str);
        let timeout_sec = args.get("timeout_sec").and_then(Value::as_u64);
        let overwrite = args.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
        let script_items: Vec<Value> = match args.get("scripts") {
            None => Vec::new(),
            Some(Value::Array(items)) => items.clone(),
            Some(_) => {
                return Ok(ToolResult::err(
                    ToolErrorCode::InvalidArgs,
                    "scripts must be an array of {path, content} objects",
                ))
            }
        };
        let mut scripts: Vec<SkillScriptFile> = Vec::with_capacity(script_items.len());
        for item in &script_items {
            match (item.get("path").and_then(Value::as_str), item.get("content").and_then(Value::as_str))
            {
                (Some(path), Some(content)) => scripts.push(SkillScriptFile {
                    path: path.to_string(),
                    content: content.to_string(),
                }),
                _ => {
                    return Ok(ToolResult::err(
                        ToolErrorCode::InvalidArgs,
                        "each scripts item needs string path and content",
                    ))
                }
            }
        }
        let req = CreateSkillRequest {
            name,
            description,
            kind,
            body,
            entry,
            scripts: &scripts,
            timeout_sec,
            overwrite,
        };
        match create_skill(&wd, &req) {
            Ok(info) => Ok(ToolResult::ok(json!({ "skill": info }))),
            Err(e) => {
                let msg = e.to_string();
                let code = if msg.contains("conflicts with a builtin") {
                    ToolErrorCode::PermissionDenied
                } else if msg.contains("invalid skill name")
                    || msg.contains("description")
                    || msg.contains("unknown skill type")
                    || msg.contains("already exists")
                    || msg.contains("require kind=script")
                    || msg.contains("invalid script")
                    || msg.contains("duplicate script")
                {
                    ToolErrorCode::InvalidArgs
                } else {
                    ToolErrorCode::ExecutionError
                };
                Ok(ToolResult::err(code, msg))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::testutil::{scaffold, write_skill};
    use crate::skills::{load_full, short_list};

    #[test]
    fn script_skill_creation_keeps_frontmatter_and_writes_scripts() {
        let wd = scaffold("skills-create-script");
        let scripts = [SkillScriptFile {
            path: "scripts/main.py".into(),
            content: "print('ok')\n".into(),
        }];
        let req = CreateSkillRequest {
            name: "my-script",
            description: "Runs a python script",
            kind: Some("script"),
            body: Some("Usage: skill_exec."),
            entry: Some("scripts/main.py"),
            scripts: &scripts,
            timeout_sec: Some(30),
            overwrite: false,
        };
        let info = create_skill(&wd, &req).unwrap();
        assert_eq!(info.kind, "script");
        let dir = paths::skills_user_dir(&wd).join("my-script");
        let text = fs::read_to_string(dir.join("SKILL.md")).unwrap();
        assert!(text.contains("type: script"), "{text}");
        assert!(text.contains("entry: scripts/main.py"), "{text}");
        assert!(text.contains("scripts:\n  - scripts/main.py"), "{text}");
        assert!(text.contains("timeout_sec: 30"), "{text}");
        assert_eq!(
            fs::read_to_string(dir.join("scripts/main.py")).unwrap(),
            "print('ok')\n"
        );
        // The loader sees the entrypoint: skill_exec no longer says "no entrypoint".
        let manifest = crate::skills::find(&wd, "my-script").unwrap();
        assert_eq!(
            super::super::super::manifest::entrypoint(&manifest).as_deref(),
            Some("scripts/main.py")
        );
        assert_eq!(
            manifest.kind,
            super::super::super::manifest::SkillKind::Script { timeout_sec: 30 }
        );
        // The `skill` tool body notes the entrypoint too.
        assert!(load_full(&wd, "my-script").unwrap().contains("scripts/main.py"));

        // Invalid frontmatter extras are refused and leave nothing behind.
        let bad_entry = CreateSkillRequest {
            name: "bad-entry",
            entry: Some("../escape.py"),
            ..req.clone()
        };
        assert!(create_skill(&wd, &bad_entry)
            .unwrap_err()
            .to_string()
            .contains("invalid script"));
        let bad_kind = CreateSkillRequest {
            name: "bad-kind",
            kind: Some("instruction"),
            ..req.clone()
        };
        assert!(create_skill(&wd, &bad_kind)
            .unwrap_err()
            .to_string()
            .contains("require kind=script"));
        let dup = [scripts[0].clone(), scripts[0].clone()];
        let bad_dup = CreateSkillRequest {
            name: "bad-dup",
            scripts: &dup,
            ..req.clone()
        };
        assert!(create_skill(&wd, &bad_dup)
            .unwrap_err()
            .to_string()
            .contains("duplicate script"));
        assert!(!paths::skills_user_dir(&wd).join("bad-entry").exists());
        assert!(!paths::skills_user_dir(&wd).join("bad-kind").exists());
        assert!(!paths::skills_user_dir(&wd).join("bad-dup").exists());
        fs::remove_dir_all(&wd).unwrap();
    }

    #[test]
    fn create_skill_tool_accepts_script_fields_and_rejects_bad_ones() {
        let wd = scaffold("skills-create-script-tool");
        let ctx = ToolCtx {
            working_dir: Some(wd.clone()),
            ..Default::default()
        };
        let tool = CreateSkillTool;
        let r = tool
            .execute(
                &json!({
                    "name": "fmt-doc",
                    "description": "Formats a docx",
                    "kind": "script",
                    "entry": "scripts/main.py",
                    "scripts": [{ "path": "scripts/main.py", "content": "print(1)\n" }],
                    "timeout_sec": 45
                }),
                &ctx,
            )
            .unwrap();
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(r.data.unwrap()["skill"]["kind"], "script");
        assert!(paths::skills_user_dir(&wd).join("fmt-doc/scripts/main.py").is_file());

        let r = tool
            .execute(
                &json!({
                    "name": "fmt-doc-2",
                    "description": "Bad",
                    "kind": "script",
                    "scripts": [{ "path": "/tmp/x.py", "content": "x" }]
                }),
                &ctx,
            )
            .unwrap();
        assert_eq!(r.error.unwrap().code, "invalid_args");
        let r = tool
            .execute(
                &json!({
                    "name": "fmt-doc-3",
                    "description": "Bad",
                    "kind": "script",
                    "scripts": [{ "path": "run.py" }]
                }),
                &ctx,
            )
            .unwrap();
        assert_eq!(r.error.unwrap().code, "invalid_args");
        fs::remove_dir_all(&wd).unwrap();
    }

    #[test]
    fn create_writes_a_skill_the_loader_discovers() {
        let wd = scaffold("skills-create");
        let info = create(&wd, "my-skill", "My new skill", None, Some("# Guide\n\nDo it."), false).unwrap();
        assert_eq!(info.name, "my-skill");
        assert_eq!(info.kind, "instruction");
        assert!(!info.builtin && info.enabled);
        let text = fs::read_to_string(paths::skills_user_dir(&wd).join("my-skill/SKILL.md")).unwrap();
        assert!(text.contains("name: my-skill"));
        assert_eq!(load_full(&wd, "my-skill").unwrap(), "# Guide\n\nDo it.");
        assert!(short_list(&wd).contains(&("my-skill".to_string(), "My new skill".to_string())));
        assert!(create(&wd, "Bad Name", "x", None, None, false).is_err());
        assert!(create(&wd, "-lead", "x", None, None, false).is_err());
        let err = create(&wd, "my-skill", "dup", None, None, false).unwrap_err().to_string();
        assert!(err.contains("already exists"), "{err}");
        // overwrite=true replaces the user copy
        create(&wd, "my-skill", "Replaced", None, Some("New body."), true).unwrap();
        assert_eq!(load_full(&wd, "my-skill").unwrap(), "New body.");
        // a builtin name is refused even with overwrite
        write_skill(
            &paths::skills_builtin_dir(&wd),
            "builtin-one",
            "---\nname: builtin-one\ndescription: b\n---\nB.\n",
        );
        let err = create(&wd, "builtin-one", "x", None, None, true).unwrap_err().to_string();
        assert!(err.contains("conflicts with a builtin"), "{err}");
        assert!(create(&wd, "other", "d", Some("magic"), None, false).is_err());
        fs::remove_dir_all(&wd).unwrap();
    }

    // Q20 end-to-end policy check: a run that calls create_skill must pass
    // the confirmation gate (Check policy). Allow → the skill is created and
    // listed; deny → nothing is written.
    struct ScriptedBackend {
        rounds: std::sync::Mutex<std::collections::VecDeque<crate::llm::ChatOutcome>>,
    }

    impl crate::agent::r#loop::ChatBackend for ScriptedBackend {
        fn chat_stream(
            &self,
            _messages: &[crate::llm::ChatMessage],
            _tools: Option<&[crate::llm::ToolSpec]>,
            _params: &crate::llm::ChatParams,
            _on_event: &mut dyn FnMut(crate::llm::ChatEvent),
        ) -> Result<crate::llm::ChatOutcome> {
            self.rounds
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| AppError::Invalid("scripted backend exhausted".into()))
        }
    }

    fn create_skill_run(wd: &Path, confirmer: &dyn crate::confirm::Confirmer) -> String {
        use crate::agent::catalog::Catalog;
        use crate::agent::finish::FinishTaskTool;
        use crate::agent::r#loop as agent_loop;
        use crate::llm::{ChatMessage, ChatOutcome, ChatParams, ToolCall};
        use std::sync::Arc;

        let backend = ScriptedBackend {
            rounds: std::sync::Mutex::new(
                vec![
                    ChatOutcome {
                        content: None,
                        reasoning: None,
                        tool_calls: vec![ToolCall::new(
                            "c1".into(),
                            "create_skill".into(),
                            json!({ "name": "repeat-task", "description": "Repeated workflow", "body": "Steps." })
                                .to_string(),
                        )],
                        finish_reason: Some("tool_calls".into()),
                        usage: None,
                    },
                    ChatOutcome {
                        content: None,
                        reasoning: None,
                        tool_calls: vec![ToolCall::new(
                            "c2".into(),
                            "finish_task".into(),
                            json!({ "action": "finish", "answer": "готово" }).to_string(),
                        )],
                        finish_reason: Some("tool_calls".into()),
                        usage: None,
                    },
                ]
                .into(),
            ),
        };
        let mut catalog = Catalog::new();
        catalog.register(Arc::new(FinishTaskTool), true).unwrap();
        catalog.register(Arc::new(CreateSkillTool), true).unwrap();
        let mut state = agent_loop::AgentState {
            backend: &backend,
            catalog: &mut catalog,
        };
        let config = agent_loop::AgentRunConfig {
            scope: None,
            messages: vec![ChatMessage::system("sys"), ChatMessage::user("да, создай скилл")],
            max_steps: 8,
            limits: agent_loop::RunLimits::default(),
            allow_all: false,
            project_id: None,
            session_id: None,
            chat_id: None,
            params: ChatParams {
                model: "test-model".into(),
                temperature: None,
                max_tokens: None,
                reasoning_effort: None,
                requires_reasoning_passback: false,
            },
            cancel: None,
            state: None,
            working_dir: Some(wd.to_path_buf()),
            notes_root: None,
        };
        let result = agent_loop::run(&mut state, &config, confirmer, |_| {}).unwrap();
        result.answer
    }

    #[test]
    fn confirmed_create_skill_run_creates_and_lists_the_skill() {
        let wd = scaffold("skills-create-confirmed");
        let answer = create_skill_run(&wd, &crate::confirm::AutoConfirmer::allowing(true));
        assert_eq!(answer, "готово");
        assert!(paths::skills_user_dir(&wd).join("repeat-task/SKILL.md").is_file());
        assert!(short_list(&wd)
            .contains(&("repeat-task".to_string(), "Repeated workflow".to_string())));
        fs::remove_dir_all(&wd).unwrap();
    }

    #[test]
    fn denied_create_skill_run_writes_nothing() {
        let wd = scaffold("skills-create-denied");
        let answer = create_skill_run(&wd, &crate::confirm::DenyAllConfirmer);
        assert_eq!(answer, "готово");
        assert!(!paths::skills_user_dir(&wd).join("repeat-task/SKILL.md").exists());
        assert!(short_list(&wd).is_empty());
        fs::remove_dir_all(&wd).unwrap();
    }

    #[test]
    fn create_skill_tool_creates_skill_and_returns_error_envelopes() {
        let wd = scaffold("skills-create-tool");
        let ctx = ToolCtx {
            working_dir: Some(wd.clone()),
            ..Default::default()
        };
        let tool = CreateSkillTool;

        let r = tool
            .execute(
                &json!({ "name": "agent-guide", "description": "Guide", "body": "Do it." }),
                &ctx,
            )
            .unwrap();
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(r.data.unwrap()["skill"]["name"], "agent-guide");
        assert_eq!(load_full(&wd, "agent-guide").unwrap(), "Do it.");
        assert!(short_list(&wd).contains(&("agent-guide".to_string(), "Guide".to_string())));

        let r = tool
            .execute(&json!({ "name": "Bad Name", "description": "x" }), &ctx)
            .unwrap();
        assert_eq!(r.error.unwrap().code, "invalid_args");

        let r = tool
            .execute(&json!({ "name": "agent-guide", "description": "dup" }), &ctx)
            .unwrap();
        assert_eq!(r.error.unwrap().code, "invalid_args");

        // overwrite=true replaces the user copy
        let r = tool
            .execute(
                &json!({ "name": "agent-guide", "description": "Guide v2", "body": "New.", "overwrite": true }),
                &ctx,
            )
            .unwrap();
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(load_full(&wd, "agent-guide").unwrap(), "New.");

        // a builtin name is refused even with overwrite
        write_skill(
            &paths::skills_builtin_dir(&wd),
            "builtin-one",
            "---\nname: builtin-one\ndescription: b\n---\nB.\n",
        );
        let r = tool
            .execute(
                &json!({ "name": "builtin-one", "description": "x", "overwrite": true }),
                &ctx,
            )
            .unwrap();
        assert_eq!(r.error.unwrap().code, "permission_denied");
        fs::remove_dir_all(&wd).unwrap();
    }
}
