//! Tree-sitter language profile for `cpp` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the C++ language.
pub(super) fn create_cpp_profile() -> LanguageProfile {
    let language = tree_sitter_cpp::LANGUAGE.into();
    let mut queries = HashMap::new();

    // --- Definitions ---
    // Only specifiers with a body define the type; `class Foo;` and `struct Point p` name it.
    let class_query =
        "(class_specifier name: (type_identifier) @match body: (field_declaration_list))";
    let struct_query =
        "(struct_specifier name: (type_identifier) @match body: (field_declaration_list))";
    let enum_query = "(enum_specifier name: (type_identifier) @match body: (enumerator_list))";

    // Function and method definitions: free functions, in-class methods, constructors and
    // destructors, out-of-class definitions (`Box::run`, `a::b::f`) and operators, under up
    // to two pointer or reference declarators of the return type (`int& get()`, `Box* make()`).
    // Every alternative carries its own `@match`: a capture on an alternation nested inside
    // another alternation matches only its first branch in tree-sitter 0.26.
    let names = "(identifier) @match (field_identifier) @match (destructor_name) @match (operator_name) @match";
    let declarator_names = format!(
        "[{names} (qualified_identifier name: [{names} (qualified_identifier name: [{names}])])]"
    );
    let func_query = &return_declarators(&format!(
        "(function_declarator declarator: {declarator_names})"
    ))
    .into_iter()
    .map(|declarator| format!("(function_definition declarator: {declarator})"))
    .collect::<Vec<_>>()
    .join("\n");

    let type_query = &format!(
        "[(alias_declaration name: (type_identifier) @match) (type_definition declarator: [{} {} {} {}])]",
        "(type_identifier) @match",
        "(pointer_declarator declarator: (type_identifier) @match)",
        "(function_declarator declarator: (type_identifier) @match)",
        "(function_declarator declarator: (parenthesized_declarator (pointer_declarator declarator: (type_identifier) @match)))",
    );
    // `namespace app {}` captures `app`; `namespace net::http {}` captures `net::http`.
    let module_query =
        "(namespace_definition name: [(namespace_identifier) (nested_namespace_specifier)] @match)";

    let macro_query = "[(preproc_def name: (identifier) @match) (preproc_function_def name: (identifier) @match)]";

    set_query(
        &mut queries,
        PredicateKey::Def,
        [class_query, struct_query, enum_query, func_query].join("\n"),
    );
    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(&mut queries, PredicateKey::Struct, struct_query.to_string());
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());
    set_query(&mut queries, PredicateKey::Module, module_query.to_string());
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());
    set_query(&mut queries, PredicateKey::Macro, macro_query.to_string());

    // --- Calls & Imports ---
    // Callee names: plain, member (`a.f()`, `p->f()`), qualified (`std::sort`), template
    // (`f<T>()`, `a.f<T>()`, `std::make_unique<T>()`) and `new T()`.
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
        (call_expression function: [
            (identifier) @match
            (template_function name: (identifier) @match)
            (field_expression field: [
                (field_identifier) @match
                (template_method name: (field_identifier) @match)
            ])
            (qualified_identifier name: [
                (identifier) @match
                (template_function name: (identifier) @match)
            ])
        ])
        (new_expression type: (type_identifier) @match)
        "
        .to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(preproc_include) @match".to_string(),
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
        "[ (string_literal) @match (raw_string_literal) @match ]".to_string(),
    );

    LanguageProfile {
        name: "C++",
        extensions: vec!["cpp", "cc", "cxx", "hpp", "hh", "hxx"],
        language,
        queries,
    }
}

/// `inner` as written and under one or two pointer or reference declarators.
fn return_declarators(inner: &str) -> Vec<String> {
    let wrap = |node: &str| {
        [
            format!("(pointer_declarator declarator: {node})"),
            format!("(reference_declarator {node})"),
        ]
    };
    let mut alternatives = vec![inner.to_string()];
    for once in wrap(inner) {
        alternatives.extend(wrap(&once));
        alternatives.push(once);
    }
    alternatives
}

#[cfg(test)]
mod tests {
    use crate::parser::PredicateKey;

    /// Sorted captures of `key` over `source`.
    fn got(key: &PredicateKey, source: &str) -> Vec<String> {
        let mut found = super::super::captures("cpp", key, source);
        found.sort();
        found
    }

    const SOURCE: &str = r#"
#include <vector>
#include "local.h"
#define LIMIT 10
namespace app { namespace detail {} }
namespace net::http {}
class Forward;
template <typename T> class Box {
public:
    Box() {}
    ~Box() {}
    void put(T value) {}
    int& get() { return x; }
    static Box* make() { return nullptr; }
};
struct Point { int x; };
enum class Color { Red };
using Id = unsigned long;
typedef int (*handler)(int);
void Box2::run() {}
int a::b::nested() { return 0; }
int add(int a, int b) { return a + b; }
void use(struct Point p) {
    std::sort(v.begin(), v.end());
    obj->method();
    make_box<int>();
    holder.get<int>();
    std::make_unique<Box<int>>();
    auto created = new Point();
    int local = add(1, p.x);
    // line comment
    auto s = R"(raw)";
}
"#;

    #[test]
    fn functions_cover_methods_qualified_definitions_and_declarator_wrappers() {
        assert_eq!(
            got(&PredicateKey::Func, SOURCE),
            [
                "Box", "add", "get", "make", "nested", "put", "run", "use", "~Box",
            ]
        );
    }

    #[test]
    fn types_capture_definitions_not_references() {
        // `class Forward;` and `struct Point p` name a type without defining it.
        assert_eq!(got(&PredicateKey::Class, SOURCE), ["Box"]);
        assert_eq!(got(&PredicateKey::Struct, SOURCE), ["Point"]);
        assert_eq!(got(&PredicateKey::Enum, SOURCE), ["Color"]);
        assert_eq!(got(&PredicateKey::Type, SOURCE), ["Id", "handler"]);
        assert_eq!(
            got(&PredicateKey::Module, SOURCE),
            ["app", "detail", "net::http"]
        );
        assert_eq!(got(&PredicateKey::Macro, SOURCE), ["LIMIT"]);
    }

    #[test]
    fn calls_capture_callee_names_in_every_form() {
        assert_eq!(
            got(&PredicateKey::Call, SOURCE),
            [
                "Point",
                "add",
                "begin",
                "end",
                "get",
                "make_box",
                "make_unique",
                "method",
                "sort",
            ]
        );
    }

    #[test]
    fn includes_comments_and_strings_capture_whole_nodes() {
        assert_eq!(
            got(&PredicateKey::Import, SOURCE),
            ["#include \"local.h\"\n", "#include <vector>\n"]
        );
        assert_eq!(got(&PredicateKey::Comment, SOURCE), ["// line comment"]);
        assert!(got(&PredicateKey::Str, SOURCE).contains(&"R\"(raw)\"".to_string()));
    }
}
