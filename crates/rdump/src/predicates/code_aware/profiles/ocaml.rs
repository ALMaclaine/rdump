//! Tree-sitter language profile for `ocaml` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the OCaml language.
pub(super) fn create_ocaml_profile() -> LanguageProfile {
    let language = tree_sitter_ocaml::LANGUAGE_OCAML.into();
    let mut queries = HashMap::new();

    // Broad identifier capture to stay compatible across grammar versions.
    // Function/value definitions via let-binding pattern.
    let def_query = "(let_binding pattern: (_binding_pattern) @match)";

    set_query(&mut queries, PredicateKey::Def, def_query.to_string());
    set_query(&mut queries, PredicateKey::Func, def_query.to_string());
    // Type definitions: `type color = ...` captures `color`.
    set_query(
        &mut queries,
        PredicateKey::Type,
        "(type_binding name: (type_constructor) @match)".to_string(),
    );

    // `open Module` is the import statement.
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(open_module) @match".to_string(),
    );

    // Calls: the applied function's name (`map` in `List.map f xs`).
    set_query(
        &mut queries,
        PredicateKey::Call,
        "(application_expression function: (value_path (value_name) @match))".to_string(),
    );

    // Module definitions: `module Stack = struct ... end` captures `Stack`.
    set_query(
        &mut queries,
        PredicateKey::Module,
        "(module_binding (module_name) @match)".to_string(),
    );

    // Comments / Strings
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
        name: "OCaml",
        extensions: vec!["ml", "mli"],
        language,
        queries,
    }
}
