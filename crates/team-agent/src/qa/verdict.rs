//! The verdict comment (`[qa-agent] **PASSED|FAILED**` — the coder's QA fix keys on that prefix).

use super::steps::StepResult;
use crate::forge::QA_COMMENT_PREFIX;

/// The verdict comment, lines joined with `\n`.
pub fn comment(passed: bool, steps: &[StepResult], note: Option<&str>) -> String {
    let mut lines = vec![format!("{QA_COMMENT_PREFIX} **{}**", if passed { "PASSED" } else { "FAILED" }), String::new()];
    if let Some(n) = note {
        lines.push(n.to_string());
        lines.push(String::new());
    }
    for s in steps {
        lines.push(format!("- `{}`: {}", s.name, s.status()));
        if s.ran() && !s.passed && !s.tail.trim().is_empty() {
            lines.extend([String::new(), "```".into(), s.tail.trim_end().to_string(), "```".into()]);
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_format() {
        let ok = StepResult { name: "build".into(), skipped: None, exit_code: Some(0), passed: true, tail: String::new() };
        let bad = StepResult { name: "test".into(), skipped: None, exit_code: Some(2), passed: false, tail: "boom".into() };
        let c = comment(false, &[ok, bad], None);
        assert_eq!(c, "[qa-agent] **FAILED**\n\n- `build`: ok\n- `test`: failed (exit 2)\n\n```\nboom\n```");
    }
}
