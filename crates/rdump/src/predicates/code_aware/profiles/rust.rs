//! Tree-sitter language profile for `rust` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Rust language.
pub(super) fn create_rust_profile() -> LanguageProfile {
    let language = tree_sitter_rust::LANGUAGE.into();
    let mut queries = HashMap::new();

    // Unions are structs here, as in C and C++.
    let struct_query = "[(struct_item name: (_) @match) (union_item name: (_) @match)]";
    let enum_query = "(enum_item name: (_) @match)";
    let trait_query = "(trait_item name: (_) @match)";
    // Type aliases, including associated types in impls (`type Item = u8;`) and their
    // declarations in traits (`type Item;`, `type Item: Clone;`).
    let type_query = "[
        (type_item name: (type_identifier) @match)
        (associated_type name: (type_identifier) @match)
    ]";
    // The implemented type's name, whether primitive (`u8`), plain (`Foo`), generic
    // (`Foo<T>`) or path-qualified (`a::Foo`, `a::Foo<T>`), also behind references
    // (`impl Read for &File`, `&mut Foo<T>`, autoref chains such as `&&&Foo`); never the
    // trait in `impl Trait for Foo`.
    let impl_query = impl_type_query();
    let macro_query = "(macro_definition name: (identifier) @match)";
    let module_query = "(mod_item name: (identifier) @match)";

    set_query(&mut queries, PredicateKey::Struct, struct_query.to_string());
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());
    set_query(&mut queries, PredicateKey::Trait, trait_query.to_string());
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());
    set_query(&mut queries, PredicateKey::Impl, impl_query);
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
    // The entire `use` or `extern crate` declaration; values match against its text.
    set_query(
        &mut queries,
        PredicateKey::Import,
        "[(use_declaration) @match (extern_crate_declaration) @match]".to_string(),
    );

    // Call sites capture the callee's name: plain (`f()`), method (`x.f()`), path
    // (`Foo::new()`), turbofish (`parse::<u8>()`, `x.collect::<T>()`), function-valued
    // fields and locals called through parentheses (`(self.op)(x)`), a callable `self`
    // (`self(x)`), and macros, including path-qualified ones (`std::assert!`).
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
        (call_expression function: [
            (identifier) @match
            (self) @match
            (field_expression field: (field_identifier) @match)
            (scoped_identifier name: (identifier) @match)
            (parenthesized_expression [
                (identifier) @match
                (field_expression field: (field_identifier) @match)
            ])
            (generic_function function: [
                (identifier) @match
                (field_expression field: (field_identifier) @match)
                (scoped_identifier name: (identifier) @match)
            ])
        ])
        (macro_invocation macro: [
            (identifier) @match
            (scoped_identifier name: (identifier) @match)
        ])
        "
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
        def_is_union: false,
    }
}

/// Deepest reference chain `impl:` sees through (`impl X for &&&&&&T` is the autoref
/// specialisation idiom). Queries cannot recurse, so each depth is its own pattern.
const MAX_IMPL_REFERENCE_DEPTH: usize = 8;

/// `impl:` patterns for the implemented type at reference depths 0 to
/// [`MAX_IMPL_REFERENCE_DEPTH`].
fn impl_type_query() -> String {
    let named = "[
        (primitive_type) @match
        (type_identifier) @match
        (scoped_type_identifier name: (type_identifier) @match)
        (generic_type type: [
            (type_identifier) @match
            (scoped_type_identifier name: (type_identifier) @match)
        ])
    ]";
    (0..=MAX_IMPL_REFERENCE_DEPTH)
        .map(|depth| {
            let opening = "(reference_type type: ".repeat(depth);
            let closing = ")".repeat(depth);
            format!("(impl_item type: {opening}{named}{closing})\n")
        })
        .collect()
}

#[cfg(test)]
pub(super) mod tests {
    use crate::parser::PredicateKey;

    /// Sorted captures of `key` over `source`.
    fn got(key: &PredicateKey, source: &str) -> Vec<String> {
        let mut found = super::super::captures("rs", key, source);
        found.sort();
        found
    }

    pub(in super::super) const SOURCE: &str = r#"
use std::collections::HashMap;
use crate::a::{b, c as d};
pub struct Point<T> { x: T }
struct Unit;
enum Color { Red }
trait Shape { fn area(&self) -> f64; }
type Id = u64;
mod inner { pub fn helper() {} }
macro_rules! square { ($x:expr) => { $x * $x }; }
impl Point<f64> { fn new(x: f64) -> Self { Point { x } } }
impl fmt::Display for a::Wrapper {}
impl<T> Shape for Point<T> { fn area(&self) -> f64 { 0.0 } }
fn run(param: Point<i32>) {
    let local = HashMap::new();
    local.insert(1, 2);
    helper();
    parse::<u8>("1");
    it.collect::<Vec<_>>();
    println!("{}", param.x);
    std::assert!(true);
    let _field = param.x;
    // line comment
    /* block comment */
    let _s = "text";
    let _r = r"raw";
}
"#;

    #[test]
    fn definitions_capture_their_names() {
        assert_eq!(got(&PredicateKey::Struct, SOURCE), ["Point", "Unit"]);
        assert_eq!(got(&PredicateKey::Enum, SOURCE), ["Color"]);
        assert_eq!(got(&PredicateKey::Trait, SOURCE), ["Shape"]);
        assert_eq!(got(&PredicateKey::Type, SOURCE), ["Id"]);
        assert_eq!(got(&PredicateKey::Module, SOURCE), ["inner"]);
        assert_eq!(got(&PredicateKey::Macro, SOURCE), ["square"]);
        assert_eq!(
            got(&PredicateKey::Def, SOURCE),
            [
                "Color", "Id", "Point", "Shape", "Unit", "area", "area", "helper", "inner", "new",
                "run", "square"
            ]
        );
        assert_eq!(
            got(&PredicateKey::Func, SOURCE),
            ["area", "area", "helper", "new", "run"]
        );
    }

    #[test]
    fn impl_captures_the_implemented_type_in_every_form() {
        // Plain, generic (`Point<f64>`, `Point<T>`) and path-qualified (`a::Wrapper`) types;
        // the trait name (`Display`, `Shape`) is not the impl's type.
        assert_eq!(
            got(&PredicateKey::Impl, SOURCE),
            ["Point", "Point", "Wrapper"]
        );
    }

    #[test]
    fn calls_capture_callee_names_including_paths_turbofish_and_macros() {
        assert_eq!(
            got(&PredicateKey::Call, SOURCE),
            [
                "assert", "collect", "helper", "insert", "new", "parse", "println"
            ]
        );
    }

    #[test]
    fn calls_exclude_locals_parameters_and_field_reads() {
        let calls = got(&PredicateKey::Call, SOURCE);
        for name in ["local", "param", "x", "_field"] {
            assert!(!calls.contains(&name.to_string()), "{name}: {calls:?}");
        }
    }

    #[test]
    fn imports_comments_and_strings_capture_whole_nodes() {
        assert_eq!(
            got(&PredicateKey::Import, SOURCE),
            [
                "use crate::a::{b, c as d};",
                "use std::collections::HashMap;"
            ]
        );
        assert_eq!(
            got(&PredicateKey::Comment, SOURCE),
            ["/* block comment */", "// line comment"]
        );
        assert_eq!(
            got(&PredicateKey::Str, SOURCE),
            ["\"1\"", "\"text\"", "\"{}\"", "r\"raw\""]
        );
    }

    #[test]
    fn extern_crate_is_an_import_and_impl_sees_through_references() {
        let source = "extern crate alloc;\n\
                      impl Read for &File {}\n\
                      impl<'a, T> Iterator for &'a mut io::Lines<T> {}\n\
                      impl Clone for (A, B) {}\n";
        assert_eq!(got(&PredicateKey::Import, source), ["extern crate alloc;"]);
        assert_eq!(got(&PredicateKey::Impl, source), ["File", "Lines"]);
    }

    #[test]
    fn struct_includes_unions() {
        let source = "pub union Bits { word: u32, bytes: [u8; 4] }\nstruct Plain;\n";
        assert_eq!(got(&PredicateKey::Struct, source), ["Bits", "Plain"]);
    }

    #[test]
    fn impl_sees_primitive_types_and_reference_chains() {
        let source = "impl Factory for u8 {}\n\
                      impl<T> Tag for &&&Probe<T> {}\n\
                      impl Factory for [u8] {}\n";
        assert_eq!(got(&PredicateKey::Impl, source), ["Probe", "u8"]);
    }

    #[test]
    fn type_includes_associated_type_declarations() {
        let source = "trait Shape {\n    type Unit;\n    type Area: Copy;\n}\n\
                      impl Shape for Sq {\n    type Unit = f64;\n    type Area = f64;\n}\n";
        assert_eq!(
            got(&PredicateKey::Type, source),
            ["Area", "Area", "Unit", "Unit"]
        );
    }

    #[test]
    fn calls_through_parenthesised_callees_capture_the_callee() {
        let source = "fn f(s: S, op: fn()) {\n    (s.handler)(1);\n    (op)();\n    \
                      (make())(2);\n}\n";
        assert_eq!(got(&PredicateKey::Call, source), ["handler", "make", "op"]);
    }
}
