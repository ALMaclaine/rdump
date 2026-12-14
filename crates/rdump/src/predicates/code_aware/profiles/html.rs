//! Tree-sitter language profile for `html` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the HTML language.
pub(super) fn create_html_profile() -> LanguageProfile {
    let language = tree_sitter_html::LANGUAGE.into();
    let mut queries = HashMap::new();

    // --- Elements as definitions (tag names, including self-closing tags) ---
    let element_query = "
    [
      (start_tag (tag_name) @match)
      (self_closing_tag (tag_name) @match)
    ]
    ";
    set_query(&mut queries, PredicateKey::Def, element_query.to_string());

    // Import-like tags: `<script src=…>` and `<link href=…>`, captured whole so
    // `import:jquery` matches the referenced URL. Inline scripts are not imports. Tag and
    // attribute names are case-insensitive in HTML (`<SCRIPT SRC=…>`).
    let import_query = r#"
    [
      (start_tag
        (tag_name) @_tag
        (attribute (attribute_name) @_attr)
        (#match? @_tag "^(?i:script|link)$")
        (#match? @_attr "^(?i:src|href)$")) @match
      (self_closing_tag
        (tag_name) @_tag
        (attribute (attribute_name) @_attr)
        (#match? @_tag "^(?i:script|link)$")
        (#match? @_attr "^(?i:src|href)$")) @match
    ]
    "#;
    set_query(&mut queries, PredicateKey::Import, import_query.to_string());

    // HTML has no calls; `call:` is not offered for it.

    // Comments / Strings: text content and attribute values. The grammar lexes a quoted
    // attribute value that starts with `<!--` (an SSI directive such as
    // `href="<!--#echo var="X" -->"`) as a comment; in HTML it is the value's text, so a
    // comment counts only in content and that leading part is a string.
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "[(document (comment) @match) (element (comment) @match) (ERROR (comment) @match)]"
            .to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[(text) @match (attribute_value) @match (quoted_attribute_value (comment) @match)]"
            .to_string(),
    );

    LanguageProfile {
        name: "HTML",
        extensions: vec!["html", "htm"],
        language,
        queries,
        def_is_union: false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    const SOURCE: &str = r#"<!DOCTYPE html>
<html>
<head>
  <link rel="stylesheet" href="style.css">
  <link rel="icon" href="fav.ico" />
  <script src="https://cdn.example.com/jquery.js"></script>
  <script>var inline = 1;</script>
  <SCRIPT SRC="legacy.js"></SCRIPT>
</head>
<body id="main">
  <!-- a comment -->
  <p title='single'>Hello world</p>
  <br/>
</body>
</html>
"#;

    fn get(key: &PredicateKey) -> Vec<String> {
        captures("html", key, SOURCE)
    }

    #[test]
    fn def_lists_every_tag_including_self_closing_ones() {
        assert_eq!(
            get(&PredicateKey::Def),
            [
                "html", "head", "link", "link", "script", "script", "SCRIPT", "body", "p", "br"
            ]
        );
    }

    #[test]
    fn imports_are_whole_script_and_link_tags_that_reference_a_url() {
        assert_eq!(
            get(&PredicateKey::Import),
            [
                r#"<link rel="stylesheet" href="style.css">"#,
                r#"<link rel="icon" href="fav.ico" />"#,
                r#"<script src="https://cdn.example.com/jquery.js">"#,
                r#"<SCRIPT SRC="legacy.js">"#,
            ]
        );
    }

    #[test]
    fn strings_are_text_and_attribute_values() {
        assert_eq!(
            get(&PredicateKey::Str),
            [
                "stylesheet",
                "style.css",
                "icon",
                "fav.ico",
                "https://cdn.example.com/jquery.js",
                "legacy.js",
                "main",
                "single",
                "Hello world"
            ]
        );
        assert_eq!(get(&PredicateKey::Comment), ["<!-- a comment -->"]);
    }

    /// `<!--` at the start of an attribute value is the value's text, not a comment.
    #[test]
    fn a_comment_marker_in_an_attribute_value_is_a_string() {
        let source = "<!-- top -->\n<div><!-- in --></div>\n\
                      <a href=\"<!--#echo var=\"X\" -->\" title='<!--y-->z'>t</a>\n";
        assert_eq!(
            captures("html", &PredicateKey::Comment, source),
            ["<!-- top -->", "<!-- in -->"]
        );
        let strings = captures("html", &PredicateKey::Str, source);
        assert!(strings.contains(&"<!--y-->".to_string()), "{strings:?}");
        assert!(strings.contains(&"z".to_string()), "{strings:?}");
    }
}
