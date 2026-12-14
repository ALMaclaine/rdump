//! Tree-sitter language profiles for OCaml implementation (`.ml`) and interface (`.mli`)
//! files. They use the grammar's two languages: an interface is a signature (`val f : t`),
//! which the implementation grammar does not parse.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Queries both OCaml profiles share: classes, types, modules, imports, comments, strings.
fn shared_queries() -> HashMap<PredicateKey, String> {
    let mut queries = HashMap::new();
    set_query(
        &mut queries,
        PredicateKey::Class,
        "(class_binding (class_name) @match)".to_string(),
    );
    // Type definitions: `type color = ...` captures `color`; an extension of an existing
    // type (`type _ Effect.t += Yield`) captures `t`.
    set_query(
        &mut queries,
        PredicateKey::Type,
        "
        (type_binding name: (type_constructor) @match)
        (type_binding name: (type_constructor_path (type_constructor) @match))
        "
        .to_string(),
    );
    // Module definitions (`module Stack = struct ... end` captures `Stack`) and module type
    // definitions (`module type S = sig ... end` captures `S`).
    set_query(
        &mut queries,
        PredicateKey::Module,
        "
        (module_binding (module_name) @match)
        (module_type_definition (module_type_name) @match)
        "
        .to_string(),
    );
    // `open Module` is the import statement; since tree-sitter-ocaml 0.26 an `open` inside a
    // signature (all of an `.mli`) is its own `open_module_signature` node.
    set_query(
        &mut queries,
        PredicateKey::Import,
        "[(open_module) (open_module_signature)] @match".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );
    // Strings, including quoted strings (`{|raw|}`, `{id|raw|id}`).
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[(string) @match (quoted_string) @match]".to_string(),
    );
    queries
}

/// Creates the profile for OCaml implementation files.
pub(super) fn create_ocaml_profile() -> LanguageProfile {
    let language = tree_sitter_ocaml::LANGUAGE_OCAML.into();
    let mut queries = shared_queries();

    // Top-level and module-level `let` bindings only: a local `let x = ... in` and
    // `let () = ...` are not definitions. A function binding takes parameters
    // (`let add x y`) or is bound to `fun`/`function`; `.` anchors the first parameter so a
    // binding with several parameters matches once. An operator binding (`let ( >>= ) m f`)
    // counts by its symbol. `external` declarations of a function type are functions.
    let toplevel_binding = |binding: &str| {
        format!(
            "(compilation_unit (value_definition {binding}))\n(structure (value_definition {binding}))"
        )
    };
    let mut func_patterns = Vec::new();
    for name in ["(value_name) @match", "(parenthesized_operator (_) @match)"] {
        func_patterns.push(toplevel_binding(&format!(
            "(let_binding pattern: {name} . (parameter))"
        )));
        func_patterns.push(toplevel_binding(&format!(
            "(let_binding pattern: {name} body: [(fun_expression) (function_expression)])"
        )));
    }
    func_patterns.push("(method_definition (method_name) @match)".to_string());
    func_patterns.push("(external (value_name) @match type: (function_type))".to_string());
    let value_query = [
        toplevel_binding("(let_binding pattern: (value_name) @match)"),
        toplevel_binding("(let_binding pattern: (parenthesized_operator (_) @match))"),
        "(external (value_name) @match)".to_string(),
    ]
    .join("\n");

    // `def:` is the union of the definition predicates (`profiles::with_unified_def`) plus
    // this: every top-level `let` is a definition, so plain values (`let version = "1"`)
    // count as well as functions.
    set_query(&mut queries, PredicateKey::Def, value_query);
    set_query(&mut queries, PredicateKey::Func, func_patterns.join("\n"));

    // Calls: the applied function's name (`map` in `List.map f xs`, `handler` in
    // `r.handler x`).
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
        (application_expression function: (value_path (value_name) @match))
        (application_expression function: (field_get_expression field: (field_path (field_name) @match)))
        "
        .to_string(),
    );

    LanguageProfile {
        name: "OCaml",
        extensions: vec!["ml"],
        language,
        queries,
        def_is_union: false,
    }
}

/// Creates the profile for OCaml interface files (`.mli`): specifications, not code, so
/// there is no `call:`. `func:` is a `val` (or `external`) of a function type; `def:` adds
/// every other `val`, as the implementation profile adds every top-level `let`.
pub(super) fn create_ocaml_interface_profile() -> LanguageProfile {
    let language = tree_sitter_ocaml::LANGUAGE_OCAML_INTERFACE.into();
    let mut queries = shared_queries();

    let func_query = "
    (value_specification (value_name) @match type: (function_type))
    (value_specification (parenthesized_operator (_) @match) type: (function_type))
    (external (value_name) @match type: (function_type))
    (method_specification (method_name) @match)
    ";
    let value_query = "
    (value_specification (value_name) @match)
    (value_specification (parenthesized_operator (_) @match))
    (external (value_name) @match)
    ";
    set_query(&mut queries, PredicateKey::Def, value_query.to_string());
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());

    LanguageProfile {
        name: "OCaml Interface",
        extensions: vec!["mli"],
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
        let mut found = super::super::captures("ml", key, source);
        found.sort();
        found
    }

    pub(in super::super) const SOURCE: &str = r#"
open List
let version = "1.0"
let add x y = x + y
let () = print_endline "hi"
let rec loop n = if n = 0 then () else loop (n - 1)
let total xs = let tmp = 1 in fold_left ( + ) tmp (List.map succ xs)
let handler = fun e -> e
module Stack = struct let push s x = x :: s end
type color = Red | Green
class point = object method x = 0 end
(* comment *)
"#;

    #[test]
    fn functions_are_named_bindings_with_parameters_or_fun_bodies() {
        // Every `let` binding used to count, including `()`, `tmp` (local) and `version`.
        assert_eq!(
            got(&PredicateKey::Func, SOURCE),
            ["add", "handler", "loop", "push", "total", "x"]
        );
    }

    #[test]
    fn definitions_are_toplevel_and_module_level_names() {
        assert_eq!(
            got(&PredicateKey::Def, SOURCE),
            [
                "Stack", "add", "color", "handler", "loop", "point", "push", "total", "version",
                "x",
            ]
        );
        assert_eq!(got(&PredicateKey::Class, SOURCE), ["point"]);
        assert_eq!(got(&PredicateKey::Type, SOURCE), ["color"]);
        assert_eq!(got(&PredicateKey::Module, SOURCE), ["Stack"]);
    }

    #[test]
    fn calls_imports_comments_and_strings() {
        assert_eq!(
            got(&PredicateKey::Call, SOURCE),
            ["fold_left", "loop", "map", "print_endline"]
        );
        assert_eq!(got(&PredicateKey::Import, SOURCE), ["open List"]);
        assert_eq!(got(&PredicateKey::Comment, SOURCE), ["(* comment *)"]);
        assert_eq!(got(&PredicateKey::Str, SOURCE), ["\"1.0\"", "\"hi\""]);
    }

    /// Constructs a corpus pass over real OCaml code found missing.
    const MORE: &str = r#"
let ( >>= ) m f = bind m f
let ( let* ) = bind
type _ Effect.t += Yield : unit Effect.t
module type S = sig val size : int end
let doc = {|raw text|}
external length : string -> int = "caml_ml_string_length"
let run r = r.handler 1
"#;

    #[test]
    fn operators_externals_type_extensions_module_types_and_quoted_strings() {
        assert_eq!(got(&PredicateKey::Func, MORE), [">>=", "length", "run"]);
        assert_eq!(
            got(&PredicateKey::Def, MORE),
            [">>=", "S", "doc", "length", "let*", "run", "t"]
        );
        assert_eq!(got(&PredicateKey::Type, MORE), ["t"]);
        assert_eq!(got(&PredicateKey::Module, MORE), ["S"]);
        assert_eq!(
            got(&PredicateKey::Str, MORE),
            ["\"caml_ml_string_length\"", "{|raw text|}"]
        );
        assert!(got(&PredicateKey::Call, MORE).contains(&"handler".to_string()));
    }

    /// Sorted captures of `key` over an interface (`.mli`) `source`.
    fn got_mli(key: &PredicateKey, source: &str) -> Vec<String> {
        let mut found = super::super::captures("mli", key, source);
        found.sort();
        found
    }

    pub(in super::super) const INTERFACE: &str = r#"
(** Stacks. *)
open Base
type 'a t
type color = Red | Green
val empty : 'a t
val push : 'a -> 'a t -> 'a t
val ( >>= ) : 'a t -> ('a -> 'b t) -> 'b t
external length : string -> int = "caml_ml_string_length"
module type S = sig
  val size : int
end
module Make (X : S) : S
class counter : object method incr : unit end
"#;

    /// Interfaces used to parse with the implementation grammar: every `val` was an error.
    #[test]
    fn interfaces_parse_with_the_interface_grammar() {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_ocaml::LANGUAGE_OCAML_INTERFACE.into())
            .expect("interface grammar");
        let tree = parser.parse(INTERFACE, None).expect("parse");
        assert!(
            !tree.root_node().has_error(),
            "{}",
            tree.root_node().to_sexp()
        );
    }

    #[test]
    fn interface_vals_of_function_type_are_functions_and_every_val_is_a_definition() {
        assert_eq!(
            got_mli(&PredicateKey::Func, INTERFACE),
            [">>=", "incr", "length", "push"]
        );
        assert_eq!(
            got_mli(&PredicateKey::Def, INTERFACE),
            [
                ">>=", "Make", "S", "color", "counter", "empty", "incr", "length", "push", "size",
                "t",
            ]
        );
        assert_eq!(got_mli(&PredicateKey::Type, INTERFACE), ["color", "t"]);
        assert_eq!(got_mli(&PredicateKey::Module, INTERFACE), ["Make", "S"]);
        assert_eq!(got_mli(&PredicateKey::Class, INTERFACE), ["counter"]);
        assert_eq!(got_mli(&PredicateKey::Import, INTERFACE), ["open Base"]);
        assert_eq!(
            got_mli(&PredicateKey::Comment, INTERFACE),
            ["(** Stacks. *)"]
        );
        assert_eq!(
            got_mli(&PredicateKey::Str, INTERFACE),
            ["\"caml_ml_string_length\""]
        );
    }
}
