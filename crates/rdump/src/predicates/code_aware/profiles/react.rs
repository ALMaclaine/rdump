//! Tree-sitter language profile for `react` files.

use super::typescript::set_typescript_queries;
use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the React (JSX/TSX).
///
/// JSX and TSX files parse with the TSX grammar, so they get every TypeScript predicate
/// (`func`, `class`, `call`, `import`, …) plus the JSX ones below.
pub(super) fn create_react_profile() -> LanguageProfile {
    let language = tree_sitter_typescript::LANGUAGE_TSX.into();
    let mut queries = HashMap::new();
    set_typescript_queries(&mut queries);

    // --- Component & Element Queries ---
    // React requires component names to start with an uppercase letter, which separates
    // components from handlers (`const handleClick = () => …`), helpers and hooks.
    let component_query = r#"
        [
            (function_declaration
                name: (identifier) @match
                (#match? @match "^[A-Z]"))
            (variable_declarator
                name: (identifier) @match
                value: [(arrow_function) (function_expression)]
                (#match? @match "^[A-Z]"))
            (variable_declarator
                name: (identifier) @match
                value: (call_expression
                    function: [
                        (identifier) @_wrapper
                        (member_expression property: (property_identifier) @_wrapper)
                    ])
                (#match? @_wrapper "^(memo|forwardRef)$")
                (#match? @match "^[A-Z]"))
            (class_declaration
                name: (type_identifier) @match
                (class_heritage (extends_clause value: (_) @_base))
                (#match? @_base "(^|[.])(Pure)?Component$"))
        ]
    "#;
    let element_query = "
        [
            (jsx_opening_element name: (_) @match)
            (jsx_self_closing_element name: (_) @match)
        ]
    ";
    set_query(
        &mut queries,
        PredicateKey::Component,
        component_query.to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Element,
        element_query.to_string(),
    );

    // --- Prop Query ---
    let prop_query = "(jsx_attribute (property_identifier) @match)";
    set_query(&mut queries, PredicateKey::Prop, prop_query.to_string());

    LanguageProfile {
        name: "React",
        extensions: vec!["jsx", "tsx"],
        language,
        queries,
        def_is_union: false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    pub(in super::super) const SOURCE: &str = r#"import React, { memo, forwardRef, useState } from 'react';

export function App({ title }: Props) {
  const [count, setCount] = useState(0);
  const ref = React.useRef(null);
  const handleClick = () => setCount(count + 1);
  const user = users();
  return (
    <div className="app" onClick={handleClick}>
      <Button.Primary label="x" disabled />
      <h1>{title}</h1>
    </div>
  );
}

function helper(a: number) { return a; }
export const Arrow = () => <span />;
const Memo = memo(function Inner() { return null; });
const MemoArrow = React.memo(() => <p />);
export const Fwd = forwardRef((props, ref) => <input ref={ref} />);
class Legacy extends React.Component { render() { return <div />; } }
class Pure extends PureComponent {}
class Store {}
export function useAuth() { return useContext(Ctx); }
export const useThing = () => useState(1);
"#;

    fn get(key: &PredicateKey) -> Vec<String> {
        captures("jsx", key, SOURCE)
    }

    #[test]
    fn components_are_capitalized_functions_wrappers_and_component_classes() {
        assert_eq!(
            get(&PredicateKey::Component),
            ["App", "Arrow", "Memo", "MemoArrow", "Fwd", "Legacy", "Pure"]
        );
    }

    #[test]
    fn hooks_and_custom_hooks() {
        assert_eq!(
            get(&PredicateKey::Hook),
            ["useState", "useRef", "useContext", "useState"]
        );
        assert_eq!(get(&PredicateKey::CustomHook), ["useAuth", "useThing"]);
    }

    #[test]
    fn elements_and_props() {
        assert_eq!(
            get(&PredicateKey::Element),
            ["div", "Button.Primary", "h1", "span", "p", "input", "div"]
        );
        assert_eq!(
            get(&PredicateKey::Prop),
            ["className", "onClick", "label", "disabled", "ref"]
        );
    }

    #[test]
    fn jsx_files_have_the_typescript_predicates() {
        let funcs = get(&PredicateKey::Func);
        for name in ["App", "handleClick", "helper", "Arrow", "render", "useAuth"] {
            assert!(funcs.contains(&name.to_string()), "{name}: {funcs:?}");
        }
        assert_eq!(get(&PredicateKey::Class), ["Legacy", "Pure", "Store"]);
        let calls = get(&PredicateKey::Call);
        assert!(calls.contains(&"memo".to_string()), "{calls:?}");
        assert!(calls.contains(&"users".to_string()), "{calls:?}");
        assert_eq!(
            get(&PredicateKey::Import),
            ["import React, { memo, forwardRef, useState } from 'react';"]
        );
    }
}
