//! Tree-sitter language profile for `ruby` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Ruby language.
pub(super) fn create_ruby_profile() -> LanguageProfile {
    let language = tree_sitter_ruby::LANGUAGE.into();
    let mut queries = HashMap::new();

    // --- Definitions ---
    // A namespaced name (`class Api::Client`) is named by its last constant.
    let class_query = "[(class name: (constant) @match) (class name: (scope_resolution name: (constant) @match))]";
    let module_query = "[(module name: (constant) @match) (module name: (scope_resolution name: (constant) @match))]";
    // Any method name: identifiers, `valid?`/`save!`, setters (`name=`) and operators.
    let func_query = "
    [
      (method name: (_) @match)
      (singleton_method name: (_) @match)
    ]
    ";

    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(&mut queries, PredicateKey::Module, module_query.to_string());
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());

    // --- Imports ---
    // `require`, `require_relative`, `load` and `autoload` are method calls; the whole call
    // is the import statement. A receiver makes it an ordinary method (`YAML.load(text)`,
    // `Marshal.load(bytes)`), not an import.
    set_query(
        &mut queries,
        PredicateKey::Import,
        r#"(call !receiver method: (identifier) @_method (#any-of? @_method "require" "require_relative" "load" "autoload")) @match"#
            .to_string(),
    );

    // --- Calls ---
    set_query(
        &mut queries,
        PredicateKey::Call,
        // Capitalized methods called with arguments (`Integer("3")`, `Foo::Bar(x)`) parse with
        // a constant as the method.
        // Operator methods called by name (`a.-(b)`, `keys.&(other)`, `x&.[](1)`) too.
        "[(call method: (identifier) @match) (call method: (constant) @match) (call method: (operator) @match)]".to_string(),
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
        "[ (string) @match (heredoc_body) @match ]".to_string(),
    );

    LanguageProfile {
        name: "Ruby",
        extensions: vec!["rb", "rake", "gemspec", "ru"],
        language,
        queries,
        def_is_union: false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    pub(in super::super) const SOURCE: &str = r#"require 'json'
require_relative "lib/util"
# A client.
module Api
  class Client::Http < Base
    def fetch(url)
      body = JSON.parse(get(url))
      config = YAML.load(Integer(body))
      log "fetched"
      body
    end

    def valid?; true; end
    def self.build; new; end
  end
end
"#;

    fn of(key: &PredicateKey) -> Vec<String> {
        captures("rb", key, SOURCE)
    }

    #[test]
    fn definitions_are_named() {
        assert_eq!(of(&PredicateKey::Module), ["Api"]);
        assert_eq!(of(&PredicateKey::Class), ["Http"]);
        assert_eq!(of(&PredicateKey::Func), ["fetch", "valid?", "build"]);
        let defs = of(&PredicateKey::Def);
        for not_a_definition in ["url", "body", "config", "Base", "JSON", "Client"] {
            assert!(
                !defs.contains(&not_a_definition.to_string()),
                "{not_a_definition}: {defs:?}"
            );
        }
    }

    #[test]
    fn imports_are_whole_require_calls_only() {
        assert_eq!(
            of(&PredicateKey::Import),
            ["require 'json'", "require_relative \"lib/util\""]
        );
    }

    #[test]
    fn calls_are_method_names() {
        assert_eq!(
            of(&PredicateKey::Call),
            [
                "require",
                "require_relative",
                "parse",
                "get",
                "load",
                "Integer",
                "log"
            ]
        );
    }

    #[test]
    fn comments_and_strings() {
        assert_eq!(of(&PredicateKey::Comment), ["# A client."]);
        assert_eq!(
            of(&PredicateKey::Str),
            ["'json'", "\"lib/util\"", "\"fetched\""]
        );
    }

    #[test]
    fn operator_methods_called_by_name_are_calls() {
        let source = "names.-(locked).each { |g| g }\nkeys.&(other)\nm&.[](1)\na + b\n";
        assert_eq!(
            captures("rb", &PredicateKey::Call, source),
            ["-", "each", "&", "[]"]
        );
    }
}
