//! The perf-review CI lane enforces a budget only for the `RDUMP_PERF_*_MAX_MS` variables it
//! sets: a harness treats an absent variable as "no budget" (local runs only print timings).
//! A key renamed on one side therefore disabled that budget with every lane still green. This
//! test requires the keys the harnesses read and the keys the workflow sets to be the same, and
//! every harness to be run by the lane.

#[path = "support/linked_deps.rs"]
mod linked_deps;

use std::collections::BTreeSet;
use std::path::Path;

const HARNESSES: [&str; 2] = ["perf_smoke", "highlight_perf"];

#[expect(
    clippy::panic,
    reason = "test fixture helper; an unreadable source should abort the test"
)]
fn read(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

/// Every `RDUMP_PERF_<NAME>_MAX_MS` token in `text`.
fn budget_keys(text: &str) -> BTreeSet<String> {
    text.match_indices("RDUMP_PERF_")
        .filter_map(|(start, _)| {
            let key: String = text
                .get(start..)?
                .chars()
                .take_while(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || *ch == '_')
                .collect();
            key.ends_with("_MAX_MS").then_some(key)
        })
        .collect()
}

#[test]
fn perf_budgets_read_by_the_harnesses_are_set_by_the_ci_lane() {
    let workflow = read("../../.github/workflows/rdump-mcp.yml");
    let read_by_harnesses: BTreeSet<String> = HARNESSES
        .iter()
        .flat_map(|harness| budget_keys(&read(&format!("tests/{harness}.rs"))))
        .collect();
    assert!(
        read_by_harnesses.len() >= 7,
        "expected the harness budget keys: {read_by_harnesses:?}"
    );
    assert_eq!(
        budget_keys(&workflow),
        read_by_harnesses,
        "a budget the workflow does not set is never enforced; a key it sets that no harness \
         reads enforces nothing"
    );
    for harness in HARNESSES {
        assert!(
            workflow.contains(&format!("--test {harness} -- --ignored")),
            "the perf-review lane runs the ignored `{harness}` harness"
        );
    }
}

#[test]
fn budget_key_extraction_finds_keys_and_ignores_other_variables() {
    let keys = budget_keys("RDUMP_PERF_A_MAX_MS: \"1\"\nRDUMP_PERF_LOG=1 \"RDUMP_PERF_B2_MAX_MS\"");
    assert_eq!(
        keys.into_iter().collect::<Vec<_>>(),
        ["RDUMP_PERF_A_MAX_MS", "RDUMP_PERF_B2_MAX_MS"]
    );
}
