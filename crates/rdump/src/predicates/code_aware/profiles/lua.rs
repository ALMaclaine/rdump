//! Tree-sitter language profile for `lua` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Lua language.
pub(super) fn create_lua_profile() -> LanguageProfile {
    let language = tree_sitter_lua::LANGUAGE.into();
    let mut queries = HashMap::new();

    // --- Definitions ---
    // `function f()`, `local function f()`, `function M.f()`, `function M:f()`, and a
    // function value assigned to a single name (`M.f = function() end`,
    // `local f = function() end`).
    let func_query = "
    [
        (function_declaration name: (identifier) @match)
        (function_declaration name: (dot_index_expression field: (identifier) @match))
        (function_declaration name: (method_index_expression method: (identifier) @match))
    ]
    (assignment_statement
        (variable_list . name: [
            (identifier) @match
            (dot_index_expression field: (identifier) @match)
        ] .)
        (expression_list . value: (function_definition) .))
    ";
    set_query(&mut queries, PredicateKey::Def, func_query.to_string());
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());

    // --- Imports: `require(...)` calls, captured whole so `import:json` matches the module.
    set_query(
        &mut queries,
        PredicateKey::Import,
        "((function_call name: (identifier) @_name) @match (#eq? @_name \"require\"))".to_string(),
    );

    // --- Calls: plain (`f()`), field (`M.util.go()`) and method (`obj:m()`) callees.
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
        (function_call name: [
            (identifier) @match
            (dot_index_expression field: (identifier) @match)
            (method_index_expression method: (identifier) @match)
        ])
        "
        .to_string(),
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
        "(string) @match".to_string(),
    );

    LanguageProfile {
        name: "Lua",
        extensions: vec!["lua"],
        language,
        queries,
    }
}

#[cfg(test)]
mod tests {
    use crate::parser::PredicateKey;

    /// Sorted captures of `key` over `source`.
    fn got(key: &PredicateKey, source: &str) -> Vec<String> {
        let mut found = super::super::captures("lua", key, source);
        found.sort();
        found
    }

    const SOURCE: &str = r#"
local json = require("json")
local sub = require "mod.sub"
local function helper(a) return a end
function M.run(value)
  print(value)
  obj:method(1)
  M.util.go()
  local field = value.x
end
function M:meth() end
M.handler = function(e) end
local callback = function() end
-- line comment
local s = 'text'
"#;

    #[test]
    fn functions_cover_declarations_and_assigned_function_values() {
        assert_eq!(
            got(&PredicateKey::Func, SOURCE),
            ["callback", "handler", "helper", "meth", "run"]
        );
        assert_eq!(
            got(&PredicateKey::Def, SOURCE),
            got(&PredicateKey::Func, SOURCE)
        );
    }

    #[test]
    fn imports_are_require_calls_only() {
        // Every call's name used to count as an import, so `import:print` matched.
        assert_eq!(
            got(&PredicateKey::Import, SOURCE),
            ["require \"mod.sub\"", "require(\"json\")"]
        );
    }

    #[test]
    fn calls_capture_plain_field_and_method_callees() {
        assert_eq!(
            got(&PredicateKey::Call, SOURCE),
            ["go", "method", "print", "require", "require"]
        );
    }

    #[test]
    fn comments_and_strings_capture_whole_nodes() {
        assert_eq!(got(&PredicateKey::Comment, SOURCE), ["-- line comment"]);
        assert_eq!(
            got(&PredicateKey::Str, SOURCE),
            ["\"json\"", "\"mod.sub\"", "'text'"]
        );
    }
}
