//! Tree-sitter language profile for `typescript` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the TypeScript language.
pub(super) fn create_typescript_profile() -> LanguageProfile {
    let language = tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into();
    let mut queries = HashMap::new();

    let class_query = "(class_declaration name: (type_identifier) @match)";
    let interface_query = "(interface_declaration name: (type_identifier) @match)";
    let type_query = "(type_alias_declaration name: (type_identifier) @match)";
    let enum_query = "(enum_declaration name: (identifier) @match)";

    let def_query = [class_query, interface_query, type_query, enum_query].join("\n");
    set_query(&mut queries, PredicateKey::Def, def_query);

    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(
        &mut queries,
        PredicateKey::Interface,
        interface_query.to_string(),
    );
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());

    set_query(&mut queries, PredicateKey::Func, "[ (function_declaration name: (identifier) @match) (method_definition name: (property_identifier) @match) ]".to_string());
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(import_statement) @match".to_string(),
    );
    set_query(
        &mut queries,
       PredicateKey::Call,
       "[ (call_expression function: [ (identifier) @match (member_expression property: (property_identifier) @match) ]) (new_expression constructor: [ (identifier) @match (type_identifier) @match ]) ]".to_string()
   );

    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[(string) @match (template_string) @match]".to_string(),
    );

    // --- React Hook Queries ---
    let hook_query = "
        (call_expression
            function: (identifier) @match
            (#match? @match \"^(use)\")
        )
    ";
    let custom_hook_query = r#"
[
  (function_declaration
    name: (identifier) @match)
  (lexical_declaration
    (variable_declarator
      name: (identifier) @match
      value: (arrow_function)))
  (export_statement
    declaration: [
      (function_declaration
        name: (identifier) @match)
      (lexical_declaration
        (variable_declarator
          name: (identifier) @match
          value: (arrow_function)))
    ])
]
(#match? @match "^use[A-Z]")
"#;
    set_query(&mut queries, PredicateKey::Hook, hook_query.to_string());
    set_query(
        &mut queries,
        PredicateKey::CustomHook,
        custom_hook_query.to_string(),
    );

    LanguageProfile {
        name: "TypeScript",
        extensions: vec!["ts"],
        language,
        queries,
    }
}
