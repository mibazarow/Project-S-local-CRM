// Crash log (B4.2): a panic writes one truncated entry to Settings/logs/
// crash.log. A stack is useful only for the first frames — a 200 KB trace
// wastes space and is unreadable — so the entry is capped at 8 KB.
use crate::sync_util::lock_recover;
use chrono::Local;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

// HARNES-S truncates the crash stack to 8 KB; the same ceiling here.
pub const MAX_CRASH_BYTES: usize = 8 * 1024;

static LOG_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

// The working dir changes when onboarding finishes or the user switches it;
// open_journal calls this each time so the hook always writes to the current
// Settings/logs.
pub fn set_log_dir(dir: PathBuf) {
    *lock_recover(&LOG_DIR) = Some(dir);
}

// Installs the hook once. The previous hook still runs, so stderr output in a
// terminal is unchanged.
pub fn install() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".to_string());
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "unknown location".to_string());
        write_entry(&payload, &location);
        previous(info);
    }));
}

fn write_entry(payload: &str, location: &str) {
    let Some(dir) = lock_recover(&LOG_DIR).clone() else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let trace = std::backtrace::Backtrace::force_capture().to_string();
    let entry = format!(
        "[{}] panic at {location}: {payload}\n{trace}\n---\n",
        Local::now().to_rfc3339()
    );
    let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("crash.log"))
    else {
        return;
    };
    let _ = file.write_all(truncate(&entry, MAX_CRASH_BYTES).as_bytes());
}

// Byte-bounded truncation that never splits a UTF-8 character.
pub fn truncate(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let marker = "\n…[стек усечён]\n";
    let budget = max_bytes.saturating_sub(marker.len());
    let mut end = budget.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{marker}", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_unchanged() {
        assert_eq!(truncate("short", MAX_CRASH_BYTES), "short");
    }

    #[test]
    fn a_long_stack_is_capped_at_eight_kilobytes() {
        let text = "frame\n".repeat(50_000);
        let out = truncate(&text, MAX_CRASH_BYTES);
        assert!(out.len() <= MAX_CRASH_BYTES, "{} bytes", out.len());
        assert!(out.ends_with("[стек усечён]\n"));
    }

    #[test]
    fn truncation_respects_utf8_boundaries() {
        let text = "ё".repeat(10_000);
        let out = truncate(&text, MAX_CRASH_BYTES);
        assert!(out.len() <= MAX_CRASH_BYTES);
        assert!(std::str::from_utf8(out.as_bytes()).is_ok());
    }
}
