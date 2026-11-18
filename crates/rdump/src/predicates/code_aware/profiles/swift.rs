//! Tree-sitter language profile for `swift` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Swift language.
pub(super) fn create_swift_profile() -> LanguageProfile {
    let language = tree_sitter_swift::LANGUAGE.into();
    let mut queries = HashMap::new();

    // --- Definitions ---
    // The grammar parses class, actor, struct, enum and extension as `class_declaration`;
    // `declaration_kind` tells them apart. Actors are classes.
    let class_query = "
    (class_declaration declaration_kind: \"class\" name: (type_identifier) @match)
    (class_declaration declaration_kind: \"actor\" name: (type_identifier) @match)
    ";
    let struct_query =
        "(class_declaration declaration_kind: \"struct\" name: (type_identifier) @match)";
    let enum_query =
        "(class_declaration declaration_kind: \"enum\" name: (type_identifier) @match)";
    // Type aliases and protocols' associated types (`associatedtype Element`). The grammar also
    // labels an associated type's bound `name` (`associatedtype Value: Sendable`), but as a
    // `user_type`, so only the declared name is a `type_identifier`.
    let type_query = "[
        (typealias_declaration name: (type_identifier) @match)
        (associatedtype_declaration name: (type_identifier) @match)
    ]";

    // Functions, methods and protocol requirements (`func area() -> Double`), operator
    // functions (`static func == (l: Self, r: Self) -> Bool`) and initializers and
    // deinitializers (the `init`/`deinit` keyword, as other languages count constructors).
    let func_query = r#"
    (function_declaration name: (simple_identifier) @match)
    (function_declaration name: (custom_operator) @match)
    (function_declaration name: (bang) @match)
    (function_declaration name: ["==" "!=" "===" "!==" "<" ">" "<=" ">=" "+" "-" "*" "/" "%" "+=" "-=" "*=" "/=" "%=" "&" "|" "^" "~" "<<" ">>" "&&" "||" "..." "..<"] @match)
    (protocol_function_declaration name: (simple_identifier) @match)
    (init_declaration "init" @match)
    (deinit_declaration "deinit" @match)
    "#;
    // Callee names: plain (`print(x)`), member (`self.store(x)`, `items.map { }`) and
    // implicit member (`.success(x)`, `.init(x)`). The grammar also parses `-f(x)` and
    // `!f(x)` as a call of a prefix expression, whose target is the callee too.
    // Capturing the whole call made `call:` match its arguments too.
    // See `call_query` for the grammar's quirks.
    let call_query = call_query();

    let protocol_query = "(protocol_declaration name: (type_identifier) @match)";

    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(&mut queries, PredicateKey::Struct, struct_query.to_string());
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());
    set_query(
        &mut queries,
        PredicateKey::Protocol,
        protocol_query.to_string(),
    );
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());

    // --- Imports ---
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(import_declaration) @match".to_string(),
    );

    // --- Calls ---
    set_query(&mut queries, PredicateKey::Call, call_query);

    // --- Comments / Strings ---
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "[(comment) @match (multiline_comment) @match]".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[ (line_string_literal) @match (multi_line_string_literal) @match (raw_string_literal) @match ]"
            .to_string(),
    );

    LanguageProfile {
        name: "Swift",
        extensions: vec!["swift"],
        language,
        queries,
        def_is_union: false,
    }
}

/// `call:` patterns. The grammar parses several non-calls as `call_expression`s and binds
/// some operators tighter than a call:
/// - a subscript (`items[0]`) is a call whose arguments are bracketed, so a call needs
///   parenthesised arguments or a trailing closure;
/// - `defer { … }` is a call of `defer` with a trailing closure; it is a statement;
/// - `a + f(x)` (also `-`, `*`, `/`, `%`) is a call of `a + f`, whose right operand is the
///   callee;
/// - `Box<T>(x)` is a `constructor_expression`, whose type is the callee (as `Box(x)` is).
fn call_query() -> String {
    let member =
        "(navigation_expression suffix: (navigation_suffix suffix: (simple_identifier) @match))";
    let callees = [
        "(simple_identifier) @match".to_string(),
        member.to_string(),
        "(prefix_expression target: (simple_identifier) @match)".to_string(),
        format!("(prefix_expression target: {member})"),
        "(additive_expression rhs: (simple_identifier) @match)".to_string(),
        format!("(additive_expression rhs: {member})"),
        "(multiplicative_expression rhs: (simple_identifier) @match)".to_string(),
        format!("(multiplicative_expression rhs: {member})"),
    ];
    let mut patterns: Vec<String> = callees
        .iter()
        .map(|callee| {
            format!(
                "((call_expression . {callee} (call_suffix [(value_arguments \"(\") (lambda_literal)])) (#not-eq? @match \"defer\"))"
            )
        })
        .collect();
    patterns.push(
        "(constructor_expression constructed_type: (user_type (type_identifier) @match . (type_arguments)))"
            .to_string(),
    );
    patterns.join("\n")
}

#[cfg(test)]
pub(super) mod tests {
    use crate::parser::PredicateKey;

    /// Sorted captures of `key` over `source`.
    fn got(key: &PredicateKey, source: &str) -> Vec<String> {
        let mut found = super::super::captures("swift", key, source);
        found.sort();
        found
    }

    pub(in super::super) const SOURCE: &str = r#"
import Foundation
import struct Swift.Array
class Box<T> {
    func put(_ value: T) {
        print(value)
        self.store(value)
        items.map { $0 }
        let count = value.count
        // line comment
        let s = "hi \(value)"
    }
}
actor Bank {}
struct Point { var x: Int }
enum Color { case red }
extension Point { func length() -> Int { 0 } }
protocol Shape { func area() -> Double }
typealias Id = Int
"#;

    #[test]
    fn class_struct_and_enum_are_told_apart() {
        // The grammar parses class, actor, struct, enum and extension as `class_declaration`.
        assert_eq!(got(&PredicateKey::Class, SOURCE), ["Bank", "Box"]);
        assert_eq!(got(&PredicateKey::Struct, SOURCE), ["Point"]);
        assert_eq!(got(&PredicateKey::Enum, SOURCE), ["Color"]);
        assert_eq!(got(&PredicateKey::Protocol, SOURCE), ["Shape"]);
        assert_eq!(got(&PredicateKey::Type, SOURCE), ["Id"]);
    }

    #[test]
    fn type_includes_associated_types_but_not_their_bounds() {
        let source =
            "protocol Store {\n  associatedtype Element\n  associatedtype Value: Sendable\n}\n";
        assert_eq!(got(&PredicateKey::Type, source), ["Element", "Value"]);
    }

    #[test]
    fn functions_include_protocol_requirements() {
        assert_eq!(got(&PredicateKey::Func, SOURCE), ["area", "length", "put"]);
        assert_eq!(
            got(&PredicateKey::Def, SOURCE),
            [
                "Bank", "Box", "Color", "Id", "Point", "Shape", "area", "length", "put",
            ]
        );
    }

    #[test]
    fn calls_capture_callee_names_not_whole_calls() {
        // A whole-call capture made `call:value` match `print(value)`.
        assert_eq!(got(&PredicateKey::Call, SOURCE), ["map", "print", "store"]);
    }

    #[test]
    fn calls_after_arithmetic_operators_generic_constructors_not_defer_or_subscripts() {
        let source = "func f() {\n    v = a + g(1)\n    v = a * s.h(2)\n    \
                      let n = Atomic<Int>(0)\n    defer { done() }\n    \
                      let x = items[0] + self.store[k]\n    run { }\n}\n";
        assert_eq!(
            got(&PredicateKey::Call, source),
            ["Atomic", "done", "g", "h", "run"]
        );
    }

    #[test]
    fn imports_comments_and_strings_capture_whole_nodes() {
        assert_eq!(
            got(&PredicateKey::Import, SOURCE),
            ["import Foundation", "import struct Swift.Array"]
        );
        assert_eq!(got(&PredicateKey::Comment, SOURCE), ["// line comment"]);
        assert_eq!(got(&PredicateKey::Str, SOURCE), ["\"hi \\(value)\""]);
    }

    /// Constructs a corpus pass over real Swift code found missing.
    const MORE: &str = r#"
struct Money {
    init(cents: Int) { self.init() }
    deinit {}
    static func == (l: Money, r: Money) -> Bool { true }
    static func <(l: Money, r: Money) -> Bool { true }
    static prefix func ! (m: Money) -> Money { m }
}
/* block comment */
let a: Result<Int, Error> = .success(1)
let b = Money.init(cents: 1)
let c = !isEmpty(a)
"#;

    #[test]
    fn operators_initializers_block_comments_and_implicit_member_calls() {
        assert_eq!(
            got(&PredicateKey::Func, MORE),
            ["!", "<", "==", "deinit", "init"]
        );
        assert_eq!(got(&PredicateKey::Comment, MORE), ["/* block comment */"]);
        assert_eq!(
            got(&PredicateKey::Call, MORE),
            ["init", "init", "isEmpty", "success"]
        );
    }
}
