//! Tree-sitter language profile for `javascript` files.
//!
//! The JavaScript, TypeScript and TSX grammars share these node names, so the queries that do
//! not depend on how a class name is spelled are defined here and reused by the TypeScript
//! and React profiles.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Named functions: declarations, generators, methods (including `#private` ones), and
/// function values bound to a name the way JavaScript names them: a variable
/// (`const f = () => …`), an object property (`{ f: () => … }`), or an assignment
/// (`f = function () {}`, `exports.f = …`, `Foo.prototype.f = …`); the name is captured.
/// Class fields holding functions are added per grammar ([`JS_FUNC_FIELD_QUERY`],
/// TypeScript's `public_field_definition`).
pub(super) const FUNC_QUERY: &str = "
[
  (function_declaration name: (identifier) @match)
  (generator_function_declaration name: (identifier) @match)
  (method_definition name: [(property_identifier) (private_property_identifier)] @match)
  (variable_declarator
    name: (identifier) @match
    value: [(arrow_function) (function_expression) (generator_function)])
  (pair
    key: (property_identifier) @match
    value: [(arrow_function) (function_expression) (generator_function)])
  (assignment_expression
    left: [
      (identifier) @match
      (member_expression property: (property_identifier) @match)
    ]
    right: [(arrow_function) (function_expression) (generator_function)])
]
";

/// JavaScript class fields holding functions (`handle = () => …`, `#run = function () {}`).
const JS_FUNC_FIELD_QUERY: &str = "
(field_definition
  property: [(property_identifier) (private_property_identifier)] @match
  value: [(arrow_function) (function_expression) (generator_function)])
";

/// Import statements, CommonJS `require(…)` statements, dynamic `import(…)` calls, and
/// re-exports (`export { a } from './a'`, `export * from './b'`); the whole statement (or
/// call) is captured.
pub(super) const IMPORT_QUERY: &str = r#"
[
  (import_statement) @match
  (lexical_declaration
    (variable_declarator
      value: (call_expression function: (identifier) @_require (#eq? @_require "require")))) @match
  (variable_declaration
    (variable_declarator
      value: (call_expression function: (identifier) @_require (#eq? @_require "require")))) @match
  (expression_statement
    (call_expression function: (identifier) @_require (#eq? @_require "require"))) @match
  (call_expression function: (import)) @match
  (export_statement source: (_)) @match
]
"#;

/// Call sites by callee name: plain calls, member calls (`obj.method()`, `a?.b()`,
/// `this.#private()`), and `new` expressions (`new Widget()`, `new ns.Widget()`).
///
/// The JavaScript grammar reads `await (x)(y)` and `await (p).f()` as a call of a function
/// named `await`, which is never a plain callee, so that name is excluded (a method named
/// `await`, as in `Deferred.await(d)`, is still a call).
pub(super) const CALL_QUERY: &str = r#"
(call_expression
  function: (identifier) @match
  (#not-eq? @match "await"))
(call_expression
  function: (member_expression
    property: [(property_identifier) (private_property_identifier)] @match))
(new_expression
  constructor: [
    (identifier) @match
    (member_expression property: (property_identifier) @match)
  ])
"#;

/// Hook calls: `use(…)` and `useX(…)`, plain or through a member (`React.useState`).
/// Functions that merely start with the letters `use` (`users()`) are not hooks, and a
/// bare `use` method is a hook only on `React` (`React.use(p)`): `app.use(mw)` and
/// `parser.use(ext)` register middleware and plugins.
pub(super) const HOOK_QUERY: &str = r#"
(call_expression
  function: (identifier) @match
  (#match? @match "^use([A-Z]|$)"))
(call_expression
  function: (member_expression property: (property_identifier) @match)
  (#match? @match "^use[A-Z]"))
(call_expression
  function: (member_expression
    object: (identifier) @_react
    property: (property_identifier) @match)
  (#eq? @_react "React")
  (#eq? @match "use"))
"#;

/// Custom hook definitions: functions named `useX`, declared or bound to a name.
pub(super) const CUSTOM_HOOK_QUERY: &str = r#"
[
  (function_declaration
    name: (identifier) @match
    (#match? @match "^use[A-Z]"))
  (variable_declarator
    name: (identifier) @match
    value: [(arrow_function) (function_expression)]
    (#match? @match "^use[A-Z]"))
]
"#;

/// Creates the profile for the JavaScript language.
pub(super) fn create_javascript_profile() -> LanguageProfile {
    let language = tree_sitter_javascript::LANGUAGE.into();
    let mut queries = HashMap::new();

    // Class declarations and class expressions bound to a name (`const A = class {}`).
    let class_query = "
    [
      (class_declaration name: (identifier) @match)
      (variable_declarator name: (identifier) @match value: (class))
    ]
    ";

    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(
        &mut queries,
        PredicateKey::Func,
        format!("{FUNC_QUERY}\n{JS_FUNC_FIELD_QUERY}"),
    );
    set_query(&mut queries, PredicateKey::Import, IMPORT_QUERY.to_string());
    set_query(&mut queries, PredicateKey::Call, CALL_QUERY.to_string());

    // Regular expression literals are not comments.
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[(string) @match (template_string) @match]".to_string(),
    );

    set_query(&mut queries, PredicateKey::Hook, HOOK_QUERY.to_string());
    set_query(
        &mut queries,
        PredicateKey::CustomHook,
        CUSTOM_HOOK_QUERY.to_string(),
    );

    LanguageProfile {
        name: "JavaScript",
        extensions: vec!["js", "mjs", "cjs"],
        language,
        queries,
        def_is_union: false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    pub(in super::super) const SOURCE: &str = r#"import React, { useState } from 'react';
const fs = require('fs');
var legacy = require("legacy");
require('./side-effect');
const lazy = import('./lazy.js');

export default function main(arg) {
  const local = helper(arg);
  obj.method(local);
  const v = obj.prop;
  const re = /ab+c/g;
  return new Widget(`tmpl ${v}`) || new ns.Other();
}
const arrow = (x) => x * 2;
let fexpr = function inner() {};
function* gen() {}
class Shape extends Base {
  #secret() {}
  area() { return 0; }
}
// line comment
/* block */
const s = 'str';
const x = users(); useEffect(() => {}); React.useRef(null);
app.use(middleware); React.use(promise); use(ctx);
export const useThing = () => 1;
function useCounter() {}
"#;

    fn get(key: &PredicateKey) -> Vec<String> {
        captures("js", key, SOURCE)
    }

    #[test]
    fn func_names_declarations_methods_and_bound_function_values() {
        assert_eq!(
            get(&PredicateKey::Func),
            [
                "main",
                "arrow",
                "fexpr",
                "gen",
                "#secret",
                "area",
                "useThing",
                "useCounter"
            ]
        );
    }

    #[test]
    fn class_and_def() {
        assert_eq!(get(&PredicateKey::Class), ["Shape"]);
        assert_eq!(
            get(&PredicateKey::Def),
            [
                "main",
                "arrow",
                "fexpr",
                "gen",
                "Shape",
                "#secret",
                "area",
                "useThing",
                "useCounter"
            ]
        );
    }

    #[test]
    fn import_covers_es_modules_require_and_dynamic_import() {
        assert_eq!(
            get(&PredicateKey::Import),
            [
                "import React, { useState } from 'react';",
                "const fs = require('fs');",
                "var legacy = require(\"legacy\");",
                "require('./side-effect');",
                "import('./lazy.js')",
            ]
        );
    }

    #[test]
    fn call_names_callees_and_constructors_but_not_property_reads() {
        let calls = get(&PredicateKey::Call);
        assert_eq!(
            calls,
            [
                "require",
                "require",
                "require",
                "helper",
                "method",
                "Widget",
                "Other",
                "users",
                "useEffect",
                "useRef",
                "use",
                "use",
                "use"
            ]
        );
        assert!(!calls.contains(&"prop".to_string()));
    }

    #[test]
    fn comments_exclude_regex_literals() {
        assert_eq!(
            get(&PredicateKey::Comment),
            ["// line comment", "/* block */"]
        );
    }

    #[test]
    fn strings_include_templates() {
        assert_eq!(
            get(&PredicateKey::Str),
            [
                "'react'",
                "'fs'",
                "\"legacy\"",
                "'./side-effect'",
                "'./lazy.js'",
                "`tmpl ${v}`",
                "'str'"
            ]
        );
    }

    /// Function values named by a property, an assignment or a class field, class
    /// expressions, re-exports and private method calls.
    const MORE: &str = r#"const api = { get: () => 1, post: async function () {}, size: 3 };
module.exports.handler = function () {};
Widget.prototype.render = () => null;
fallback = function () {};
items[0] = () => 1;
const Klass = class {};
class Fields { onClick = () => 1; #run = function () {}; label = 'x'; go() { this.#run(); } }
export { a as b } from './a.js';
export * from './c.js';
export const local = 1;
"#;

    fn more(key: &PredicateKey) -> Vec<String> {
        captures("js", key, MORE)
    }

    #[test]
    fn func_covers_properties_assignments_and_fields_but_not_plain_values() {
        assert_eq!(
            more(&PredicateKey::Func),
            [
                "get", "post", "handler", "render", "fallback", "onClick", "#run", "go"
            ]
        );
        assert_eq!(more(&PredicateKey::Class), ["Klass", "Fields"]);
    }

    #[test]
    fn import_covers_re_exports_and_call_covers_private_methods() {
        assert_eq!(
            more(&PredicateKey::Import),
            [
                "export { a as b } from './a.js';",
                "export * from './c.js';"
            ]
        );
        assert_eq!(more(&PredicateKey::Call), ["#run"]);
    }

    #[test]
    fn hooks_are_use_calls_not_every_name_starting_with_use() {
        // `app.use(middleware)` is not a hook; `React.use(promise)` and `use(ctx)` are.
        assert_eq!(
            get(&PredicateKey::Hook),
            ["useEffect", "useRef", "use", "use"]
        );
        assert_eq!(get(&PredicateKey::CustomHook), ["useThing", "useCounter"]);
    }

    #[test]
    fn await_of_a_parenthesised_callee_is_not_a_call_of_await() {
        // The JavaScript grammar reads `await (x)(y)` as a call of a function named `await`.
        let source = "async function f() {\n  await (await import('./i.js')).default(o);\n  await (pick)(y);\n  await Deferred.await(d);\n}\n";
        assert_eq!(
            captures("js", &PredicateKey::Call, source),
            ["default", "await"]
        );
    }
}
