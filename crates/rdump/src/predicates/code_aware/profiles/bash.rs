//! Tree-sitter language profile for `bash` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for shell scripts (Bash).
pub(super) fn create_bash_profile() -> LanguageProfile {
    let language = tree_sitter_bash::LANGUAGE.into();
    let mut queries = HashMap::new();

    // --- Definitions ---
    let func_query = "(function_definition name: (word) @match)";
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());

    // --- Imports: `source FILE` and `. FILE`, captured whole so `import:lib.sh` matches.
    set_query(
        &mut queries,
        PredicateKey::Import,
        "((command name: (command_name) @_name) @match (#any-of? @_name \"source\" \".\"))"
            .to_string(),
    );

    // --- Calls: the command's name, so `call:grep` does not match `echo "grep"`.
    set_query(
        &mut queries,
        PredicateKey::Call,
        "(command name: (command_name) @match)".to_string(),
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
        // Quoted and ANSI-C (`$'\n'`) strings and here-document bodies.
        "[ (string) @match (raw_string) @match (ansi_c_string) @match (heredoc_body) @match ]"
            .to_string(),
    );

    LanguageProfile {
        name: "Bash",
        extensions: vec!["sh", "bash"],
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
        let mut found = super::super::captures("sh", key, source);
        found.sort();
        found
    }

    pub(in super::super) const SOURCE: &str = r#"#!/bin/bash
source ./lib.sh
. "$HOME/env"
function deploy() { echo "grep $1"; build_it --fast | grep ok; }
helper() { local x=1; }
FOO=bar ./run.sh
echo 'raw'
"#;

    #[test]
    fn functions_capture_both_definition_forms() {
        assert_eq!(got(&PredicateKey::Func, SOURCE), ["deploy", "helper"]);
        assert_eq!(got(&PredicateKey::Def, SOURCE), ["deploy", "helper"]);
    }

    #[test]
    fn imports_are_source_and_dot_commands_only() {
        // Every command used to count as an import, so `import:echo` matched.
        assert_eq!(
            got(&PredicateKey::Import, SOURCE),
            [". \"$HOME/env\"", "source ./lib.sh"]
        );
    }

    #[test]
    fn calls_capture_command_names_not_arguments() {
        // Whole commands used to be captured, so `call:grep` matched `echo "grep $1"`.
        assert_eq!(
            got(&PredicateKey::Call, SOURCE),
            [
                ".", "./run.sh", "build_it", "echo", "echo", "grep", "source"
            ]
        );
    }

    #[test]
    fn comments_and_strings_capture_whole_nodes() {
        assert_eq!(got(&PredicateKey::Comment, SOURCE), ["#!/bin/bash"]);
        assert_eq!(
            got(&PredicateKey::Str, SOURCE),
            ["\"$HOME/env\"", "\"grep $1\"", "'raw'"]
        );
    }

    #[test]
    fn ansi_c_and_heredoc_strings_are_strings() {
        let source = "printf $'a\\tb\\n'\necho $\"hello\"\ncat <<EOF\nbody line\nEOF\n";
        assert_eq!(
            got(&PredicateKey::Str, source),
            ["\"hello\"", "$'a\\tb\\n'", "body line\n"]
        );
    }
}
