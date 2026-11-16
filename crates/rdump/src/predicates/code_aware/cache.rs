//! Process-wide cache of compiled tree-sitter queries.

use super::profiles;
use crate::parser::PredicateKey;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use tree_sitter::Query;

/// Compiled queries keyed by (language profile key, predicate key).
type QueryCache = HashMap<(String, PredicateKey), Arc<Query>>;

// Lock poisoning is recovered from: entries are immutable once inserted, so a panic in
// another thread cannot leave the map logically inconsistent.
static QUERY_CACHE: LazyLock<RwLock<QueryCache>> = LazyLock::new(|| RwLock::new(HashMap::new()));
static QUERY_CACHE_HITS: LazyLock<AtomicUsize> = LazyLock::new(|| AtomicUsize::new(0));
static QUERY_CACHE_MISSES: LazyLock<AtomicUsize> = LazyLock::new(|| AtomicUsize::new(0));

/// Return the compiled tree-sitter query for `key` in `profile`, compiling it on first use.
///
/// Compilation happens outside the write lock; if two threads race, the first inserted
/// query wins and both receive it.
pub(super) fn compiled_query(
    profile_key: &str,
    profile: &'static profiles::LanguageProfile,
    key: &PredicateKey,
    query: &str,
) -> Result<Arc<Query>> {
    let cache_key = (profile_key.to_string(), key.clone());

    if let Some(compiled) = QUERY_CACHE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&cache_key)
        .map(Arc::clone)
    {
        let _previous_hits = QUERY_CACHE_HITS.fetch_add(1, Ordering::SeqCst);
        return Ok(compiled);
    }
    let _previous_misses = QUERY_CACHE_MISSES.fetch_add(1, Ordering::SeqCst);

    let compiled = Arc::new(
        Query::new(&profile.language, query)
            .with_context(|| format!("failed to compile tree-sitter query for key {key:?}"))?,
    );

    let mut cache = QUERY_CACHE.write().unwrap_or_else(PoisonError::into_inner);
    Ok(Arc::clone(cache.entry(cache_key).or_insert(compiled)))
}

/// Cumulative (hits, misses) for the compiled-query cache.
pub(super) fn cache_metrics_snapshot() -> (usize, usize) {
    (
        QUERY_CACHE_HITS.load(Ordering::SeqCst),
        QUERY_CACHE_MISSES.load(Ordering::SeqCst),
    )
}
