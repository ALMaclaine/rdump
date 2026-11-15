//! Replay the checked-in `rql_parse` fuzz corpus (`fuzz/corpus/rql_parse/seed*` and
//! `regression-*`) through the same invariants as `fuzz/fuzz_targets/rql_parse.rs`, so every
//! past fuzz finding stays fixed in the ordinary test suite (stable toolchain, every push),
//! not only in the manual/weekly nightly fuzz lane.
//!
//! Keep `check` in sync with the fuzz harness.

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
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/rql_parse")
}

/// Checked-in corpus files: `seed*` and `regression-*` (generated inputs are gitignored).
#[expect(
    clippy::expect_used,
    reason = "test fixture helper; an unreadable corpus should abort the test"
)]
fn checked_in_inputs() -> Vec<PathBuf> {
    let mut inputs: Vec<PathBuf> = std::fs::read_dir(corpus_dir())
        .expect("read fuzz/corpus/rql_parse")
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
