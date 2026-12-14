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

    // --- Imports: `source FILE` and `. FILE`, captured whole so `import:lib.sh` matches
    // (`\.` and `\source` bypass aliases and are the same commands).
    set_query(
        &mut queries,
        PredicateKey::Import,
        r#"((command name: (command_name) @_name) @match (#any-of? @_name "source" "." "\\." "\\source"))"#
            .to_string(),
    );

    // --- Calls: the command's name, so `call:grep` does not match `echo "grep"`. The
    // grammar gives `unset` and the declaration builtins (`export`, `local`, `declare`,
    // `readonly`, `typeset`) their own nodes; they run as commands too.
    set_query(
        &mut queries,
        PredicateKey::Call,
        r#"
        (command name: (command_name) @match)
        (unset_command . ["unset" "unsetenv"] @match)
        (declaration_command . ["declare" "typeset" "export" "readonly" "local"] @match)
        "#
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
                ".", "./run.sh", "build_it", "echo", "echo", "grep", "local", "source"
            ]
        );
    }

    #[test]
    fn builtins_with_their_own_nodes_are_calls() {
        let source = "unset -f a b\nexport A=1\nreadonly B\ndeclare -a c\nf() { local d; }\n";
        assert_eq!(
            got(&PredicateKey::Call, source),
            ["declare", "export", "local", "readonly", "unset"]
        );
    }

    #[test]
    fn escaped_dot_and_source_are_imports() {
        // tree-sitter-bash 0.25.1 joins a line that starts with `\` to the previous command,
        // so each case is its own source.
        assert_eq!(
            got(&PredicateKey::Import, "\\. \"$NVM_DIR/nvm.sh\" --no-use\n"),
            ["\\. \"$NVM_DIR/nvm.sh\" --no-use"]
        );
        assert_eq!(
            got(&PredicateKey::Import, "\\source ./lib.sh\n"),
            ["\\source ./lib.sh"]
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
