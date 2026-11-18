//! Tree-sitter language profile for `typescript` files.

use super::javascript::{CALL_QUERY, CUSTOM_HOOK_QUERY, FUNC_QUERY, HOOK_QUERY, IMPORT_QUERY};
use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Sets the predicates TypeScript and TSX share. The React profile (TSX grammar) starts from
/// these and adds its JSX predicates.
pub(super) fn set_typescript_queries(queries: &mut HashMap<PredicateKey, String>) {
    let class_query = "
    [
      (class_declaration name: (type_identifier) @match)
      (abstract_class_declaration name: (type_identifier) @match)
    ]
    ";
    let interface_query = "(interface_declaration name: (type_identifier) @match)";
    let type_query = "(type_alias_declaration name: (type_identifier) @match)";
    let enum_query = "(enum_declaration name: (identifier) @match)";

    set_query(queries, PredicateKey::Class, class_query.to_string());
    set_query(
        queries,
        PredicateKey::Interface,
        interface_query.to_string(),
    );
    set_query(queries, PredicateKey::Type, type_query.to_string());
    set_query(queries, PredicateKey::Enum, enum_query.to_string());

    set_query(queries, PredicateKey::Func, FUNC_QUERY.to_string());
    set_query(queries, PredicateKey::Import, IMPORT_QUERY.to_string());
    set_query(queries, PredicateKey::Call, CALL_QUERY.to_string());

    set_query(
        queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );
    set_query(
        queries,
        PredicateKey::Str,
        "[(string) @match (template_string) @match]".to_string(),
    );

    set_query(queries, PredicateKey::Hook, HOOK_QUERY.to_string());
    set_query(
        queries,
        PredicateKey::CustomHook,
        CUSTOM_HOOK_QUERY.to_string(),
    );
}

/// Creates the profile for the TypeScript language.
pub(super) fn create_typescript_profile() -> LanguageProfile {
    let language = tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into();
    let mut queries = HashMap::new();
    set_typescript_queries(&mut queries);

    LanguageProfile {
        name: "TypeScript",
        extensions: vec!["ts", "mts", "cts"],
        language,
        queries,
        def_is_union: false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    pub(in super::super) const SOURCE: &str = r#"import { A } from './a';
import type { B } from "./b";
import fs = require("fs");
const lazy = import('./lazy');
const cjs = require('cjs');

export interface Shape { area(): number; }
type Id = string | number;
enum Color { Red, Green }
const enum Flag { On }
abstract class Base { abstract area(): number; }
export class Circle extends Base implements Shape {
  private r: number = 1;
  constructor(r: number) { super(); this.r = r; }
  area(): number { return Math.PI * this.r ** 2; }
}
export default function main<T>(arg: T): T { helper(arg); return arg; }
function* gen() {}
const arrow = (x: number): number => x;
const g = new Map<string, number>();
// c1
/* c2 */
const s = `t ${g}` + 'q';
const re = /x/;
export const useThing = () => 1;
const y = users(); useEffect(() => {});
"#;

    fn get(key: &PredicateKey) -> Vec<String> {
        captures("ts", key, SOURCE)
    }

    #[test]
    fn type_level_definitions() {
        assert_eq!(get(&PredicateKey::Class), ["Base", "Circle"]);
        assert_eq!(get(&PredicateKey::Interface), ["Shape"]);
        assert_eq!(get(&PredicateKey::Type), ["Id"]);
        assert_eq!(get(&PredicateKey::Enum), ["Color", "Flag"]);
        assert_eq!(
            get(&PredicateKey::Def),
            [
                "Shape",
                "Id",
                "Color",
                "Flag",
                "Base",
                "Circle",
                "constructor",
                "area",
                "main",
                "gen",
                "arrow",
                "useThing"
            ]
        );
    }

    #[test]
    fn func_names_methods_generators_and_bound_arrows() {
        assert_eq!(
            get(&PredicateKey::Func),
            ["constructor", "area", "main", "gen", "arrow", "useThing"]
        );
    }

    #[test]
    fn import_covers_es_modules_import_require_require_and_dynamic_import() {
        assert_eq!(
            get(&PredicateKey::Import),
            [
                "import { A } from './a';",
                "import type { B } from \"./b\";",
                "import fs = require(\"fs\");",
                "import('./lazy')",
                "const cjs = require('cjs');",
            ]
        );
    }

    #[test]
    fn call_names_callees_and_constructors() {
        assert_eq!(
            get(&PredicateKey::Call),
            ["require", "helper", "Map", "users", "useEffect"]
        );
    }

    #[test]
    fn comments_strings_and_hooks() {
        assert_eq!(get(&PredicateKey::Comment), ["// c1", "/* c2 */"]);
        assert_eq!(
            get(&PredicateKey::Str),
            [
                "'./a'", "\"./b\"", "\"fs\"", "'./lazy'", "'cjs'", "`t ${g}`", "'q'"
            ]
        );
        assert_eq!(get(&PredicateKey::Hook), ["useEffect"]);
        assert_eq!(get(&PredicateKey::CustomHook), ["useThing"]);
    }
}
