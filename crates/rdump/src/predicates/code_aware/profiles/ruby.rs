//! Tree-sitter language profile for `ruby` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Ruby language.
pub(super) fn create_ruby_profile() -> LanguageProfile {
    let language = tree_sitter_ruby::LANGUAGE.into();
    let mut queries = HashMap::new();

    // --- Definitions ---
    let class_query = "(class name: (constant) @match)";
    let module_query = "(module name: (constant) @match)";
    let func_query = "
    [
      (method name: (identifier) @match)
      (singleton_method name: (identifier) @match)
    ]
    ";

    set_query(
        &mut queries,
        PredicateKey::Def,
        [class_query, module_query, func_query].join("\n"),
    );
    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(&mut queries, PredicateKey::Type, module_query.to_string());
    set_query(&mut queries, PredicateKey::Module, module_query.to_string());
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());

    // --- Imports ---
    // Ruby import-like statements (`require`, `require_relative`) are method calls; we approximate by matching identifiers.
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(identifier) @match".to_string(),
    );

    // --- Calls ---
    set_query(
        &mut queries,
        PredicateKey::Call,
        "(call method: (identifier) @match)".to_string(),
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
        "[ (string) @match (heredoc_body) @match ]".to_string(),
    );

    LanguageProfile {
        name: "Ruby",
        extensions: vec!["rb"],
        language,
        queries,
    }
}
