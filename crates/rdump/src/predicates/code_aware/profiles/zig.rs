//! Tree-sitter language profile for `zig` files.
//!
//! Zig names a container by binding it: `const Point = struct { … };`. The definition's
//! name is the declared identifier (the declaration's first named child), and its kind is
//! the container it is bound to.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// A `const Name = <container> { … };` binding of one of `containers`.
fn container_query(containers: &str) -> String {
    format!("(variable_declaration . (identifier) @match [{containers}])")
}

/// Creates the profile for the Zig language.
pub(super) fn create_zig_profile() -> LanguageProfile {
    let language = tree_sitter_zig::LANGUAGE.into();
    let mut queries = HashMap::new();

    let func_query = "(function_declaration name: (identifier) @match)".to_string();
    let struct_query = container_query("(struct_declaration)");
    let enum_query = container_query("(enum_declaration)");
    let type_query = container_query(
        "(struct_declaration) (enum_declaration) (union_declaration) (opaque_declaration) (error_set_declaration)",
    );

    set_query(&mut queries, PredicateKey::Func, func_query);
    set_query(&mut queries, PredicateKey::Struct, struct_query);
    set_query(&mut queries, PredicateKey::Enum, enum_query);
    set_query(&mut queries, PredicateKey::Type, type_query);

    // Imports: the `@import("…")` builtin call, whole.
    set_query(
        &mut queries,
        PredicateKey::Import,
        r#"(builtin_function (builtin_identifier) @_builtin (#eq? @_builtin "@import")) @match"#
            .to_string(),
    );

    // Calls: the called function's name, local (`add(…)`) or a member (`std.debug.print`).
    // The grammar parses a negated call `!isOk(x)` as a call of the error-union type `!isOk`.
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
        (call_expression function: [(identifier) @match (field_expression member: (identifier) @match)])
        (call_expression function: (error_union_type ok: (identifier) @match))
        "
        .to_string(),
    );

    // Comments / Strings
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[(string) @match (multiline_string) @match]".to_string(),
    );

    LanguageProfile {
        name: "Zig",
        extensions: vec!["zig"],
        language,
        queries,
        def_is_union: false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    pub(in super::super) const SOURCE: &str = r#"const std = @import("std");
// A point.
const Point = struct { x: i32, y: i32 };
const Color = enum { red, green };
const U = union(enum) { a: u8 };
const Alias = u32;

pub fn main() !void {
    var p = Point{ .x = 1, .y = 2 };
    const n = add(p.x, 3);
    std.debug.print("{}", .{n});
    const m = @intCast(n);
    _ = m;
}

fn add(a: i32, b: i32) i32 {
    return a + b;
}
"#;

    fn of(key: &PredicateKey) -> Vec<String> {
        captures("zig", key, SOURCE)
    }

    #[test]
    fn functions_and_containers_are_named() {
        assert_eq!(of(&PredicateKey::Func), ["main", "add"]);
        assert_eq!(of(&PredicateKey::Struct), ["Point"]);
        assert_eq!(of(&PredicateKey::Enum), ["Color"]);
        assert_eq!(of(&PredicateKey::Type), ["Point", "Color", "U"]);
        assert_eq!(
            of(&PredicateKey::Def),
            ["Point", "Color", "U", "main", "add"]
        );
    }

    #[test]
    fn definitions_never_capture_locals_parameters_fields_or_plain_constants() {
        let defs = of(&PredicateKey::Def);
        for not_a_definition in ["std", "Alias", "p", "n", "m", "a", "b", "x", "y", "red"] {
            assert!(
                !defs.contains(&not_a_definition.to_string()),
                "{not_a_definition}: {defs:?}"
            );
        }
    }

    #[test]
    fn imports_are_import_builtins_only() {
        assert_eq!(of(&PredicateKey::Import), ["@import(\"std\")"]);
    }

    #[test]
    fn calls_are_callee_names() {
        assert_eq!(of(&PredicateKey::Call), ["add", "print"]);
    }

    #[test]
    fn negated_calls_are_calls() {
        let source = "fn f() bool {\n    return !isOk(b) and !std.meta.hasFn(T, \"x\");\n}\n";
        let mut found = captures("zig", &PredicateKey::Call, source);
        found.sort();
        assert_eq!(found, ["hasFn", "isOk"]);
    }

    #[test]
    fn comments_and_strings() {
        assert_eq!(of(&PredicateKey::Comment), ["// A point."]);
        assert_eq!(of(&PredicateKey::Str), ["\"std\"", "\"{}\""]);
    }
}
