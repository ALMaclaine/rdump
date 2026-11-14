//! Tree-sitter language profile for `go` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Go language.
pub(super) fn create_go_profile() -> LanguageProfile {
    let language = tree_sitter_go::LANGUAGE.into();
    let mut queries = HashMap::new();

    let type_query = "(type_declaration (type_spec name: (type_identifier) @match))";
    let func_query = "[ (function_declaration name: (identifier) @match) (method_declaration name: (field_identifier) @match) ]";

    // --- Definitions ---
    let struct_query =
        "(type_declaration (type_spec name: (type_identifier) @match type: (struct_type)))";
    let interface_query =
        "(type_declaration (type_spec name: (type_identifier) @match type: (interface_type)))";

    set_query(
        &mut queries,
        PredicateKey::Def,
        [type_query, func_query].join("\n"),
    );
    set_query(&mut queries, PredicateKey::Struct, struct_query.to_string());
    set_query(
        &mut queries,
        PredicateKey::Interface,
        interface_query.to_string(),
    );
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());

    // --- Functions & Calls ---
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());
    set_query(&mut queries, PredicateKey::Call, "(call_expression function: [ (identifier) @match (selector_expression field: (field_identifier) @match) ])".to_string());

    // --- Other ---
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(import_declaration) @match".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[ (interpreted_string_literal) @match (raw_string_literal) @match ]".to_string(),
    );

    LanguageProfile {
        name: "Go",
        extensions: vec!["go"],
        language,
        queries,
    }
}
