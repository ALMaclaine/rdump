//! Tree-sitter language profile for `zig` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Zig language.
pub(super) fn create_zig_profile() -> LanguageProfile {
    let language = tree_sitter_zig::LANGUAGE.into();
    let mut queries = HashMap::new();

    // Definitions
    let ident = "(identifier) @match";

    set_query(&mut queries, PredicateKey::Def, ident.to_string());
    set_query(&mut queries, PredicateKey::Func, ident.to_string());
    set_query(&mut queries, PredicateKey::Struct, ident.to_string());
    set_query(&mut queries, PredicateKey::Enum, ident.to_string());
    set_query(&mut queries, PredicateKey::Type, ident.to_string());

    // Imports (@import).
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(builtin_identifier) @match".to_string(),
    );

    // Calls
    set_query(&mut queries, PredicateKey::Call, ident.to_string());

    // Comments / Strings
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(line_comment) @match".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[(string) @match (multiline_string) @match]".to_string(),
    );

    LanguageProfile {
        name: "Zig",
        extensions: vec!["zig"],
        language,
        queries,
    }
}
