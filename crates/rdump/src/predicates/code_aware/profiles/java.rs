//! Tree-sitter language profile for `java` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Java language.
pub(super) fn create_java_profile() -> LanguageProfile {
    let language = tree_sitter_java::LANGUAGE.into();
    let mut queries = HashMap::new();

    // --- Definitions ---
    // Records are classes; annotation types (`@interface`) are interfaces.
    let class_query = "(class_declaration name: (identifier) @match) (record_declaration name: (identifier) @match)";
    let interface_query = "(interface_declaration name: (identifier) @match) (annotation_type_declaration name: (identifier) @match)";
    let enum_query = "(enum_declaration name: (identifier) @match)";

    set_query(
        &mut queries,
        PredicateKey::Def,
        format!("[ {class_query} {interface_query} {enum_query} ]"),
    );
    set_query(
        &mut queries,
        PredicateKey::Class,
        format!("[ {class_query} ]"),
    );
    set_query(
        &mut queries,
        PredicateKey::Interface,
        format!("[ {interface_query} ]"),
    );
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());

    // --- Functions & Calls ---
    // Methods, constructors and records' compact constructors (`Point { ... }`).
    set_query(&mut queries, PredicateKey::Func, "[ (method_declaration name: (identifier) @match) (constructor_declaration name: (identifier) @match) (compact_constructor_declaration name: (identifier) @match) ]".to_string());
    // Method names, and the type a `new` expression constructs, plain (`new Point()`), generic
    // (`new Box<>()`) or qualified (`new java.util.ArrayList<String>()`).
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
        (method_invocation name: (identifier) @match)
        (object_creation_expression type: [
            (type_identifier) @match
            (scoped_type_identifier (type_identifier) @match .)
            (generic_type [
                (type_identifier) @match
                (scoped_type_identifier (type_identifier) @match .)
            ])
        ])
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
        "[(line_comment) @match (block_comment) @match]".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "(string_literal) @match".to_string(),
    );

    LanguageProfile {
        name: "Java",
        extensions: vec!["java"],
        language,
        queries,
    }
}

#[cfg(test)]
mod tests {
    use crate::parser::PredicateKey;

    /// Sorted captures of `key` over `source`.
    fn got(key: &PredicateKey, source: &str) -> Vec<String> {
        let mut found = super::super::captures("java", key, source);
        found.sort();
        found
    }

    const SOURCE: &str = r#"
package app.core;
import java.util.List;
import static java.lang.Math.max;
import java.util.*;
@interface Marker {}
interface Shape { double area(); }
enum Color { RED }
record Point(int x, int y) { Point { } }
class Box<T> {
    Box() {}
    <U> U put(T value) {
        System.out.println(value);
        this.<U>convert(value);
        new Box<>();
        new java.util.ArrayList<String>();
        new Point(1, 2);
        int length = value.length;
        // line comment
        /* block comment */
        String s = "text";
        String block = """
            text block""";
        return null;
    }
}
"#;

    #[test]
    fn definitions_capture_their_names() {
        assert_eq!(got(&PredicateKey::Class, SOURCE), ["Box", "Point"]);
        assert_eq!(got(&PredicateKey::Interface, SOURCE), ["Marker", "Shape"]);
        assert_eq!(got(&PredicateKey::Enum, SOURCE), ["Color"]);
        assert_eq!(
            got(&PredicateKey::Def, SOURCE),
            ["Box", "Color", "Marker", "Point", "Shape"]
        );
        assert_eq!(
            got(&PredicateKey::Func, SOURCE),
            ["Box", "Point", "area", "put"]
        );
    }

    #[test]
    fn calls_capture_method_names_and_constructed_types() {
        assert_eq!(
            got(&PredicateKey::Call, SOURCE),
            ["ArrayList", "Box", "Point", "convert", "println"]
        );
    }

    #[test]
    fn imports_comments_and_strings_capture_whole_nodes() {
        assert_eq!(
            got(&PredicateKey::Import, SOURCE),
            [
                "import java.util.*;",
                "import java.util.List;",
                "import static java.lang.Math.max;",
            ]
        );
        assert_eq!(
            got(&PredicateKey::Comment, SOURCE),
            ["/* block comment */", "// line comment"]
        );
        assert_eq!(
            got(&PredicateKey::Str, SOURCE),
            ["\"\"\"\n            text block\"\"\"", "\"text\""]
        );
    }
}
