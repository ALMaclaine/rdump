//! Token estimates and the `max_total_tokens` budget: what each item and page reports, how
//! a budget ends a page, and that the next page resumes exactly where it stopped.
#![cfg(test)]

#[path = "support/linked_deps.rs"]
mod linked_deps;

use rdump::SearchRuntime;
use rdump::contracts::{
    LimitValue, Limits, OutputMode, SearchItem, SearchRequest, SearchStatus, TokenEstimatorKind,
};
use rdump::request::{
    SearchRequestPager, capability_metadata, execute_search_request, item_tokens_estimate,
};
use std::path::Path;

/// Five 40-byte files, `a.txt` to `e.txt`: 10 estimated tokens each.
fn five_files() -> tempfile::TempDir {
    let temp = tempfile::tempdir().expect("tempdir");
    for name in ["a", "b", "c", "d", "e"] {
        std::fs::write(
            temp.path().join(format!("{name}.txt")),
            format!("{name}{}", "x".repeat(39)),
        )
        .expect("fixture");
    }
    temp
}

fn full_request(root: &Path, max_total_tokens: LimitValue) -> SearchRequest {
    SearchRequest {
        query: "ext:txt".to_string(),
        root: Some(root.display().to_string()),
        output: Some(OutputMode::Full),
        limits: Some(Limits {
            max_total_tokens,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn names(results: &[SearchItem]) -> Vec<String> {
    results
        .iter()
        .map(|item| {
            if let SearchItem::Full { path, .. } = item {
                Path::new(path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .to_string()
            } else {
                format!("<not a full item: {item:?}>")
            }
        })
        .collect()
}

fn first(response: &rdump::contracts::SearchResponse) -> &SearchItem {
    response.results.first().expect("at least one result")
}

#[test]
fn a_token_budget_ends_the_page_and_the_next_page_resumes_after_it() {
    let temp = five_files();
    // 25 tokens fit two 10-token files; a third would make 30.
    let request = full_request(temp.path(), LimitValue::Value(25));
    let mut pager = SearchRequestPager::with_runtime(SearchRuntime::real_fs(), &request, "s", None)
        .expect("pager");

    let first = pager.next_page(|_| {}).expect("first page");
    assert_eq!(names(&first.results), ["a.txt", "b.txt"]);
    assert!(first.truncated);
    assert_eq!(first.truncation_reason.as_deref(), Some("token_budget"));
    assert_eq!(first.status, SearchStatus::TruncatedSuccess);
    assert_eq!(first.estimated_tokens, 20);
    assert_eq!(first.token_estimator, "bytes_div_4");
    assert_eq!(first.next_offset, Some(2));

    let second = pager.next_page(|_| {}).expect("second page");
    assert_eq!(
        names(&second.results),
        ["c.txt", "d.txt"],
        "no file skipped or repeated"
    );
    assert_eq!(second.next_offset, Some(4));

    let last = pager.next_page(|_| {}).expect("last page");
    assert_eq!(names(&last.results), ["e.txt"]);
    assert!(!last.truncated);
    assert_eq!(last.estimated_tokens, 10);

    // A host that resumes by offset (a fresh pager) starts at the first file not returned.
    let mut resumed = full_request(temp.path(), LimitValue::Value(25));
    resumed.offset = first.next_offset.expect("next offset");
    let page = execute_search_request(&resumed).expect("resumed page");
    assert_eq!(names(&page.results), ["c.txt", "d.txt"]);
}

#[test]
fn the_first_item_is_returned_even_when_it_exceeds_the_token_budget() {
    let temp = five_files();
    let response =
        execute_search_request(&full_request(temp.path(), LimitValue::Value(1))).expect("search");
    assert_eq!(names(&response.results), ["a.txt"]);
    assert_eq!(response.truncation_reason.as_deref(), Some("token_budget"));
    assert_eq!(response.estimated_tokens, 10);
}

#[test]
fn without_a_token_budget_every_result_fits_and_tokens_are_still_estimated() {
    let temp = five_files();
    let response =
        execute_search_request(&full_request(temp.path(), LimitValue::Unset)).expect("search");
    assert_eq!(response.results.len(), 5);
    assert!(!response.truncated);
    assert_eq!(response.estimated_tokens, 50);
    for item in &response.results {
        assert_eq!(item_tokens_estimate(item), Some(10));
    }
}

#[test]
fn items_estimate_the_text_they_carry() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("hay.txt"), "one needle here\n").expect("fixture");
    let mut request = SearchRequest {
        query: "contains:needle".to_string(),
        root: Some(temp.path().display().to_string()),
        output: Some(OutputMode::Matches),
        ..Default::default()
    };

    let with_text = execute_search_request(&request).expect("matches");
    assert_eq!(with_text.results.len(), 1);
    let SearchItem::Matches { matches, .. } = first(&with_text) else {
        panic!("expected matches");
    };
    let text_tokens: usize = matches
        .iter()
        .filter_map(|matched| matched.text.as_deref())
        .map(|text| text.len().div_ceil(4))
        .sum();
    assert!(text_tokens > 0, "the match carries text");
    assert_eq!(item_tokens_estimate(first(&with_text)), Some(text_tokens));
    assert_eq!(with_text.estimated_tokens, text_tokens);

    request.include_match_text = false;
    let without_text = execute_search_request(&request).expect("matches without text");
    assert_eq!(
        item_tokens_estimate(first(&without_text)),
        None,
        "no text, no estimate"
    );
    assert_eq!(without_text.estimated_tokens, 0);

    request.include_match_text = true;
    request.output = Some(OutputMode::Snippets);
    request.context_lines = Some(0);
    let snippets = execute_search_request(&request).expect("snippets");
    let SearchItem::Snippets {
        snippets: blocks,
        tokens_estimate,
        ..
    } = first(&snippets)
    else {
        panic!("expected snippets");
    };
    let text_bytes: usize = blocks.iter().map(|block| block.text.len()).sum();
    assert_eq!(*tokens_estimate, Some(text_bytes.div_ceil(4)));

    request.output = Some(OutputMode::Paths);
    let paths = execute_search_request(&request).expect("paths");
    assert_eq!(item_tokens_estimate(first(&paths)), None);
    assert_eq!(paths.estimated_tokens, 0);
}

#[test]
fn requests_accept_max_total_tokens_and_capabilities_name_the_estimator() {
    let request: SearchRequest = serde_json::from_value(serde_json::json!({
        "query": "ext:rs",
        "limits": { "max_total_tokens": 4000 }
    }))
    .expect("max_total_tokens is a known limit");
    assert_eq!(
        request.limits.expect("limits").max_total_tokens,
        LimitValue::Value(4000)
    );

    let capabilities = capability_metadata();
    assert_eq!(capabilities.token_estimator, "bytes_div_4");
    assert_eq!(
        capabilities.default_limits.max_total_tokens,
        LimitValue::Unlimited,
        "no token budget unless one is requested"
    );
}

/// Three files of 400 `a`s: 100 tokens each under `bytes_div_4`, 50 under `o200k_base`.
fn three_runs_of_a() -> tempfile::TempDir {
    let temp = tempfile::tempdir().expect("tempdir");
    for name in ["a", "b", "c"] {
        std::fs::write(temp.path().join(format!("{name}.txt")), "a".repeat(400)).expect("fixture");
    }
    temp
}

#[test]
fn capabilities_list_every_estimator_this_build_accepts() {
    let capabilities = capability_metadata();
    assert_eq!(capabilities.token_estimator, "bytes_div_4");
    assert_eq!(
        capabilities.token_estimators.first().map(String::as_str),
        Some("bytes_div_4")
    );
    assert_eq!(
        capabilities
            .token_estimators
            .contains(&"o200k_base".to_string()),
        cfg!(feature = "tokenizer")
    );
}

#[test]
fn a_request_names_its_token_estimator_on_the_wire() {
    let request: SearchRequest =
        serde_json::from_str(r#"{"query":"ext:rs","token_estimator":"o200k_base"}"#)
            .expect("parse");
    assert_eq!(request.token_estimator, Some(TokenEstimatorKind::O200kBase));
    let unknown =
        serde_json::from_str::<SearchRequest>(r#"{"query":"ext:rs","token_estimator":"gpt2"}"#);
    assert!(unknown.is_err(), "an unknown estimator is rejected");
}

#[cfg(not(feature = "tokenizer"))]
#[test]
fn o200k_is_an_invalid_request_without_the_tokenizer_feature() {
    let temp = three_runs_of_a();
    let mut request = full_request(temp.path(), LimitValue::Unset);
    request.token_estimator = Some(TokenEstimatorKind::O200kBase);
    let err = execute_search_request(&request).expect_err("not compiled in");
    assert_eq!(
        rdump::request::classify_error(&err).code,
        rdump::contracts::ErrorCode::InvalidRequest
    );
}

#[cfg(feature = "tokenizer")]
#[test]
fn o200k_counts_are_reported_and_named() {
    let temp = three_runs_of_a();
    let mut request = full_request(temp.path(), LimitValue::Unset);
    request.token_estimator = Some(TokenEstimatorKind::O200kBase);
    let response = execute_search_request(&request).expect("search");
    assert_eq!(response.token_estimator, "o200k_base");
    assert_eq!(names(&response.results), ["a.txt", "b.txt", "c.txt"]);
    for item in &response.results {
        assert_eq!(item_tokens_estimate(item), Some(50), "{item:?}");
    }
    assert_eq!(response.estimated_tokens, 150);
}

#[cfg(feature = "tokenizer")]
#[test]
fn a_token_budget_is_measured_with_the_selected_estimator() {
    let temp = three_runs_of_a();
    // 160 tokens hold one 100-token file under bytes_div_4, all three 50-token files
    // under o200k_base.
    let bytes = execute_search_request(&full_request(temp.path(), LimitValue::Value(160)))
        .expect("bytes search");
    assert_eq!(names(&bytes.results), ["a.txt"]);
    assert_eq!(bytes.truncation_reason.as_deref(), Some("token_budget"));

    let mut request = full_request(temp.path(), LimitValue::Value(160));
    request.token_estimator = Some(TokenEstimatorKind::O200kBase);
    let exact = execute_search_request(&request).expect("o200k search");
    assert_eq!(names(&exact.results), ["a.txt", "b.txt", "c.txt"]);
    assert!(!exact.truncated);
    assert_eq!(exact.estimated_tokens, 150);
}
