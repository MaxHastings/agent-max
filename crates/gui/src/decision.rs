//! Structured Decision Card parser and prompt builders for Director-loop forks.
//!
//! Recognizes Pi-Max's executive-brief `Decision:` blocks in assistant output:
//!
//! ```text
//! Decision: <question>
//! Evidence: <one short sentence>
//! - <label> (Recommended) — <tradeoff>
//! - <label> — <tradeoff>
//! Rule: <one-line priority -> option>
//! ```

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionOption {
    pub label: String,
    pub detail: String,
    pub recommended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionFork {
    pub question: String,
    pub evidence: Option<String>,
    pub options: Vec<DecisionOption>,
    pub rule: Option<String>,
}

/// Parse one or more `Decision:` blocks out of an assistant reply.
/// Returns an empty vector when the reply does not contain a well-formed decision fork.
pub fn parse_decisions(text: &str) -> Vec<DecisionFork> {
    let mut forks = Vec::new();
    let mut current: Option<DecisionFork> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        // Tolerate occasional `<function=Decision:` wrappers from quantized local models.
        let cleaned = line
            .strip_prefix("<function=")
            .unwrap_or(line)
            .trim_start_matches("**")
            .trim_end_matches("**")
            .trim();

        if let Some(rest) = strip_ci_prefix(cleaned, "decision:") {
            if let Some(prev) = current.take() {
                if !prev.options.is_empty() {
                    forks.push(prev);
                }
            }
            let question = rest.trim().to_string();
            if !question.is_empty() {
                current = Some(DecisionFork {
                    question,
                    evidence: None,
                    options: Vec::new(),
                    rule: None,
                });
            }
            continue;
        }

        let Some(fork) = current.as_mut() else {
            continue;
        };

        if let Some(rest) = strip_ci_prefix(cleaned, "evidence:") {
            let ev = rest.trim();
            if !ev.is_empty() {
                fork.evidence = Some(ev.to_string());
            }
            continue;
        }

        if let Some(rest) = strip_ci_prefix(cleaned, "rule of thumb:")
            .or_else(|| strip_ci_prefix(cleaned, "rule:"))
        {
            let r = rest.trim();
            if !r.is_empty() {
                fork.rule = Some(r.to_string());
            }
            continue;
        }

        if let Some(bullet) = cleaned
            .strip_prefix("- ")
            .or_else(|| cleaned.strip_prefix("* "))
        {
            if let Some(opt) = parse_option(bullet) {
                fork.options.push(opt);
            }
        }
    }

    if let Some(last) = current {
        if !last.options.is_empty() {
            forks.push(last);
        }
    }

    forks
}

/// Convert parsed decision forks into a JSON array for the `WKWebView` Decision Card UI.
pub fn forks_to_json(forks: &[DecisionFork]) -> Value {
    Value::Array(
        forks
            .iter()
            .map(|f| {
                json!({
                    "question": f.question,
                    "evidence": f.evidence,
                    "rule": f.rule,
                    "options": f.options.iter().map(|o| json!({
                        "label": o.label,
                        "detail": o.detail,
                        "recommended": o.recommended,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

/// Format the user's chosen answers into a crisp follow-up prompt.
pub fn format_decision_reply(answers: &[(String, String)]) -> String {
    let mut out = String::from("Decisions:\n");
    for (q, a) in answers {
        out.push_str(&format!("- {q} → {a}\n"));
    }
    out.push_str("\nProceed with the next step via propose_task based on these choices.");
    out
}

/// Format a 1-click "Dig deeper" prompt for one decision fork.
pub fn dig_deeper_prompt(question: &str) -> String {
    format!(
        "Dig deeper on this decision without changing any files: {question}\n\
         Explain the concrete long-term consequences and reversibility of each option in 3-5 short bullets, \
         then restate the Decision block cleanly."
    )
}

/// Format a "Let Pi decide" prompt.
pub fn let_pi_decide_prompt(questions: &[String]) -> String {
    if questions.is_empty() {
        return "Choose the cleanest reversible option and propose the next step via propose_task.".to_string();
    }
    format!(
        "Choose the cleanest, most reversible option for each open decision ({}) and immediately propose the next step via propose_task.",
        questions.join("; ")
    )
}

fn strip_ci_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}

fn parse_option(bullet: &str) -> Option<DecisionOption> {
    let trimmed = bullet.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (head, detail) = if let Some((h, d)) = trimmed.split_once(" — ") {
        (h.trim(), d.trim().to_string())
    } else if let Some((h, d)) = trimmed.split_once(" -- ") {
        (h.trim(), d.trim().to_string())
    } else if let Some((h, d)) = trimmed.split_once(" - ") {
        (h.trim(), d.trim().to_string())
    } else {
        (trimmed, String::new())
    };

    let recommended = head.to_ascii_lowercase().contains("(recommended)");
    let label = head
        .replace("(Recommended)", "")
        .replace("(recommended)", "")
        .trim()
        .trim_matches('*')
        .trim()
        .to_string();
    if label.is_empty() {
        return None;
    }
    Some(DecisionOption { label, detail, recommended })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_question_decision_blocks_with_rule_and_evidence() {
        let reply = "\
Decision: What is the review view's source of truth?
Evidence: Only per-write diffs exist today.
- Git worktree review (Recommended) — sees new files and external edits; cheap to reverse.
- Extend write-time diffs — misses external edits; silently wrong for daily use.
Rule: Use git CLI behind one module so gix can replace it later.

Decision: Where should Settings live?
- Modal dialog (Recommended) — keeps the main canvas calm.
- Permanent bottom bar — wastes vertical space.
";
        let forks = parse_decisions(reply);
        assert_eq!(forks.len(), 2);
        assert_eq!(forks[0].question, "What is the review view's source of truth?");
        assert_eq!(forks[0].evidence.as_deref(), Some("Only per-write diffs exist today."));
        assert_eq!(forks[0].options.len(), 2);
        assert!(forks[0].options[0].recommended);
        assert_eq!(forks[0].options[0].label, "Git worktree review");
        assert!(forks[0].rule.as_deref().unwrap().contains("git CLI"));
        assert_eq!(forks[1].options.len(), 2);
    }

    #[test]
    fn handles_multibyte_utf8_lines_without_panicking() {
        let reply = "✅ Done!\n• —→ multi-byte line\n🎯 **Goal** met\n";
        assert!(parse_decisions(reply).is_empty());
    }
}
