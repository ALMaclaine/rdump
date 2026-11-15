//! Fuzz repository configuration loading and preset expansion: the boundary where an
//! untrusted `.rdump.toml` in a searched repository is parsed and its presets resolved
//! (every CLI search and MCP search with a `root` loads it).
//!
//! Invariants (Rust-OE FUZZ target contract):
//! - no panic, abort, or stack overflow for any input, on a 2 MiB stack (production worker
//!   threads);
//! - bounded time and memory: libFuzzer's `-timeout` and `-rss_limit_mb` (set by
//!   `cargo xtask fuzz`) turn exponential include fan-out into a reported crash;
//! - every load failure is classified as `Config`;
//! - every resolved preset query is accepted by the RQL parser (resolution claims to
//!   validate it), and joining all presets fails only as `Config` or `QueryValidation`.
//!
//! Only public `rdump::config` entry points are used, so internal changes to expansion do
//! not break the harness.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rdump::config::{join_report_presets, load_config_report_for_dir_with_global};
use rdump::contracts::ErrorCode;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// Production worker-thread stack size.
const WORKER_STACK_BYTES: usize = 2 << 20;

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A fresh project directory holding `.rdump.toml` with `text`.
fn project(text: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rdump-fuzz-preset-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create fuzz project dir");
    std::fs::write(dir.join(".rdump.toml"), text).expect("write fuzz config");
    dir
}

fn check(text: &str) {
    let dir = project(text);
    // No global layer: the result depends only on the input (FUZZ-2 determinism), never on
    // the host user's own configuration.
    let outcome = load_config_report_for_dir_with_global(&dir, None);
    let report = match outcome {
        Ok(report) => report,
        Err(err) => {
            let code = rdump::request::classify_error(&err).code;
            assert_eq!(
                code,
                ErrorCode::Config,
                "config load failure not classified as config: {err:#}"
            );
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
    };
    for (name, resolved) in &report.resolved_presets {
        if let Err(err) = rdump::parser::parse_query(&resolved.query) {
            panic!("resolved preset {name:?} query does not parse: {err:#}");
        }
    }
    let names: Vec<String> = report.resolved_presets.keys().cloned().collect();
    if !names.is_empty()
        && let Err(err) = join_report_presets(&names, &report)
    {
        let code = rdump::request::classify_error(&err).code;
        assert!(
            matches!(code, ErrorCode::Config | ErrorCode::QueryValidation),
            "joining presets failed with {code:?}: {err:#}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let text = text.to_owned();
    let outcome = std::thread::Builder::new()
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || check(&text))
        .expect("spawn worker-sized thread")
        .join();
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
});
