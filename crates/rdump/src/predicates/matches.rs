//! `matches:` — regular-expression search over file content.

use super::PredicateEvaluator;
use crate::evaluator::{FileContext, MatchResult};
use crate::limits::MAX_REGEX_EVAL_DURATION;
use crate::parser::PredicateKey;
use anyhow::Result;
use std::time::Instant;
use tree_sitter::Range;

pub(super) struct MatchesEvaluator;
impl PredicateEvaluator for MatchesEvaluator {
    fn evaluate(
        &self,
        context: &mut FileContext,
        _key: &PredicateKey,
        value: &str,
    ) -> Result<MatchResult> {
        let content = context.get_content()?;
        let re = super::build_bounded_regex(value)?;

        let mut ranges = Vec::new();
        let start = Instant::now();
        // Running offset (linear, and exact for `\r\n` endings); lines match `str::lines`.
        let mut line_start = 0usize;
        for (i, raw_line) in content.split_inclusive('\n').enumerate() {
            let start_byte = line_start;
            line_start += raw_line.len();
            let line = raw_line
                .strip_suffix('\n')
                .map_or(raw_line, |l| l.strip_suffix('\r').unwrap_or(l));
            if i % 100 == 0 && start.elapsed() > MAX_REGEX_EVAL_DURATION {
                anyhow::bail!("regex evaluation timed out");
            }
            if re.is_match(line) {
                let end_byte = start_byte + line.len();
                ranges.push(Range {
                    start_byte,
                    end_byte,
                    start_point: tree_sitter::Point { row: i, column: 0 },
                    end_point: tree_sitter::Point {
                        row: i,
                        column: line.len(),
                    },
                });
            }
        }
        Ok(MatchResult::Hunks(ranges))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;
    use tempfile::NamedTempFile;

    fn create_temp_file(content: &str) -> NamedTempFile {
        let mut file = NamedTempFile::new().unwrap();
        write!(file, "{}", content).unwrap();
        file
    }

    #[test]
    fn test_matches_evaluator() {
        let file = create_temp_file("version = \"0.1.0\"\nauthor = \"test\"");
        let mut context = FileContext::new(file.path().to_path_buf(), PathBuf::from("/"));
        let evaluator = MatchesEvaluator;
        // Simple regex
        assert!(
            evaluator
                .evaluate(
                    &mut context,
                    &PredicateKey::Matches,
                    r#"version = "[0-9]+\.[0-9]+\.[0-9]+""#
                )
                .unwrap()
                .is_match()
        );
        // Test regex that finds a line
        assert!(
            evaluator
                .evaluate(&mut context, &PredicateKey::Matches, r#"author = "test""#)
                .unwrap()
                .is_match()
        );
        assert!(
            !evaluator
                .evaluate(
                    &mut context,
                    &PredicateKey::Matches,
                    r#"^version = "1.0.0"$"#
                )
                .unwrap()
                .is_match()
        );
    }

    /// Byte ranges come from a running offset: exact with `\r\n` endings (the old
    /// `lines().take(i)` sum assumed one-byte terminators and was quadratic).
    #[test]
    fn match_ranges_are_exact_with_crlf_line_endings() {
        let content = "a\r\nneedle one\r\nb\nneedle two";
        let file = create_temp_file(content);
        let mut context = FileContext::new(file.path().to_path_buf(), PathBuf::from("/"));
        let MatchResult::Hunks(ranges) = MatchesEvaluator
            .evaluate(&mut context, &PredicateKey::Matches, "needle")
            .unwrap()
        else {
            panic!("matches returns hunks");
        };
        let found: Vec<&str> = ranges
            .iter()
            .filter_map(|range| content.get(range.start_byte..range.end_byte))
            .collect();
        assert_eq!(found, ["needle one", "needle two"]);
        assert_eq!(ranges.get(1).map(|range| range.start_point.row), Some(3));
    }
}
