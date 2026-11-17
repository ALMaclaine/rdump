//! Tree-sitter language profile for `javascript` files.
//!
//! The JavaScript, TypeScript and TSX grammars share these node names, so the queries that do
//! not depend on how a class name is spelled are defined here and reused by the TypeScript
//! and React profiles.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Named functions: declarations, generators, methods (including `#private` ones), and
/// function values bound to a name (`const f = () => …`, `let g = function () {}`); the
/// binding's name is captured.
pub(super) const FUNC_QUERY: &str = "
[
  (function_declaration name: (identifier) @match)
  (generator_function_declaration name: (identifier) @match)
  (method_definition name: [(property_identifier) (private_property_identifier)] @match)
  (variable_declarator
    name: (identifier) @match
    value: [(arrow_function) (function_expression) (generator_function)])
]
";

/// Import statements, CommonJS `require(…)` statements, and dynamic `import(…)` calls; the
/// whole statement (or call) is captured.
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
]
"#;

/// Call sites by callee name: plain calls, member calls (`obj.method()`, `a?.b()`), and
/// `new` expressions (`new Widget()`, `new ns.Widget()`).
pub(super) const CALL_QUERY: &str = "
[
  (call_expression
    function: [
      (identifier) @match
      (member_expression property: (property_identifier) @match)
    ])
  (new_expression
    constructor: [
      (identifier) @match
      (member_expression property: (property_identifier) @match)
    ])
]
";

/// Hook calls: `use(…)` and `useX(…)`, plain or through a member (`React.useState`).
/// Functions that merely start with the letters `use` (`users()`) are not hooks.
pub(super) const HOOK_QUERY: &str = r#"
(call_expression
  function: [
    (identifier) @match
    (member_expression property: (property_identifier) @match)
  ]
  (#match? @match "^use([A-Z]|$)"))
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

    let class_query = "(class_declaration name: (identifier) @match)";

    set_query(
        &mut queries,
        PredicateKey::Def,
        [class_query, FUNC_QUERY].join("\n"),
    );
    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(&mut queries, PredicateKey::Func, FUNC_QUERY.to_string());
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
        extensions: vec!["js"],
        language,
        queries,
    }
}

#[cfg(test)]
mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    const SOURCE: &str = r#"import React, { useState } from 'react';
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
                "useRef"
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

    #[test]
    fn hooks_are_use_calls_not_every_name_starting_with_use() {
        assert_eq!(get(&PredicateKey::Hook), ["useEffect", "useRef"]);
        assert_eq!(get(&PredicateKey::CustomHook), ["useThing", "useCounter"]);
    }
}
