//! Tree-sitter language profile for `go` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Go language.
pub(super) fn create_go_profile() -> LanguageProfile {
    let language = tree_sitter_go::LANGUAGE.into();
    let mut queries = HashMap::new();

    // Type definitions (`type A struct{}`) and aliases (`type ID = int`), alone or grouped.
    let type_query = "(type_declaration [(type_spec name: (type_identifier) @match) (type_alias name: (type_identifier) @match)])";
    let func_query = "[ (function_declaration name: (identifier) @match) (method_declaration name: (field_identifier) @match) ]";

    // --- Definitions ---
    let struct_query =
        "(type_declaration (type_spec name: (type_identifier) @match type: (struct_type)))";
    let interface_query =
        "(type_declaration (type_spec name: (type_identifier) @match type: (interface_type)))";

    set_query(&mut queries, PredicateKey::Struct, struct_query.to_string());
    set_query(
        &mut queries,
        PredicateKey::Interface,
        interface_query.to_string(),
    );
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());

    // --- Functions & Calls ---
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());
    // Callee names, including explicitly instantiated generics: the grammar parses `F[T](x)`
    // and `pkg.F[T](x)` as type conversions and `a.b.F[T](x)` as a call of an index.
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
        (call_expression function: [ (identifier) @match (selector_expression field: (field_identifier) @match) ])
        (call_expression function: (index_expression operand: [ (identifier) @match (selector_expression field: (field_identifier) @match) ]))
        (type_conversion_expression type: (generic_type type: [ (type_identifier) @match (qualified_type name: (type_identifier) @match) ]))
        (call_expression function: (parenthesized_expression [ (identifier) @match (selector_expression field: (field_identifier) @match) ]))
        "
        .to_string(),
    );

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
        def_is_union: false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use crate::parser::PredicateKey;

    /// Sorted captures of `key` over `source`.
    fn got(key: &PredicateKey, source: &str) -> Vec<String> {
        let mut found = super::super::captures("go", key, source);
        found.sort();
        found
    }

    pub(in super::super) const SOURCE: &str = r#"
package main

import "fmt"
import (
	"os"
	str "strings"
)

type (
	Empty struct{}
	ID = int
)
type List[T any] struct{ items []T }
type Reader interface{ Read() }

// Push appends.
func (l *List[T]) Push(value T) {
	fmt.Println(value)
	l.grow()
	helper(len(l.items))
	field := l.items
	_ = field
	_ = `raw`
	_ = "interpreted"
}
func helper(n int) {}
"#;

    #[test]
    fn types_capture_names_including_grouped_specs_and_aliases() {
        assert_eq!(
            got(&PredicateKey::Type, SOURCE),
            ["Empty", "ID", "List", "Reader"]
        );
        assert_eq!(got(&PredicateKey::Struct, SOURCE), ["Empty", "List"]);
        assert_eq!(got(&PredicateKey::Interface, SOURCE), ["Reader"]);
    }

    #[test]
    fn functions_and_methods_capture_their_names() {
        assert_eq!(got(&PredicateKey::Func, SOURCE), ["Push", "helper"]);
        assert_eq!(
            got(&PredicateKey::Def, SOURCE),
            ["Empty", "ID", "List", "Push", "Reader", "helper"]
        );
    }

    #[test]
    fn calls_capture_callees_not_arguments_or_fields() {
        assert_eq!(
            got(&PredicateKey::Call, SOURCE),
            ["Println", "grow", "helper", "len"]
        );
    }

    #[test]
    fn calls_capture_explicitly_instantiated_generics() {
        let source = "package p\nfunc f() {\n\
                      \tMap[int, string](a)\n\
                      \tslices.Sorted[T](b)\n\
                      \tx.y.Reduce[T](c)\n\
                      \tvar _ = (*T)(nil)\n\
                      \t_ = (int8)(0)\n\
                      \t(pkg.Do)(d)\n\
                      }\n";
        assert_eq!(
            got(&PredicateKey::Call, source),
            ["Do", "Map", "Reduce", "Sorted", "int8"]
        );
    }

    #[test]
    fn imports_comments_and_strings_capture_whole_nodes() {
        assert_eq!(
            got(&PredicateKey::Import, SOURCE),
            ["import \"fmt\"", "import (\n\t\"os\"\n\tstr \"strings\"\n)"]
        );
        assert_eq!(got(&PredicateKey::Comment, SOURCE), ["// Push appends."]);
        assert_eq!(
            got(&PredicateKey::Str, SOURCE),
            [
                "\"fmt\"",
                "\"interpreted\"",
                "\"os\"",
                "\"strings\"",
                "`raw`"
            ]
        );
    }
}
