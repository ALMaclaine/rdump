//! Tree-sitter language profile for `csharp` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the C# language.
pub(super) fn create_csharp_profile() -> LanguageProfile {
    let language = tree_sitter_c_sharp::LANGUAGE.into();
    let mut queries = HashMap::new();

    // --- Definitions ---
    // Records are classes (`record struct` included) with a positional constructor.
    let class_query = "[(class_declaration name: (identifier) @match) (record_declaration name: (identifier) @match)]";
    let struct_query = "(struct_declaration name: (identifier) @match)";
    let enum_query = "(enum_declaration name: (identifier) @match)";
    let interface_query = "(interface_declaration name: (identifier) @match)";
    // Block (`namespace A.B { }`) and file-scoped (`namespace A.B;`) namespaces, captured
    // whole so `module:App.Core` matches a qualified name.
    let namespace_query = "
    [
        (namespace_declaration name: [(identifier) (qualified_name)] @match)
        (file_scoped_namespace_declaration name: [(identifier) (qualified_name)] @match)
    ]
    ";

    let func_query = "
    [
        (method_declaration name: (identifier) @match)
        (constructor_declaration name: (identifier) @match)
        (local_function_statement name: (identifier) @match)
    ]
    ";
    // `using Ids = List<int>;` is C#'s type alias; a delegate declares a named function type.
    let type_query = "
    (using_directive name: (identifier) @match)
    (delegate_declaration name: (identifier) @match)
    ";

    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(&mut queries, PredicateKey::Struct, struct_query.to_string());
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());
    set_query(
        &mut queries,
        PredicateKey::Interface,
        interface_query.to_string(),
    );
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());
    set_query(
        &mut queries,
        PredicateKey::Module,
        namespace_query.to_string(),
    );
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());

    // --- Imports ---
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(using_directive) @match".to_string(),
    );

    // --- Calls ---
    // Callee names: plain, member (`a.F()`), null-conditional (`a?.F()`), generic (`F<T>()`,
    // `a.F<T>()`, `a?.F<T>()`) and `new T()`.
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
        (invocation_expression function: [
            (identifier) @match
            (generic_name (identifier) @match)
            (member_access_expression name: [
                (identifier) @match
                (generic_name (identifier) @match)
            ])
        ])
        (invocation_expression function: (conditional_access_expression
            (member_binding_expression name: (identifier) @match)))
        (invocation_expression function: (conditional_access_expression
            (member_binding_expression name: (generic_name (identifier) @match))))
        (object_creation_expression type: [
            (identifier) @match
            (generic_name (identifier) @match)
            (qualified_name name: (identifier) @match)
        ])
        "
        .to_string(),
    );

    // --- Comments / Strings ---
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[ (string_literal) @match (verbatim_string_literal) @match (raw_string_literal) @match (interpolated_string_expression) @match ]"
            .to_string(),
    );

    LanguageProfile {
        name: "C#",
        extensions: vec!["cs", "csx"],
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
        let mut found = super::super::captures("cs", key, source);
        found.sort();
        found
    }

    pub(in super::super) const SOURCE: &str = r#"
using System;
using static System.Math;
using Ids = System.Collections.Generic.List<int>;
namespace App.Core {
    interface IShape { double Area(); }
    struct Point { public int X; }
    enum Color { Red }
    delegate bool Matcher<T>(T item);
    record Money(decimal Amount);
    class Box<T> {
        public Box() {}
        void Put(T value) {
            Console.WriteLine(value);
            Run<int>();
            this.Go();
            value?.Check();
            value?.Inner?.Cast<int>();
            var created = new Box<int>();
            var plain = new Point();
            int Local() => 1;
            var field = value.Length;
            // line comment
            var s = $"hi {value}";
            var v = @"verbatim";
            var r = """raw""";
        }
    }
}
namespace Flat.Scoped;
"#;

    #[test]
    fn definitions_capture_their_names() {
        assert_eq!(got(&PredicateKey::Class, SOURCE), ["Box", "Money"]);
        assert_eq!(got(&PredicateKey::Struct, SOURCE), ["Point"]);
        assert_eq!(got(&PredicateKey::Enum, SOURCE), ["Color"]);
        assert_eq!(got(&PredicateKey::Interface, SOURCE), ["IShape"]);
        assert_eq!(
            got(&PredicateKey::Func, SOURCE),
            ["Area", "Box", "Local", "Put"]
        );
    }

    #[test]
    fn namespaces_are_modules_and_aliases_and_delegates_are_types() {
        assert_eq!(
            got(&PredicateKey::Module, SOURCE),
            ["App.Core", "Flat.Scoped"]
        );
        assert_eq!(got(&PredicateKey::Type, SOURCE), ["Ids", "Matcher"]);
    }

    #[test]
    fn calls_capture_callee_names_including_generic_and_constructor_calls() {
        assert_eq!(
            got(&PredicateKey::Call, SOURCE),
            ["Box", "Cast", "Check", "Go", "Point", "Run", "WriteLine"]
        );
    }

    #[test]
    fn usings_comments_and_strings_capture_whole_nodes() {
        assert_eq!(
            got(&PredicateKey::Import, SOURCE),
            [
                "using Ids = System.Collections.Generic.List<int>;",
                "using System;",
                "using static System.Math;",
            ]
        );
        assert_eq!(got(&PredicateKey::Comment, SOURCE), ["// line comment"]);
        assert_eq!(
            got(&PredicateKey::Str, SOURCE),
            ["\"\"\"raw\"\"\"", "$\"hi {value}\"", "@\"verbatim\""]
        );
    }
}
