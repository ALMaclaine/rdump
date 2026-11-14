//! Deterministic pseudo-random RQL inputs that must parse or fail without panicking.
#![cfg(test)]

#[path = "support/linked_deps.rs"]
mod linked_deps;

use rdump::parser::parse_query;

fn next_u64(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state
}

fn build_query(seed: &mut u64) -> String {
    const TOKENS: &[&str] = &[
        "ext:rs",
        "func:main",
        "contains:todo",
        "matches:[a-z]+",
        "path:src",
        "name:test_*.rs",
        "!",
        "&",
        "|",
        "(",
        ")",
        "\"unterminated",
        "::::",
        " ",
    ];

    let parts = (0..12)
        .map(|_| {
            let len = u64::try_from(TOKENS.len()).expect("token table length fits in u64");
            let index = usize::try_from(next_u64(seed) % len).expect("index below table length");
            TOKENS
                .get(index)
                .copied()
                .expect("index is reduced modulo the table length")
        })
        .collect::<Vec<_>>();

    parts.join(" ")
}

#[test]
fn parser_fuzzish_queries_do_not_panic() {
    let mut seed = 0x5eed_u64;

    for _ in 0..512 {
        let query = build_query(&mut seed);
        let result = std::panic::catch_unwind(|| parse_query(&query));
        assert!(result.is_ok(), "parser panicked on query: {query}");
    }
}
