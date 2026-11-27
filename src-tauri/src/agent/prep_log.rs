// One honest line per model request (B1.2): how long the prompt took to
// assemble, how big it actually is, which prefix hash it carries, and how much
// of the memory block reached the model. Numbers only — no prompt text, no
// user data — so the file is safe to keep in Settings/logs. Calibration and
// pruning are useless without these numbers, which is why this log is always
// on while the tool-call journal stays behind its own switch.
use crate::paths;
use crate::llm::ChatMessage;
use chrono::Local;
use serde_json::json;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

const FILE_PREFIX: &str = "prep-";
const FILE_SUFFIX: &str = ".jsonl";

// The prompt-assembly report of one request. `ratio` and `drift` come from
// the token calibration (agent/calibration.rs): 1.0 and 0.0 while no sample
// exists yet.
#[derive(Debug, Clone, Default)]
pub struct PrepReport {
    pub prep_ms: u128,
    pub prompt_chars: usize,
    pub messages: usize,
    pub estimate_tokens: usize,
    pub prefix_hash: String,
    pub memory_records: usize,
    pub memory_tokens: usize,
    pub memory_omitted: usize,
    // B2.4: the omitted count broken down by memory area.
    pub memory_omitted_by_area: std::collections::BTreeMap<String, usize>,
    pub ratio: f64,
    pub drift: f64,
    pub cached_tokens: Option<u64>,
}

impl PrepReport {
    // Appends the request line to prep-YYYY-MM-DD.jsonl. Best-effort: a log
    // failure must never fail a run.
    pub fn log(&self, wd: &Path) {
        let line = json!({
            "ts": Local::now().to_rfc3339(),
            "event": "prep",
            "prep_ms": self.prep_ms,
            "prompt_chars": self.prompt_chars,
            "messages": self.messages,
            "estimate_tokens": self.estimate_tokens,
            "prefix_hash": self.prefix_hash,
            "memory_records": self.memory_records,
            "memory_tokens": self.memory_tokens,
            "memory_omitted": self.memory_omitted,
            "memory_omitted_by_area": self.memory_omitted_by_area,
            "ratio": round3(self.ratio),
            "drift": round3(self.drift),
            "cached_tokens": self.cached_tokens,
        });
        append_line(wd, &line);
    }
}

// The run tail line (B3.4): how often the loop guard saw a repeated call, so
// "fires rarely" stays a measured claim instead of a guess.
pub fn log_run_end(wd: &Path, steps: usize, repeats: usize, finish_reason: &str) {
    let line = json!({
        "ts": Local::now().to_rfc3339(),
        "event": "run_end",
        "steps": steps,
        "repeats": repeats,
        "finish_reason": finish_reason,
    });
    append_line(wd, &line);
}

// The provider's report for the first request of a run (B1.5): prompt tokens,
// tokens served from the prefix cache, and the prefix hash they belong to.
pub fn log_usage(
    wd: &Path,
    prefix_hash: &str,
    prompt_tokens: Option<u64>,
    cached_tokens: Option<u64>,
) {
    let line = json!({
        "ts": Local::now().to_rfc3339(),
        "event": "usage",
        "prefix_hash": prefix_hash,
        "prompt_tokens": prompt_tokens,
        "cached_tokens": cached_tokens,
    });
    append_line(wd, &line);
}

// Characters of the whole model-facing transcript, for `prompt_chars`.
pub fn message_chars(messages: &[ChatMessage]) -> usize {
    messages
        .iter()
        .map(|m| match &m.content {
            Some(crate::llm::MessageContent::Text(text)) => text.chars().count(),
            Some(crate::llm::MessageContent::Parts(parts)) => parts
                .iter()
                .map(|p| match p {
                    crate::llm::ContentPart::Text { text } => text.chars().count(),
                    crate::llm::ContentPart::ImageUrl { .. } => 0,
                })
                .sum(),
            None => 0,
        })
        .sum()
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn append_line(wd: &Path, value: &serde_json::Value) {
    let dir = paths::logs_dir(wd);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let today = Local::now().format("%Y-%m-%d").to_string();
    let path = dir.join(format!("{FILE_PREFIX}{today}{FILE_SUFFIX}"));
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let _ = writeln!(file, "{value}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboarding::temp_test_dir;
    use std::fs;

    fn read_lines(wd: &Path) -> Vec<serde_json::Value> {
        let dir = paths::logs_dir(wd);
        let entry = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .find(|e| e.file_name().to_string_lossy().starts_with(FILE_PREFIX))
            .expect("prep log file");
        fs::read_to_string(entry.path())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn prep_line_carries_every_required_field() {
        let wd = temp_test_dir("prep-log-fields");
        PrepReport {
            prep_ms: 12,
            prompt_chars: 4_000,
            messages: 9,
            estimate_tokens: 1_100,
            prefix_hash: "abc".into(),
            memory_records: 3,
            memory_tokens: 240,
            memory_omitted: 2,
            memory_omitted_by_area: [("lessons".to_string(), 2)].into_iter().collect(),
            ratio: 1.23456,
            drift: 0.5,
            cached_tokens: Some(800),
        }
        .log(&wd);
        let lines = read_lines(&wd);
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        for key in [
            "prep_ms",
            "prompt_chars",
            "messages",
            "estimate_tokens",
            "prefix_hash",
            "memory_records",
            "memory_tokens",
            "memory_omitted",
            "ratio",
            "drift",
        ] {
            assert!(line.get(key).is_some(), "missing {key}: {line}");
        }
        assert_eq!(line["ratio"], 1.235);
        assert_eq!(line["cached_tokens"], 800);
        fs::remove_dir_all(&wd).unwrap();
    }

    #[test]
    fn two_requests_produce_two_lines_and_run_end_adds_its_own() {
        let wd = temp_test_dir("prep-log-two");
        let report = PrepReport { prefix_hash: "h".into(), ..PrepReport::default() };
        report.log(&wd);
        report.log(&wd);
        log_run_end(&wd, 4, 2, "finish");
        let lines = read_lines(&wd);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines.iter().filter(|l| l["event"] == "prep").count(), 2);
        assert_eq!(lines.last().unwrap()["repeats"], 2);
        fs::remove_dir_all(&wd).unwrap();
    }
}
