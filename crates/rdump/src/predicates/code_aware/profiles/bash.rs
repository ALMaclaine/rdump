//! Tree-sitter language profile for `bash` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for shell scripts (Bash).
pub(super) fn create_bash_profile() -> LanguageProfile {
    let language = tree_sitter_bash::LANGUAGE.into();
    let mut queries = HashMap::new();

    // --- Definitions ---
    let func_query = "(function_definition name: (word) @match)";
    set_query(&mut queries, PredicateKey::Def, func_query.to_string());
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());

    // --- Imports (source) ---
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(command) @match".to_string(),
    );

    // --- Calls ---
    set_query(
        &mut queries,
        PredicateKey::Call,
        "(command) @match".to_string(),
    );

    // --- Comments / Strings ---
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[ (string) @match (raw_string) @match ]".to_string(),
    );

    LanguageProfile {
        name: "Bash",
        extensions: vec!["sh", "bash"],
        language,
        queries,
    }
}
