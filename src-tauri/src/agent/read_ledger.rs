// File-reading ledger (B3.2): the agent must not blind-write a file it has
// never opened, and a file that changed on disk after the read must be read
// again before it is edited. Without this, an `edit_file` by marker is a
// blind write — exactly the way a file gets silently corrupted.
//
// The ledger lives on AppState, which every run thread builds fresh, so it is
// session-scoped by construction. Only reads recorded in THIS session count.
use crate::agent::tool::ToolCtx;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    pub mtime_nanos: u128,
    pub size: u64,
    pub hash: String,
}

impl Stamp {
    fn of(path: &Path) -> Option<Stamp> {
        let meta = std::fs::metadata(path).ok()?;
        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let bytes = std::fs::read(path).ok()?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let hash: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        Some(Stamp {
            mtime_nanos,
            size: meta.len(),
            hash,
        })
    }
}

// Records a successful read. A missing state (tools used outside a run) is a
// no-op: the ledger can only protect runs, and refusing every edit there
// would break direct tool tests for no benefit.
pub fn note_read(ctx: &ToolCtx, path: &Path) {
    let Some(state) = ctx.state.as_deref() else {
        return;
    };
    let Some(stamp) = Stamp::of(path) else {
        return;
    };
    let key = canonical(path);
    crate::sync_util::lock_recover(&state.read_ledger).insert(key, stamp);
}

// The gate for edit_file / fs_write on an existing file. Returns the message
// the model should see when the write must be refused.
pub fn check_read(ctx: &ToolCtx, path: &Path) -> Option<String> {
    // The ledger protects a chat run. Direct tool calls with no chat (unit
    // tests, one-off maintenance) are outside that contract.
    ctx.chat_id?;
    let state = ctx.state.as_deref()?;
    let key = canonical(path);
    let guard = crate::sync_util::lock_recover(&state.read_ledger);
    let Some(stamp) = guard.get(&key) else {
        return Some(format!(
            "файл не прочитан в этой сессии, сначала `fs_read` {}",
            path.display()
        ));
    };
    match Stamp::of(path) {
        Some(now) if now == *stamp => None,
        Some(_) => Some(format!(
            "файл изменился на диске после чтения, перечитай его через `fs_read`: {}",
            path.display()
        )),
        None => Some(format!(
            "файл больше не читается с диска, перечитай его через `fs_read`: {}",
            path.display()
        )),
    }
}

// Canonical key when the path exists (symlinks and /private prefixes collapse
// to one entry); the path itself otherwise.
fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

// Test/inspection helper: the number of files read this session.
#[cfg(test)]
pub fn len(state: &crate::state::AppState) -> usize {
    crate::sync_util::lock_recover(&state.read_ledger).len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboarding::temp_test_dir;
    use crate::state::AppState;
    use serde_json::json;
    use std::sync::Arc;

    fn ctx(wd: &Path) -> ToolCtx {
        let state = Arc::new(AppState::new());
        ToolCtx {
            scope: None,
            cancel: None,
            project_id: None,
            session_id: None,
            chat_id: Some(1),
            working_dir: Some(wd.to_path_buf()),
            state: Some(state),
            notes_root: None,
        }
    }

    #[test]
    fn an_unread_file_is_refused_and_a_read_one_passes() {
        let wd = temp_test_dir("ledger-basic");
        let path = wd.join("a.txt");
        std::fs::write(&path, "one").unwrap();
        let ctx = ctx(&wd);
        let msg = check_read(&ctx, &path).unwrap();
        assert!(msg.contains("fs_read"), "{msg}");
        note_read(&ctx, &path);
        assert_eq!(check_read(&ctx, &path), None);
        std::fs::remove_dir_all(&wd).unwrap();
    }

    #[test]
    fn a_file_changed_after_the_read_must_be_read_again() {
        let wd = temp_test_dir("ledger-stale");
        let path = wd.join("a.txt");
        std::fs::write(&path, "one").unwrap();
        let ctx = ctx(&wd);
        note_read(&ctx, &path);
        std::fs::write(&path, "two, longer").unwrap();
        let msg = check_read(&ctx, &path).unwrap();
        assert!(msg.contains("изменился"), "{msg}");
        note_read(&ctx, &path);
        assert_eq!(check_read(&ctx, &path), None);
        std::fs::remove_dir_all(&wd).unwrap();
    }

    #[test]
    fn a_read_is_recorded_only_once_per_path() {
        let wd = temp_test_dir("ledger-len");
        let path = wd.join("a.txt");
        std::fs::write(&path, "x").unwrap();
        let ctx = ctx(&wd);
        note_read(&ctx, &path);
        note_read(&ctx, &path);
        assert_eq!(len(ctx.state.as_deref().unwrap()), 1);
        let _ = json!({});
        std::fs::remove_dir_all(&wd).unwrap();
    }

    // Acceptance B3.2: unread edit refused, read-then-edit passes, an
    // external change after the read is refused until re-read.
    #[test]
    fn edit_file_gate_end_to_end() {
        use crate::agent::catalog::Resolution;
        use crate::agent::tool::Tool;
        let wd = temp_test_dir("ledger-edit");
        std::fs::write(wd.join("a.txt"), "hello world").unwrap();
        let ctx = ctx(&wd);
        let edit = crate::agent::edit_tools::EditFileTool::harness();
        let args = json!({ "path": "a.txt", "old_string": "world", "new_string": "there" });

        let r = edit.execute(&args, &ctx).unwrap();
        assert!(!r.ok);
        assert!(r.error.unwrap().message.contains("fs_read"));

        let catalog = crate::agent::harness_tools::harness_catalog();
        let read = match catalog.resolve("fs_read") {
            Resolution::Found(tool) => tool.clone(),
            _ => panic!("fs_read missing from the harness catalog"),
        };
        let r = read.execute(&json!({ "path": "a.txt" }), &ctx).unwrap();
        assert!(r.ok);
        let r = edit.execute(&args, &ctx).unwrap();
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(std::fs::read_to_string(wd.join("a.txt")).unwrap(), "hello there");

        // Someone changed the file behind the agent's back.
        std::fs::write(wd.join("a.txt"), "hello there, changed").unwrap();
        let r = edit.execute(&args, &ctx).unwrap();
        assert!(!r.ok);
        assert!(r.error.unwrap().message.contains("изменился"));
        std::fs::remove_dir_all(&wd).unwrap();
    }
}
