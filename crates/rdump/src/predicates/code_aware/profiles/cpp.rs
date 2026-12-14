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
    // Unions count as structs, as in C.
    let struct_query = "
        (struct_specifier name: (type_identifier) @match body: (field_declaration_list))
        (union_specifier name: (type_identifier) @match body: (field_declaration_list))
    ";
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
    let mut func_declarators = return_declarators(&format!(
        "(function_declarator declarator: {declarator_names})"
    ));
    // A function returning a function pointer: `int (*pick(int))(int) {...}`, also when
    // that pointer's function returns a pointer or reference (`S *(*get(C *))(int)`).
    func_declarators.extend(return_declarators(&format!(
        "(function_declarator declarator: (parenthesized_declarator (pointer_declarator declarator: (function_declarator declarator: {declarator_names}))))"
    )));
    let func_query = &func_declarators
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

    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(&mut queries, PredicateKey::Struct, struct_query.to_string());
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());
    set_query(&mut queries, PredicateKey::Module, module_query.to_string());
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());
    set_query(&mut queries, PredicateKey::Macro, macro_query.to_string());

    // --- Calls & Imports ---
    // Callee names: plain, member (`a.f()`, `p->f()`), qualified to any depth (`std::sort`,
    // `std::this_thread::sleep_for`, `std::numeric_limits<T>::max`), template (`f<T>()`,
    // `a.f<T>()`, `std::make_unique<T>()`) and the class of `new T()` (`new ns::Box<T>`).
    // Each form is its own top-level pattern (see the alternation note above).
    let callee_names = [
        "(identifier) @match",
        "(template_function name: (identifier) @match)",
    ];
    let mut call_patterns = vec![
        "(call_expression function: (field_expression field: (field_identifier) @match))"
            .to_string(),
        "(call_expression function: (field_expression field: (template_method name: (field_identifier) @match)))"
            .to_string(),
        // Through a parenthesised or dereferenced function pointer: `(fn)(x)`, `(*fn)(x)`,
        // `(*ctx->fn)(x)`, `(obj.*pmf)(x)` is a pointer-to-member call and not named here.
        "(call_expression function: (parenthesized_expression [(identifier) @match (field_expression field: (field_identifier) @match)]))"
            .to_string(),
        "(call_expression function: (parenthesized_expression (pointer_expression argument: [(identifier) @match (field_expression field: (field_identifier) @match)])))"
            .to_string(),
    ];
    // The grammar parses the casts (`static_cast<int>(x)`) as calls of a template function
    // and the `noexcept(expr)` operator as a call of `noexcept`; they are operators.
    let not_a_cast = r#"(#not-any-of? @match "static_cast" "dynamic_cast" "const_cast" "reinterpret_cast" "noexcept")"#;
    for name in callee_names {
        for depth in 0..=QUALIFIED_DEPTH {
            call_patterns.push(format!(
                "((call_expression function: {}) {not_a_cast})",
                qualified(name, depth)
            ));
        }
    }
    // "Most vexing parse": in a block, `UniquePtr<T> p(make(x));` and `std::ifstream f(open());`
    // parse as declarations of functions whose parameters are abstract function declarators,
    // so the calls `make(x)` and `open()` appear as parameter types. A local function
    // declaration with a function-typed parameter is rare; a direct initialisation is common.
    let vexing_callee =
        "[(type_identifier) @match (qualified_identifier name: (type_identifier) @match)]";
    let vexing_call = format!(
        "(parameter_declaration type: {vexing_callee} declarator: (abstract_function_declarator))"
    );
    let nested_vexing_call = format!(
        "(parameter_declaration declarator: (abstract_function_declarator parameters: (parameter_list {vexing_call})))"
    );
    for parameter in [&vexing_call, &nested_vexing_call] {
        call_patterns.push(format!(
            "(compound_statement (declaration declarator: (function_declarator parameters: (parameter_list {parameter}))))"
        ));
    }
    for class in [
        "(type_identifier) @match",
        "(template_type name: (type_identifier) @match)",
    ] {
        for depth in 0..=QUALIFIED_DEPTH {
            call_patterns.push(format!(
                "(new_expression type: {})",
                qualified(class, depth)
            ));
        }
    }
    set_query(&mut queries, PredicateKey::Call, call_patterns.join("\n"));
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
        // The language name in `extern "C"` is not a string value.
        "[ (string_literal) @match (raw_string_literal) @match ] (linkage_specification value: (string_literal) @exclude)".to_string(),
    );

    LanguageProfile {
        name: "C++",
        extensions: vec![
            "cpp", "cc", "cxx", "c++", "hpp", "hh", "hxx", "h++", "ipp", "inl", "tpp", "tcc",
        ],
        language,
        queries,
        def_is_union: false,
    }
}

/// `inner` as written and under one or two pointer or reference declarators.
/// How many `::` scopes a qualified callee may have (`a::b::c::d::f`).
const QUALIFIED_DEPTH: usize = 4;

/// `inner` as the name of `depth` nested `qualified_identifier`s (`depth` 0 is `inner` itself).
fn qualified(inner: &str, depth: usize) -> String {
    (0..depth).fold(inner.to_string(), |name, _| {
        format!("(qualified_identifier name: {name})")
    })
}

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
pub(super) mod tests {
    use crate::parser::PredicateKey;

    /// Sorted captures of `key` over `source`.
    fn got(key: &PredicateKey, source: &str) -> Vec<String> {
        let mut found = super::super::captures("cpp", key, source);
        found.sort();
        found
    }

    pub(in super::super) const SOURCE: &str = r#"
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
    fn extern_c_language_names_are_not_strings() {
        let source =
            "extern \"C\" void f();\nextern \"C\" {\nint g();\n}\nconst char *s = \"x\";\n";
        assert_eq!(got(&PredicateKey::Str, source), ["\"x\""]);
    }

    #[test]
    fn calls_in_direct_initialisers_are_calls_and_casts_are_not() {
        let source = "void g() {\n\
            bssl::UniquePtr<BIO> in(BIO_new(BIO_s_file()));\n\
            std::ifstream f(ns::open(a, b));\n\
            int n = static_cast<int>(x) + reinterpret_cast<long>(p) + noexcept(h);\n\
        }\n\
        void proto(Callback());\n";
        assert_eq!(
            got(&PredicateKey::Call, source),
            ["BIO_new", "BIO_s_file", "open"]
        );
    }

    #[test]
    fn functions_returning_pointers_to_pointer_returning_functions() {
        let source = "S *(*get_cb(C *ctx))(int n) { return 0; }\n\
                      S &(*Box::pick())(int) { return f; }\n";
        assert_eq!(got(&PredicateKey::Func, source), ["get_cb", "pick"]);
    }

    #[test]
    fn calls_through_function_pointers_capture_the_pointer() {
        let source = "void f(Fn fn, Ops *o) {\n(*fn)(1);\n(*o->run)(2);\n(fn)(3);\n}\n";
        assert_eq!(got(&PredicateKey::Call, source), ["fn", "fn", "run"]);
    }

    #[test]
    fn calls_capture_deeply_qualified_callees_and_qualified_new() {
        let source = "void f() {\n\
            std::this_thread::sleep_for(std::chrono::milliseconds(40));\n\
            auto n = std::numeric_limits<int>::max();\n\
            auto t = std::chrono::system_clock::now();\n\
            ::testing::InitGoogleTest();\n\
            auto *s = new std::string(\"x\");\n\
            auto *v = new std::vector<int>;\n\
            auto *b = new Box<int>();\n\
            auto *buf = new char[4];\n\
        }\n";
        assert_eq!(
            got(&PredicateKey::Call, source),
            [
                "Box",
                "InitGoogleTest",
                "max",
                "milliseconds",
                "now",
                "sleep_for",
                "string",
                "vector"
            ]
        );
    }

    #[test]
    fn unions_and_function_pointer_returning_functions_are_definitions() {
        let source = "union Value { int i; float f; };\nint (*pick(int k))(int) { return 0; }\n";
        assert_eq!(got(&PredicateKey::Struct, source), ["Value"]);
        assert_eq!(got(&PredicateKey::Func, source), ["pick"]);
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
