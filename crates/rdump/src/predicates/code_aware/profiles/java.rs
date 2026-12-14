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
        PredicateKey::Class,
        format!("[ {class_query} ]"),
    );
    set_query(
        &mut queries,
        PredicateKey::Interface,
        format!("[ {interface_query} ]"),
    );
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());
    // A file's package (`package app.core;`) and a module-info.java module, captured whole
    // so `module:app.core` matches a qualified name, as C# namespaces do.
    set_query(
        &mut queries,
        PredicateKey::Module,
        "
        (package_declaration (identifier) @match)
        (package_declaration (scoped_identifier) @match)
        (module_declaration name: (identifier) @match)
        (module_declaration name: (scoped_identifier) @match)
        "
        .to_string(),
    );

    // --- Functions & Calls ---
    // Methods, constructors and records' compact constructors (`Point { ... }`).
    // Methods, constructors, and annotation elements (`String value();` in an `@interface`,
    // which `interface:` counts as an interface).
    set_query(&mut queries, PredicateKey::Func, "[ (method_declaration name: (identifier) @match) (constructor_declaration name: (identifier) @match) (compact_constructor_declaration name: (identifier) @match) (annotation_type_element_declaration name: (identifier) @match) ]".to_string());
    // Method names, explicit constructor calls (`super(x)`, `this(x)`, `outer.super(x)`), and
    // the type a `new` expression constructs, plain (`new Point()`), generic (`new Box<>()`)
    // or qualified (`new java.util.ArrayList<String>()`).
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
        (method_invocation name: (identifier) @match)
        (explicit_constructor_invocation constructor: [(this) (super)] @match)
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
        def_is_union: false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use crate::parser::PredicateKey;

    /// Sorted captures of `key` over `source`.
    fn got(key: &PredicateKey, source: &str) -> Vec<String> {
        let mut found = super::super::captures("java", key, source);
        found.sort();
        found
    }

    pub(in super::super) const SOURCE: &str = r#"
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
            [
                "Box", "Box", "Color", "Marker", "Point", "Point", "Shape", "app.core", "area",
                "put"
            ]
        );
        assert_eq!(
            got(&PredicateKey::Func, SOURCE),
            ["Box", "Point", "area", "put"]
        );
    }

    #[test]
    fn annotation_elements_are_functions_and_constructor_calls_are_calls() {
        let source = "@interface Marker { String value(); int rank() default 1; }\n\
                      class B extends A {\n  B() { super(1); }\n  B(int x) { this(); }\n}\n";
        assert_eq!(
            got(&PredicateKey::Func, source),
            ["B", "B", "rank", "value"]
        );
        assert_eq!(got(&PredicateKey::Call, source), ["super", "this"]);
    }

    #[test]
    fn packages_and_modules_are_modules() {
        assert_eq!(got(&PredicateKey::Module, SOURCE), ["app.core"]);
        assert_eq!(got(&PredicateKey::Module, "package flat;"), ["flat"]);
        assert_eq!(
            got(
                &PredicateKey::Module,
                "open module com.acme.core { requires java.base; }"
            ),
            ["com.acme.core"]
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
