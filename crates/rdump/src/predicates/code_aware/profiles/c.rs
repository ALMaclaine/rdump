//! Tree-sitter language profile for `c` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the C language.
pub(super) fn create_c_profile() -> LanguageProfile {
    let language = tree_sitter_c::LANGUAGE.into();
    let mut queries = HashMap::new();

    // A function's name sits under its return type's pointer declarators (`char **f()`), or
    // inside the parenthesized declarator of a function returning a function pointer
    // (`int (*f(void))(int)`, also when that pointer's function returns a pointer:
    // `S *(*f(void))(int)`).
    let func_query = &format!(
        "(function_definition declarator: [{} {}])",
        pointer_declarators("(function_declarator declarator: (identifier) @match)", 3),
        pointer_declarators(
            "(function_declarator declarator: (parenthesized_declarator (pointer_declarator declarator: (function_declarator declarator: (identifier) @match))))",
            2
        ),
    );
    // Only specifiers with a body define the type; `struct point p` merely names it.
    let struct_query =
        "(struct_specifier name: (type_identifier) @match body: (field_declaration_list))";
    let union_query =
        "(union_specifier name: (type_identifier) @match body: (field_declaration_list))";
    let enum_query = "(enum_specifier name: (type_identifier) @match body: (enumerator_list))";
    // A typedef's new name is always a `type_identifier`, possibly under pointer, array or
    // function declarators (`*node_ptr`, `arr[4]`, `fn_t(int)`, `*ctor_t(void)`,
    // `(*handler)(int)`).
    let type_query = &format!(
        "(type_definition declarator: [{} {} {} {}])",
        pointer_declarators("(type_identifier) @match", 2),
        "(array_declarator declarator: (type_identifier) @match)",
        pointer_declarators(
            "(function_declarator declarator: (type_identifier) @match)",
            2
        ),
        "(function_declarator declarator: (parenthesized_declarator (pointer_declarator declarator: (type_identifier) @match)))",
    );
    let macro_query = "[(preproc_def name: (identifier) @match) (preproc_function_def name: (identifier) @match)]";

    set_query(&mut queries, PredicateKey::Func, func_query.to_string());
    set_query(
        &mut queries,
        PredicateKey::Struct,
        [struct_query, union_query].join("\n"),
    );
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());
    set_query(&mut queries, PredicateKey::Macro, macro_query.to_string());

    set_query(
        &mut queries,
        PredicateKey::Import,
        "(preproc_include) @match".to_string(),
    );

    set_query(
        &mut queries,
        PredicateKey::Call,
        // Plain and member callees, also called through a dereferenced or parenthesised
        // function pointer (`(*block)(x)`, `(*ctx->fn)(x)`, `(fn)(x)`).
        "
        (call_expression function: [
            (identifier) @match
            (field_expression field: (field_identifier) @match)
        ])
        (call_expression function: (parenthesized_expression [
            (identifier) @match
            (field_expression field: (field_identifier) @match)
        ]))
        (call_expression function: (parenthesized_expression (pointer_expression argument: [
            (identifier) @match
            (field_expression field: (field_identifier) @match)
        ])))
        "
        .to_string(),
    );

    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );

    set_query(
        &mut queries,
        PredicateKey::Str,
        "[ (string_literal) @match (system_lib_string) @match ]".to_string(),
    );

    LanguageProfile {
        name: "C",
        extensions: vec!["c", "h"],
        language,
        queries,
        def_is_union: false,
    }
}

/// `inner`, then `inner` under one to `depth` nested `pointer_declarator`s, as alternatives.
pub(super) fn pointer_declarators(inner: &str, depth: usize) -> String {
    let mut alternatives = vec![inner.to_string()];
    let mut current = inner.to_string();
    for _ in 0..depth {
        current = format!("(pointer_declarator declarator: {current})");
        alternatives.push(current.clone());
    }
    alternatives.join(" ")
}

#[cfg(test)]
pub(super) mod tests {
    use crate::parser::PredicateKey;

    /// Sorted captures of `key` over `source`.
    fn got(key: &PredicateKey, source: &str) -> Vec<String> {
        let mut found = super::super::captures("c", key, source);
        found.sort();
        found
    }

    pub(in super::super) const SOURCE: &str = r#"
#include <stdio.h>
#include "local.h"
#define LIMIT 10
#define SQUARE(x) ((x) * (x))
struct point { int x; };
union value { int i; };
enum color { RED };
typedef unsigned long size;
typedef struct node *node_ptr;
typedef int (*handler)(int);
typedef int row[4];
typedef int binop(int, int);
int add(int a, int b) { return a + b; }
static char *name(void) { return 0; }
char **lines(void) { return 0; }
void run(struct point p) {
    int local = add(p.x, LIMIT);
    printf("%d\n", local);
    p.callback(1);
    ptr->hook();
    // line comment
    /* block comment */
}
int prototype(int);
"#;

    #[test]
    fn function_pointer_returning_definitions_capture_their_names() {
        let source = "int (*pick(int k))(int) { return 0; }\n\
                      typedef struct obj *obj_new(void);\n\
                      typedef void **slot_fn(int);\n";
        assert_eq!(got(&PredicateKey::Func, source), ["pick"]);
        assert_eq!(got(&PredicateKey::Type, source), ["obj_new", "slot_fn"]);
    }

    #[test]
    fn definitions_capture_their_names() {
        assert_eq!(
            got(&PredicateKey::Func, SOURCE),
            ["add", "lines", "name", "run"]
        );
        // `struct point p` and `struct node *` name a type; they do not define it.
        assert_eq!(got(&PredicateKey::Struct, SOURCE), ["point", "value"]);
        assert_eq!(got(&PredicateKey::Enum, SOURCE), ["color"]);
        assert_eq!(
            got(&PredicateKey::Type, SOURCE),
            ["binop", "handler", "node_ptr", "row", "size"]
        );
        assert_eq!(got(&PredicateKey::Macro, SOURCE), ["LIMIT", "SQUARE"]);
        assert_eq!(
            got(&PredicateKey::Def, SOURCE),
            [
                "LIMIT", "SQUARE", "add", "binop", "color", "handler", "lines", "name", "node_ptr",
                "point", "row", "run", "size", "value"
            ]
        );
    }

    #[test]
    fn calls_capture_callees_not_arguments_or_fields() {
        assert_eq!(
            got(&PredicateKey::Call, SOURCE),
            ["add", "callback", "hook", "printf"]
        );
    }

    #[test]
    fn functions_returning_pointers_to_pointer_returning_functions() {
        let source = "S *(*get_cb(C *ctx))(int n) { return 0; }\n\
                      S **(*get_cb2(void))(int) { return 0; }\n";
        assert_eq!(got(&PredicateKey::Func, source), ["get_cb", "get_cb2"]);
    }

    #[test]
    fn calls_through_function_pointers_capture_the_pointer() {
        let source = "void f(block_fn block, struct ops *o) {\n\
                      (*block)(1);\n    (*o->encrypt)(2);\n    (block)(3);\n    (*(g()))(4);\n}\n";
        assert_eq!(
            got(&PredicateKey::Call, source),
            ["block", "block", "encrypt", "g"]
        );
    }

    #[test]
    fn includes_comments_and_strings_capture_whole_nodes() {
        assert_eq!(
            got(&PredicateKey::Import, SOURCE),
            ["#include \"local.h\"\n", "#include <stdio.h>\n"]
        );
        assert_eq!(
            got(&PredicateKey::Comment, SOURCE),
            ["/* block comment */", "// line comment"]
        );
        assert!(got(&PredicateKey::Str, SOURCE).contains(&"\"%d\\n\"".to_string()));
    }
}
