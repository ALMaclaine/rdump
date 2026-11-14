//! Tree-sitter language profile for `haskell` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Haskell language.
pub(super) fn create_haskell_profile() -> LanguageProfile {
    let language = tree_sitter_haskell::LANGUAGE.into();
    let mut queries = HashMap::new();

    // Definitions: use variable nodes to stay compatible across grammar versions.
    let var_query = "(variable) @match";
    set_query(&mut queries, PredicateKey::Def, var_query.to_string());
    set_query(&mut queries, PredicateKey::Func, var_query.to_string());
    set_query(&mut queries, PredicateKey::Type, var_query.to_string());

    // Imports: match variable nodes inside import statements (approximate).
    set_query(&mut queries, PredicateKey::Import, var_query.to_string());

    // Calls: approximate with variables.
    set_query(&mut queries, PredicateKey::Call, var_query.to_string());

    // Module declarations in Haskell
    set_query(
        &mut queries,
        PredicateKey::Module,
        "(module) @match".to_string(),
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
        name: "Haskell",
        extensions: vec!["hs", "lhs"],
        language,
        queries,
    }
}
