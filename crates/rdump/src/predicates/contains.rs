//! `contains:` — literal substring search over file content.

use super::PredicateEvaluator;
use crate::evaluator::{FileContext, MatchResult};
use crate::parser::PredicateKey;
use anyhow::Result;
use tree_sitter::Range;

pub(super) struct ContainsEvaluator;

impl PredicateEvaluator for ContainsEvaluator {
    fn evaluate(
        &self,
        context: &mut FileContext,
        _key: &PredicateKey,
        value: &str,
    ) -> Result<MatchResult> {
        let content = context.get_content()?;
        let needle = value.to_lowercase();
        let mut ranges = Vec::new();
        // Running offset: linear in the file (summing the preceding lines for every match was
        // quadratic, ~1.7 h of CPU for a 10 MiB file of matching lines, between budget checks),
        // and exact for `\r\n` endings. Lines match `str::lines`.
        let mut line_start = 0usize;
        for (i, raw_line) in content.split_inclusive('\n').enumerate() {
            let start_byte = line_start;
            line_start += raw_line.len();
            let line = raw_line
                .strip_suffix('\n')
                .map_or(raw_line, |l| l.strip_suffix('\r').unwrap_or(l));
            if line.to_lowercase().contains(&needle) {
                ranges.push(Range {
                    start_byte,
                    end_byte: start_byte + line.len(),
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
    fn test_contains_evaluator() {
        let file = create_temp_file("Hello world\nThis is a test.");
        let mut context = FileContext::new(file.path().to_path_buf(), PathBuf::from("/"));
        let evaluator = ContainsEvaluator;
        assert!(
            evaluator
                .evaluate(&mut context, &PredicateKey::Contains, "world")
                .unwrap()
                .is_match()
        );
        assert!(
            evaluator
                .evaluate(&mut context, &PredicateKey::Contains, "is a test")
                .unwrap()
                .is_match()
        );
        assert!(
            !evaluator
                .evaluate(&mut context, &PredicateKey::Contains, "goodbye")
                .unwrap()
                .is_match()
        );
    }
    /// Byte ranges are exact with `\r\n` endings (the old offset sum assumed one-byte
    /// terminators).
    #[test]
    fn match_ranges_are_exact_with_crlf_line_endings() {
        let content = "a\r\nNeedle one\r\nb\nneedle two";
        let file = create_temp_file(content);
        let mut context = FileContext::new(file.path().to_path_buf(), PathBuf::from("/"));
        let MatchResult::Hunks(ranges) = ContainsEvaluator
            .evaluate(&mut context, &PredicateKey::Contains, "needle")
            .unwrap()
        else {
            panic!("contains returns hunks");
        };
        let found: Vec<&str> = ranges
            .iter()
            .filter_map(|range| content.get(range.start_byte..range.end_byte))
            .collect();
        assert_eq!(found, ["Needle one", "needle two"]);
        assert_eq!(ranges.get(1).map(|range| range.start_point.row), Some(3));
    }

    /// Evaluation is linear in the number of matching lines. With the old per-match offset sum,
    /// 200,000 matching lines took minutes even in release builds (quadratic: 40,000 took 8 s);
    /// linear evaluation takes well under a second in debug builds, so the 20 s bound leaves a
    /// wide margin on a loaded machine and cannot be met by the quadratic version.
    #[test]
    fn many_matching_lines_are_evaluated_in_linear_time() {
        let file = create_temp_file(&"needle x\n".repeat(200_000));
        let mut context = FileContext::new(file.path().to_path_buf(), PathBuf::from("/"));
        let started = std::time::Instant::now();
        let MatchResult::Hunks(ranges) = ContainsEvaluator
            .evaluate(&mut context, &PredicateKey::Contains, "needle")
            .unwrap()
        else {
            panic!("contains returns hunks");
        };
        assert_eq!(ranges.len(), 200_000);
        assert_eq!(
            ranges.last().map(|range| range.start_byte),
            Some(199_999 * 9)
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "took {:?}",
            started.elapsed()
        );
    }
}
