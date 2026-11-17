//! Tree-sitter language profile for `ocaml` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the OCaml language.
pub(super) fn create_ocaml_profile() -> LanguageProfile {
    let language = tree_sitter_ocaml::LANGUAGE_OCAML.into();
    let mut queries = HashMap::new();

    // Top-level and module-level `let` bindings only: a local `let x = ... in` and
    // `let () = ...` are not definitions. A function binding takes parameters
    // (`let add x y`) or is bound to `fun`/`function`; `.` anchors the first parameter so a
    // binding with several parameters matches once.
    let toplevel_binding = |binding: &str| {
        format!(
            "(compilation_unit (value_definition {binding}))\n(structure (value_definition {binding}))"
        )
    };
    let func_query = [
        toplevel_binding("(let_binding pattern: (value_name) @match . (parameter))"),
        toplevel_binding(
            "(let_binding pattern: (value_name) @match body: [(fun_expression) (function_expression)])",
        ),
        "(method_definition (method_name) @match)".to_string(),
    ]
    .join("\n");
    let value_query = toplevel_binding("(let_binding pattern: (value_name) @match)");
    let class_query = "(class_binding (class_name) @match)";
    let type_query = "(type_binding name: (type_constructor) @match)";
    let module_query = "(module_binding (module_name) @match)";

    // `def:` is the union of the definition predicates (`profiles::with_unified_def`) plus
    // this: every top-level `let` is a definition, so plain values (`let version = "1"`)
    // count as well as functions.
    set_query(&mut queries, PredicateKey::Def, value_query);
    set_query(&mut queries, PredicateKey::Func, func_query);
    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    // Type definitions: `type color = ...` captures `color`.
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());

    // `open Module` is the import statement.
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(open_module) @match".to_string(),
    );

    // Calls: the applied function's name (`map` in `List.map f xs`).
    set_query(
        &mut queries,
        PredicateKey::Call,
        "(application_expression function: (value_path (value_name) @match))".to_string(),
    );

    // Module definitions: `module Stack = struct ... end` captures `Stack`.
    set_query(&mut queries, PredicateKey::Module, module_query.to_string());

    // Comments / Strings
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "(string) @match".to_string(),
    );

    LanguageProfile {
        name: "OCaml",
        extensions: vec!["ml", "mli"],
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
}
