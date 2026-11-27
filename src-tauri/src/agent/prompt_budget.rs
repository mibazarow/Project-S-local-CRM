// Per-block prompt budget (B1.1). Every always-on block gets a character
// ceiling so one long AGENTS.md, skill list or style profile cannot eat the
// model window and leave the dialogue without room. Two rules, both from
// HARNES-S PromptBlockBudget.swift:
//
//   * clipping happens on a line boundary, so a bullet or a path is never cut
//     mid-word;
//   * clipping is never silent — a shortened block ends with an honest
//     "…ещё N не показано" line. A zero count is never written.
//
// The numbers are the HARNES-S starting values; Project S already caps the
// tool list at SUMMARY_BLOCK_CAP and the memory block at MAX_BLOCK_CHARS, so
// those blocks keep their own tighter budgets.
pub const PROJECT_INSTRUCTIONS_CHARS: usize = 6_000;
pub const SKILLS_CHARS: usize = 3_000;
// Kept for the budget table even though no block consumes them yet: the
// learned-skills and todos sections live in the harness catalog, not here.
#[allow(dead_code)]
pub const LEARNED_SKILLS_CHARS: usize = 2_000;
#[allow(dead_code)]
pub const TODOS_CHARS: usize = 2_400;
pub const STYLE_CHARS: usize = 1_800;
pub const CHECKPOINT_CHARS: usize = 24_000;
// One list line: long enough for a real description, short enough that a
// runaway single entry cannot consume a whole block.
pub const ENTRY_CHARS: usize = 240;

// The honest tail line. `noun` lets a block say "символов" or "строк".
pub fn omitted_line(count: usize, noun: &str) -> String {
    format!("…ещё {count} {noun} не показано")
}

// Cuts `text` to `limit` characters on the last line boundary inside the
// limit (a hard character cut when there is none) and appends the omitted
// line. Returns the clipped text and the number of characters dropped.
// Text already within the limit is returned byte-for-byte unchanged.
pub fn clip(text: &str, limit: usize) -> (String, usize) {
    let total = text.chars().count();
    if total <= limit {
        return (text.to_string(), 0);
    }
    // Reserve room for the tail line itself so the result still fits `limit`.
    // The reserve depends on the digit count of the omitted number, so two
    // passes settle it.
    let mut keep = limit.saturating_sub(32);
    for _ in 0..2 {
        let head = cut_at_line(text, keep);
        let kept = head.chars().count();
        let omitted = total - kept;
        let tail = format!("\n{}", omitted_line(omitted, "символов"));
        let tail_len = tail.chars().count();
        if kept + tail_len <= limit {
            return (format!("{head}{tail}"), omitted);
        }
        keep = limit.saturating_sub(tail_len + 1).min(keep);
    }
    let head = cut_at_line(text, limit);
    let kept = head.chars().count();
    (head, total - kept)
}

// First `keep` chars of `text`, cut back to the last newline inside that
// range when one exists.
fn cut_at_line(text: &str, keep: usize) -> String {
    let head: String = text.chars().take(keep).collect();
    match head.rfind('\n') {
        Some(at) if at > 0 => head[..at].to_string(),
        _ => head,
    }
}

// Cuts a list to `limit` characters, one whole entry at a time: an entry is
// never split mid-line. Each entry is first shortened to `entry_limit` chars.
// Returns the kept entries and how many were dropped.
pub fn clip_list(entries: &[String], limit: usize, entry_limit: usize) -> (Vec<String>, usize) {
    let mut kept = Vec::new();
    let mut used = 0usize;
    for entry in entries {
        let entry = shorten_entry(entry, entry_limit);
        let cost = entry.chars().count() + 1;
        if used + cost > limit {
            break;
        }
        used += cost;
        kept.push(entry);
    }
    let omitted = entries.len() - kept.len();
    (kept, omitted)
}

fn shorten_entry(entry: &str, entry_limit: usize) -> String {
    if entry.chars().count() <= entry_limit {
        return entry.to_string();
    }
    let mut short: String = entry.chars().take(entry_limit.saturating_sub(1)).collect();
    short.push('…');
    short
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_within_the_limit_is_unchanged_byte_for_byte() {
        let text = "- один\n- два\n";
        assert_eq!(clip(text, 100), (text.to_string(), 0));
        assert_eq!(clip("", 10), (String::new(), 0));
        // Exactly at the limit is still "fits".
        assert_eq!(clip("abc", 3).0, "abc");
    }

    #[test]
    fn long_text_is_cut_on_a_line_boundary_and_says_how_much_was_dropped() {
        let lines: Vec<String> = (0..200).map(|i| format!("- строка номер {i} с текстом")).collect();
        let text = lines.join("\n");
        let (clipped, omitted) = clip(&text, 500);
        assert!(omitted > 0);
        assert!(clipped.chars().count() <= 500, "{} chars", clipped.chars().count());
        assert!(
            clipped.contains(&format!("…ещё {omitted} символов не показано")),
            "{clipped}"
        );
        // The last kept line is whole: the next char after the cut is the
        // omitted line's newline, not the middle of a bullet.
        let body = clipped.split("\n…ещё").next().unwrap();
        for line in body.lines() {
            assert!(line.starts_with("- строка номер "), "broken line: {line}");
        }
    }

    #[test]
    fn a_single_giant_line_is_cut_by_character_without_a_zero_tail() {
        let text = "x".repeat(1000);
        let (clipped, omitted) = clip(&text, 100);
        assert!(omitted > 800, "omitted {omitted}");
        assert!(clipped.chars().count() <= 100);
        assert!(clipped.contains(&format!("…ещё {omitted} символов не показано")));
        assert!(!clipped.contains("…ещё 0 "));
    }

    #[test]
    fn clip_list_drops_whole_entries_and_respects_the_entry_cap() {
        let entries: Vec<String> = vec![
            "a".repeat(300),
            "short".to_string(),
            "another".to_string(),
        ];
        // Entry cap: the first entry is shortened with an ellipsis, not split.
        let (kept, omitted) = clip_list(&entries, 10_000, ENTRY_CHARS);
        assert_eq!(omitted, 0);
        assert_eq!(kept[0].chars().count(), ENTRY_CHARS);
        assert!(kept[0].ends_with('…'));
        // Total cap: only the first entry fits 100 chars, the rest are
        // reported as dropped.
        let (kept, omitted) = clip_list(&entries, 100, ENTRY_CHARS);
        assert_eq!(kept.len(), 0);
        assert_eq!(omitted, 3);
        // Two short entries fit a 12-char budget (6+1 each).
        let short = vec!["abcde".to_string(), "fghij".to_string(), "klmno".to_string()];
        let (kept, omitted) = clip_list(&short, 12, ENTRY_CHARS);
        assert_eq!(kept, vec!["abcde", "fghij"]);
        assert_eq!(omitted, 1);
    }
}
