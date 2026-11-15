//! Replay the checked-in fuzz corpora (`fuzz/corpus/<target>/seed*` and `regression-*`)
//! through the same invariants as their harnesses, so every past fuzz finding stays fixed in
//! the ordinary test suite (stable toolchain, every push), not only in the manual/weekly
//! nightly fuzz lane:
//!
//! - `rql_parse` (`fuzz/fuzz_targets/rql_parse.rs`): keep `check` in sync;
//! - `preset_expansion` (`fuzz/fuzz_targets/preset_expansion.rs`): keep `check_presets` in
//!   sync. Each input must also finish within [`PRESET_INPUT_DEADLINE`], so a regression of
//!   the amplification bound fails here instead of exhausting memory only under libFuzzer.

#[path = "support/linked_deps.rs"]
mod linked_deps;

use rdump::contracts::ErrorCode;
use rdump::parser::{AstNode, LogicalOperator, PredicateKey, normalize_query, parse_query};
use std::path::{Path, PathBuf};

/// Production worker-thread stack size (matches the fuzz harness).
const WORKER_STACK_BYTES: usize = 2 << 20;

/// An expression tree with `&`/`|` chains flattened (equal up to associativity).
#[derive(Debug, PartialEq)]
enum Flat {
    Predicate(PredicateKey, String),
    Chain(LogicalOperator, Vec<Flat>),
    Not(Box<Flat>),
}

fn flatten(node: &AstNode) -> Flat {
    match node {
        AstNode::Predicate(key, value) => Flat::Predicate(key.clone(), value.clone()),
        AstNode::Not(inner) => Flat::Not(Box::new(flatten(inner))),
        AstNode::LogicalOp(op, left, right) => {
            let mut operands = Vec::new();
            for side in [left, right] {
                match flatten(side) {
                    Flat::Chain(inner_op, inner) if inner_op == *op => operands.extend(inner),
                    other @ (Flat::Predicate(..) | Flat::Chain(..) | Flat::Not(..)) => {
                        operands.push(other);
                    },
                }
            }
            Flat::Chain(*op, operands)
        },
    }
}

#[expect(
    clippy::panic,
    clippy::expect_used,
    reason = "fuzz invariant oracle: a violation must fail the replay test"
)]
fn check(query: &str) {
    match parse_query(query) {
        Ok(ast) => {
            let normalized = normalize_query(query)
                .unwrap_or_else(|err| panic!("accepted query failed to normalize: {err:#}"));
            let reparsed = parse_query(&normalized).unwrap_or_else(|err| {
                panic!("normalized query must parse again: {normalized:?}: {err:#}")
            });
            assert_eq!(
                flatten(&reparsed),
                flatten(&ast),
                "normalization changed meaning: {query:?} -> {normalized:?}"
            );
            let twice = normalize_query(&normalized).expect("normalized query normalizes");
            assert_eq!(twice, normalized, "normalization is not idempotent");
        },
        Err(err) => {
            let code = rdump::request::classify_error(&err).code;
            assert_eq!(
                code,
                ErrorCode::QueryValidation,
                "parser rejection not classified as query validation: {err:#}"
            );
        },
    }
}

fn corpus_dir() -> PathBuf {
    corpus_dir_for("rql_parse")
}

fn corpus_dir_for(target: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fuzz/corpus")
        .join(target)
}

/// Upper bound on one `preset_expansion` input: the amplification regression resolved for
/// 31 s (12.4 GB) before the total-bytes cap; with it, the load fails in milliseconds.
const PRESET_INPUT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(20);

/// The `preset_expansion` harness's invariants, run against a temporary project with no
/// global layer.
#[expect(
    clippy::panic,
    clippy::expect_used,
    reason = "fuzz invariant oracle: a violation must fail the replay test"
)]
fn check_presets(text: &str) {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join(".rdump.toml"), text).expect("write config");
    let report = match rdump::config::load_config_report_for_dir_with_global(dir.path(), None) {
        Ok(report) => report,
        Err(err) => {
            let code = rdump::request::classify_error(&err).code;
            assert_eq!(
                code,
                ErrorCode::Config,
                "config load failure not classified as config: {err:#}"
            );
            return;
        },
    };
    for (name, resolved) in &report.resolved_presets {
        if let Err(err) = parse_query(&resolved.query) {
            panic!("resolved preset {name:?} query does not parse: {err:#}");
        }
    }
    let names: Vec<String> = report.resolved_presets.keys().cloned().collect();
    if !names.is_empty()
        && let Err(err) = rdump::config::join_report_presets(&names, &report)
    {
        let code = rdump::request::classify_error(&err).code;
        assert!(
            matches!(code, ErrorCode::Config | ErrorCode::QueryValidation),
            "joining presets failed with {code:?}: {err:#}"
        );
    }
}

/// Checked-in `rql_parse` corpus files: `seed*` and `regression-*` (generated inputs are
/// gitignored).
fn checked_in_inputs() -> Vec<PathBuf> {
    checked_in_inputs_for(&corpus_dir())
}

#[expect(
    clippy::expect_used,
    reason = "test fixture helper; an unreadable corpus should abort the test"
)]
fn checked_in_inputs_for(dir: &Path) -> Vec<PathBuf> {
    let mut inputs: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("read the fuzz corpus")
        .map(|entry| entry.expect("corpus entry").path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("seed") || name.starts_with("regression-"))
        })
        .collect();
    inputs.sort();
    inputs
}

#[test]
fn rql_parse_fuzz_corpus_upholds_harness_invariants() {
    let inputs = checked_in_inputs();
    assert!(
        inputs
            .iter()
            .filter(|path| path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("regression-")))
            .count()
            >= 12,
        "expected the checked-in regression seeds under {}",
        corpus_dir().display()
    );
    for path in inputs {
        let bytes = std::fs::read(&path).expect("read corpus input");
        // The harness ignores non-UTF-8 input.
        let Ok(query) = String::from_utf8(bytes) else {
            continue;
        };
        let label = path.display().to_string();
        let outcome = std::thread::Builder::new()
            .stack_size(WORKER_STACK_BYTES)
            .spawn(move || check(&query))
            .expect("spawn worker-sized thread")
            .join();
        assert!(outcome.is_ok(), "fuzz corpus input failed: {label}");
    }
}

#[test]
fn preset_expansion_fuzz_corpus_upholds_harness_invariants() {
    let inputs = checked_in_inputs_for(&corpus_dir_for("preset_expansion"));
    assert!(
        inputs.iter().any(|path| path
            .file_name()
            .is_some_and(|name| name == "regression-metadata-amplification")),
        "expected the amplification regression seed"
    );
    for path in inputs {
        let bytes = std::fs::read(&path).expect("read corpus input");
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let label = path.display().to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        let _worker = std::thread::Builder::new()
            .stack_size(WORKER_STACK_BYTES)
            .spawn(move || {
                let outcome = std::panic::catch_unwind(|| check_presets(&text));
                let _sent = tx.send(outcome.is_ok());
            })
            .expect("spawn worker-sized thread");
        match rx.recv_timeout(PRESET_INPUT_DEADLINE) {
            Ok(passed) => assert!(passed, "fuzz corpus input failed: {label}"),
            Err(_) => panic!("fuzz corpus input exceeded {PRESET_INPUT_DEADLINE:?}: {label}"),
        }
    }
}
