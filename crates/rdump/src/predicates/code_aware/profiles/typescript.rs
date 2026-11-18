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
      (variable_declarator name: (identifier) @match value: (class))
    ]
    ";
    // Besides JavaScript's forms: class fields holding functions, bodiless declarations
    // (`declare function f(): void;`, overloads, `.d.ts` exports), abstract methods, and
    // method signatures in interfaces and object types.
    let func_extra = "
    [
      (public_field_definition
        name: [(property_identifier) (private_property_identifier)] @match
        value: [(arrow_function) (function_expression) (generator_function)])
      (function_signature name: (identifier) @match)
      (abstract_method_signature name: (property_identifier) @match)
      (method_signature name: (property_identifier) @match)
    ]
    ";
    // Namespaces (`namespace A.B {}`) and ambient modules (`declare module \"x\" {}`).
    let module_query = "
    [
      (internal_module name: (_) @match)
      (module name: (_) @match)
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

    set_query(
        queries,
        PredicateKey::Func,
        format!("{FUNC_QUERY}\n{func_extra}"),
    );
    set_query(queries, PredicateKey::Module, module_query.to_string());
    set_query(queries, PredicateKey::Import, IMPORT_QUERY.to_string());
    // The TypeScript grammars read a generic call under a prefix operator
    // (`await db.get<T>(k)`, `!isA<T>(x)`, `delete this.raw<T>(x)[k]`) as a call whose
    // function is the operator expression; the callee is the operand.
    let generic_call_under_prefix = "
    (call_expression
      function: [
        (await_expression [
          (identifier) @match
          (member_expression property: [(property_identifier) (private_property_identifier)] @match)
        ])
        (unary_expression argument: [
          (identifier) @match
          (member_expression property: [(property_identifier) (private_property_identifier)] @match)
        ])
      ]
      type_arguments: (_))
    ";
    set_query(
        queries,
        PredicateKey::Call,
        format!("{CALL_QUERY}\n{generic_call_under_prefix}"),
    );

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
                "area",
                "Id",
                "Color",
                "Flag",
                "Base",
                "area",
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
            [
                "area",
                "area",
                "constructor",
                "area",
                "main",
                "gen",
                "arrow",
                "useThing"
            ]
        );
    }

    /// Declarations without bodies, namespaces, re-exports, function-valued fields and
    /// properties, and class expressions.
    const MORE: &str = r#"declare function declared(x: number): void;
export function overloaded(a: string): void;
namespace NS.Inner { export const v = 1; }
declare module "ambient" {}
export { A as A2 } from './a';
export * from './c';
export const local = 1;
const Klass = class {};
class Fields { handler = () => 1; #run = function () {}; go() { this.#run(); } }
const obj = { pick: () => 1, value: 2 };
exports.legacy = function () {};
"#;

    fn more(key: &PredicateKey) -> Vec<String> {
        captures("ts", key, MORE)
    }

    #[test]
    fn func_covers_signatures_fields_properties_and_assignments() {
        assert_eq!(
            more(&PredicateKey::Func),
            [
                "declared",
                "overloaded",
                "handler",
                "#run",
                "go",
                "pick",
                "legacy"
            ]
        );
        assert_eq!(more(&PredicateKey::Class), ["Klass", "Fields"]);
        assert_eq!(more(&PredicateKey::Module), ["NS.Inner", "\"ambient\""]);
    }

    #[test]
    fn import_covers_re_exports_but_not_local_exports() {
        assert_eq!(
            more(&PredicateKey::Import),
            ["export { A as A2 } from './a';", "export * from './c';"]
        );
    }

    #[test]
    fn call_covers_private_methods() {
        assert_eq!(more(&PredicateKey::Call), ["#run"]);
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

    #[test]
    fn generic_calls_under_prefix_operators_name_their_callee() {
        let source = "async function f() {\n  const a = await db.insert<Row>(x);\n  const b = await load<T>();\n  if (!isA<T>(v)) {}\n  delete this.raw<J>(d)[k];\n  return typeof check<T>(v);\n}\n";
        let expected = ["insert", "load", "isA", "raw", "check"];
        assert_eq!(captures("ts", &PredicateKey::Call, source), expected);
        assert_eq!(captures("jsx", &PredicateKey::Call, source), expected);
    }
}
