//! Tree-sitter language profile for `elixir` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Elixir language.
pub(super) fn create_elixir_profile() -> LanguageProfile {
    let language = tree_sitter_elixir::LANGUAGE.into();
    let mut queries = HashMap::new();

    // Broad identifier/alias matching to keep queries simple and compatible across grammar versions.
    let ident_query = "[(identifier) @match (alias) @match (atom) @match]";

    set_query(&mut queries, PredicateKey::Def, ident_query.to_string());
    set_query(&mut queries, PredicateKey::Func, ident_query.to_string());
    set_query(&mut queries, PredicateKey::Call, ident_query.to_string());
    set_query(&mut queries, PredicateKey::Import, ident_query.to_string());
    set_query(&mut queries, PredicateKey::Module, ident_query.to_string());
    set_query(
        &mut queries,
        PredicateKey::Protocol,
        ident_query.to_string(),
    );

    // Comments / Strings.
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "(string) @match".to_string(),
    );

    LanguageProfile {
        name: "Elixir",
        extensions: vec!["ex", "exs"],
        language,
        queries,
    }
}
