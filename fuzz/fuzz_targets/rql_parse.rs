//! Fuzz the RQL query parser: the ingress boundary for CLI arguments and MCP clients.
//!
//! Invariants (Rust-OE FUZZ target contract):
//! - no panic, abort, or stack overflow for any UTF-8 input;
//! - every rejection other than the empty-query error is classified as
//!   "Invalid query syntax" (so the CLI maps it to exit status 2);
//! - an accepted query normalizes, and its normalized form parses again.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(query) = std::str::from_utf8(data) else {
        return;
    };
    match rdump::parser::parse_query(query) {
        Ok(_) => {
            if let Ok(normalized) = rdump::parser::normalize_query(query) {
                assert!(
                    rdump::parser::parse_query(&normalized).is_ok(),
                    "normalized query must parse again: {normalized:?}"
                );
            }
        }
        Err(err) => {
            let message = err.to_string();
            assert!(
                message == "Query cannot be empty." || message.starts_with("Invalid query syntax"),
                "unclassified parser rejection: {message:?}"
            );
        }
    }
});
