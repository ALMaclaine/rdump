//! Tree-sitter language profile for `rust` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Rust language.
pub(super) fn create_rust_profile() -> LanguageProfile {
    let language = tree_sitter_rust::LANGUAGE.into();
    let mut queries = HashMap::new();

    let struct_query = "(struct_item name: (_) @match)";
    let enum_query = "(enum_item name: (_) @match)";
    let trait_query = "(trait_item name: (_) @match)";
    let type_query = "(type_item name: (type_identifier) @match)";
    let impl_query = "(impl_item type: (type_identifier) @match)";
    let macro_query = "(macro_definition name: (identifier) @match)";
    let module_query = "(mod_item name: (identifier) @match)";

    let def_query = [
        struct_query,
        enum_query,
        trait_query,
        type_query,
        module_query,
    ]
    .join("\n");

    set_query(&mut queries, PredicateKey::Def, def_query);
    set_query(&mut queries, PredicateKey::Struct, struct_query.to_string());
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());
    set_query(&mut queries, PredicateKey::Trait, trait_query.to_string());
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());
    set_query(&mut queries, PredicateKey::Impl, impl_query.to_string());
    set_query(&mut queries, PredicateKey::Macro, macro_query.to_string());
    set_query(&mut queries, PredicateKey::Module, module_query.to_string());

    // Query for standalone functions and methods in traits or impls.
    set_query(
        &mut queries,
        PredicateKey::Func,
        "
        [
            (function_item name: (identifier) @match)
            (function_signature_item name: (identifier) @match)
        ]
        "
        .to_string(),
    );
    // Query for the entire `use` declaration. We will match against its text content.
    set_query(
        &mut queries,
        PredicateKey::Import,
        "\n        (use_declaration) @match\n        ".to_string(),
    );

    // Query for function and method call sites.
    set_query(
        &mut queries,
        PredicateKey::Call,
        "\n       (call_expression\n           function: [\n               (identifier) @match\n               (field_expression field: (field_identifier) @match)\n           ]\n       )\n       (macro_invocation macro: (identifier) @match)\n       "
        .to_string(),
    );

    set_query(
        &mut queries,
        PredicateKey::Comment,
        "[(line_comment) @match (block_comment) @match]".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[(string_literal) @match (raw_string_literal) @match]".to_string(),
    );

    LanguageProfile {
        name: "Rust",
        extensions: vec!["rs"],
        language,
        queries,
    }
}
