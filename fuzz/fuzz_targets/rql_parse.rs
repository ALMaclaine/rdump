//! Fuzz the RQL query parser: the ingress boundary for CLI arguments and MCP clients.
//!
//! Invariants (Rust-OE FUZZ target contract):
//! - no panic, abort, or stack overflow for any UTF-8 input, on a 2 MiB stack — the size
//!   of the Tokio and rayon worker threads that parse queries in production (libFuzzer's
//!   main thread is far larger and hid a stack overflow);
//! - every rejection is classified as `QueryValidation` (CLI exit status 2);
//! - an accepted query normalizes, or normalization refuses (`QueryValidation`) because the
//!   canonical form would exceed the byte limit; the normalized form parses to an equivalent tree
//!   (equal up to the associativity of `&`/`|` chains, which normalization flattens);
//! - normalization is idempotent.
//! - every accepted `changed:` value is either a reserved scope (`worktree`, `staged`, empty)
//!   or a revision git cannot read as an option or split into several arguments: at most
//!   256 bytes, not starting with `-`, with no whitespace or control character. The check is
//!   `rdump::predicates::validate_predicate_value`, the one a search runs before git.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rdump::contracts::ErrorCode;
use rdump::parser::{AstNode, LogicalOperator, PredicateKey, normalize_query, parse_query};

/// Production worker-thread stack size.
const WORKER_STACK_BYTES: usize = 2 << 20;

/// An expression tree with `&`/`|` chains flattened, so trees that differ only in
/// associativity compare equal.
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
                    other => operands.push(other),
                }
            }
            Flat::Chain(*op, operands)
        }
    }
}

/// Collects every `changed:` value in `node`.
fn changed_values<'a>(node: &'a AstNode, values: &mut Vec<&'a str>) {
    match node {
        AstNode::Predicate(PredicateKey::Changed, value) => values.push(value),
        AstNode::Predicate(..) => {}
        AstNode::Not(inner) => changed_values(inner, values),
        AstNode::LogicalOp(_, left, right) => {
            changed_values(left, values);
            changed_values(right, values);
        }
    }
}

/// Whether git could take `value` as an option or as more than one argument.
fn unsafe_for_git(value: &str) -> bool {
    !matches!(value, "" | "worktree" | "staged")
        && (value.len() > 256
            || value.starts_with('-')
            || value.chars().any(|ch| ch.is_control() || ch.is_whitespace()))
}

fn check(query: &str) {
    match parse_query(query) {
        Ok(ast) => {
            let mut values = Vec::new();
            changed_values(&ast, &mut values);
            for value in values {
                let accepted =
                    rdump::predicates::validate_predicate_value(&PredicateKey::Changed, value)
                        .is_ok();
                assert!(
                    !(accepted && unsafe_for_git(value)),
                    "changed: accepted a value git could read as an option: {value:?}"
                );
            }
            let normalized = match normalize_query(query) {
                Ok(normalized) => normalized,
                // The canonical form can outgrow the byte limit (aliases expand, values gain
                // quotes); normalization then refuses rather than return an invalid query.
                Err(err) if err.to_string().contains("normalized query is") => {
                    let code = rdump::request::classify_error(&err).code;
                    assert_eq!(
                        code,
                        ErrorCode::QueryValidation,
                        "oversized normalization not classified as query validation: {err:#}"
                    );
                    return;
                }
                Err(err) => panic!("accepted query failed to normalize: {err:#}"),
            };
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
        }
        Err(err) => {
            let code = rdump::request::classify_error(&err).code;
            assert_eq!(
                code,
                ErrorCode::QueryValidation,
                "parser rejection not classified as query validation: {err:#}"
            );
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let Ok(query) = std::str::from_utf8(data) else {
        return;
    };
    let query = query.to_owned();
    let outcome = std::thread::Builder::new()
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || check(&query))
        .expect("spawn worker-sized thread")
        .join();
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
});
