//! Tree-sitter language profile for `php` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the PHP language.
pub(super) fn create_php_profile() -> LanguageProfile {
    let language = tree_sitter_php::LANGUAGE_PHP.into();
    let mut queries = HashMap::new();

    // --- Definitions ---
    let class_query = "(class_declaration name: (name) @match)";
    let interface_query = "(interface_declaration name: (name) @match)";
    let trait_query = "(trait_declaration name: (name) @match)";
    let enum_query = "(enum_declaration name: (name) @match)";
    let func_query = "
    [
      (function_definition name: (name) @match)
      (method_declaration name: (name) @match)
    ]
    ";

    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(
        &mut queries,
        PredicateKey::Interface,
        interface_query.to_string(),
    );
    set_query(&mut queries, PredicateKey::Trait, trait_query.to_string());
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());
    // Namespaces, block (`namespace A { … }`) or file-scoped (`namespace A\\B;`).
    set_query(
        &mut queries,
        PredicateKey::Module,
        "(namespace_definition name: (namespace_name) @match)".to_string(),
    );

    // --- Imports: namespace `use` declarations and include/require expressions ---
    // (A trait's `use Logs;` inside a class body is a different node and is not an import.)
    set_query(
        &mut queries,
        PredicateKey::Import,
        "
        [
          (namespace_use_declaration) @match
          (include_expression) @match
          (include_once_expression) @match
          (require_expression) @match
          (require_once_expression) @match
        ]
        "
        .to_string(),
    );

    // --- Calls: the callee's name (`strlen`, `->first`, `::query`, `new Post`) ---
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
        [
          (function_call_expression function: [(name) @match (qualified_name (name) @match)])
          (member_call_expression name: (name) @match)
          (nullsafe_member_call_expression name: (name) @match)
          (scoped_call_expression name: (name) @match)
          (object_creation_expression [(name) @match (qualified_name (name) @match)])
          (function_call_expression function: (parenthesized_expression [
            (name) @match
            (member_access_expression name: (name) @match)
            (nullsafe_member_access_expression name: (name) @match)
          ]))
        ]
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
        "[ (string) @match (encapsed_string) @match (heredoc) @match (nowdoc) @match ]".to_string(),
    );

    LanguageProfile {
        name: "PHP",
        extensions: vec!["php", "phtml"],
        language,
        queries,
        def_is_union: false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    pub(in super::super) const SOURCE: &str = r#"<?php
namespace App\Http;

use App\Models\User;
use Illuminate\Support\{Str, Arr};
require_once 'vendor/autoload.php';
include __DIR__ . '/helpers.php';

interface Repo { public function find(int $id); }
trait Logs { public function log($m) { error_log($m); } }
enum Suit: string { case Hearts = 'H'; }

final class UserController extends Controller implements Repo {
    use Logs;
    public function find(int $id) {
        $user = User::query()->where('id', $id)->first();
        $this->log("found {$id}");
        $post = new \App\Models\Post();
        $name = $user?->name;
        $user?->touch();
        return strlen($user->name);
    }
}

function helper($a) { return \array_map(fn($v) => $v, $a); }
// line
# hash
/* block */
$s = 'single' . "double $a";
"#;

    fn get(key: &PredicateKey) -> Vec<String> {
        captures("php", key, SOURCE)
    }

    #[test]
    fn definitions_include_methods_and_enums() {
        assert_eq!(get(&PredicateKey::Func), ["find", "log", "find", "helper"]);
        assert_eq!(get(&PredicateKey::Class), ["UserController"]);
        assert_eq!(get(&PredicateKey::Interface), ["Repo"]);
        assert_eq!(get(&PredicateKey::Trait), ["Logs"]);
        assert_eq!(get(&PredicateKey::Enum), ["Suit"]);
        assert_eq!(get(&PredicateKey::Module), ["App\\Http"]);
        assert_eq!(
            get(&PredicateKey::Def),
            [
                "App\\Http",
                "Repo",
                "find",
                "Logs",
                "log",
                "Suit",
                "UserController",
                "find",
                "helper"
            ]
        );
    }

    #[test]
    fn imports_are_use_declarations_and_includes_not_every_qualified_name() {
        assert_eq!(
            get(&PredicateKey::Import),
            [
                r"use App\Models\User;",
                r"use Illuminate\Support\{Str, Arr};",
                "require_once 'vendor/autoload.php'",
                "include __DIR__ . '/helpers.php'",
            ]
        );
    }

    #[test]
    fn calls_capture_callee_names() {
        assert_eq!(
            get(&PredicateKey::Call),
            [
                "error_log",
                "query",
                "where",
                "first",
                "log",
                "Post",
                "touch",
                "strlen",
                "array_map"
            ]
        );
    }

    /// `($this->handler)($x)` calls the callable held in a property: the property is the
    /// callee, as php-parser reports it. A variable (`($cb)()`) has no name to capture.
    #[test]
    fn parenthesised_callees_capture_the_property_or_function_name() {
        let source = "<?php\n($this->handler)($r);\n($o?->next)(1);\n(f)(2);\n($cb)(3);\n";
        assert_eq!(
            captures("php", &PredicateKey::Call, source),
            ["handler", "next", "f"]
        );
    }

    #[test]
    fn comments_and_strings() {
        assert_eq!(
            get(&PredicateKey::Comment),
            ["// line", "# hash", "/* block */"]
        );
        let strings = get(&PredicateKey::Str);
        assert!(strings.contains(&"'single'".to_string()), "{strings:?}");
        assert!(
            strings.contains(&"\"double $a\"".to_string()),
            "{strings:?}"
        );
    }

    #[test]
    fn heredocs_and_nowdocs_are_strings() {
        let source = "<?php\n$a = <<<'EOT'\nraw\nEOT;\n$b = <<<EOT\nhere $x\nEOT;\n";
        assert_eq!(
            captures("php", &PredicateKey::Str, source),
            ["<<<'EOT'\nraw\nEOT", "<<<EOT\nhere $x\nEOT"]
        );
    }
}
