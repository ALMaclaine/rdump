//! Tree-sitter language profile for `css` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the CSS language.
pub(super) fn create_css_profile() -> LanguageProfile {
    let language = tree_sitter_css::LANGUAGE.into();
    let mut queries = HashMap::new();

    // Class and id selectors are the definitions, wherever they appear in a selector
    // (`#header .title > span.badge`). A class inside a pseudo-class argument
    // (`a:not(.skip)`) also counts: it names the class the rule applies around.
    // `@keyframes` names and custom properties (`--accent: …`) are defined here too, so
    // `def:fade-in` and `def:--accent` find where an animation or a variable is set.
    let selector_query = r#"
    [
      (class_selector (class_name) @match)
      (id_selector (id_name) @match)
      (keyframes_statement (keyframes_name) @match)
    ]
    (declaration (property_name) @match (#match? @match "^--"))
    "#;
    set_query(&mut queries, PredicateKey::Def, selector_query.to_string());

    // Imports (e.g., @import url(".."))
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(import_statement) @match".to_string(),
    );

    // Calls: CSS functions (`calc()`, `var()`, `url()`, `rgb()`).
    set_query(
        &mut queries,
        PredicateKey::Call,
        "(call_expression (function_name) @match)".to_string(),
    );

    // Comments / Strings (quoted strings only; keywords like `red` are not strings).
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "(string_value) @match".to_string(),
    );

    LanguageProfile {
        name: "CSS",
        extensions: vec!["css"],
        language,
        queries,
        def_is_union: false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    const SOURCE: &str = r#"@import url("theme.css");
@import 'reset.css';
/* block comment */
.card { color: red; font-family: "Helvetica", sans-serif; }
#header .title > span.badge { margin: calc(1px + 2px); width: var(--w); }
div.note, .other:hover { content: 'x'; }
@media (max-width: 600px) { .mobile { display: none; } }
:root { --accent: blue; color: var(--accent); }
@keyframes fade-in { from { opacity: 0; } }
"#;

    fn get(key: &PredicateKey) -> Vec<String> {
        captures("css", key, SOURCE)
    }

    #[test]
    fn def_lists_selectors_keyframes_and_custom_properties() {
        // `var(--accent)` uses the variable and `color` is an ordinary property: neither
        // defines anything.
        assert_eq!(
            get(&PredicateKey::Def),
            [
                "card", "header", "title", "badge", "note", "other", "mobile", "--accent",
                "fade-in"
            ]
        );
    }

    #[test]
    fn calls_are_css_functions() {
        assert_eq!(get(&PredicateKey::Call), ["url", "calc", "var", "var"]);
    }

    #[test]
    fn strings_are_quoted_values_only() {
        assert_eq!(
            get(&PredicateKey::Str),
            ["\"theme.css\"", "'reset.css'", "\"Helvetica\"", "'x'"]
        );
    }

    #[test]
    fn imports_and_comments() {
        assert_eq!(
            get(&PredicateKey::Import),
            ["@import url(\"theme.css\");", "@import 'reset.css';"]
        );
        assert_eq!(get(&PredicateKey::Comment), ["/* block comment */"]);
    }
}
