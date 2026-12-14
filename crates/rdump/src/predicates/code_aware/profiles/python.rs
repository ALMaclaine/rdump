//! Tree-sitter language profile for `python` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Python language.
pub(super) fn create_python_profile() -> LanguageProfile {
    let language = tree_sitter_python::LANGUAGE.into();
    let mut queries = HashMap::new();

    let class_query = "(class_definition name: (identifier) @match)";
    let func_query = "(function_definition name: (identifier) @match)";

    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());
    // PEP 695 aliases: `type Ids = list[int]` and generic `type Pair[T] = tuple[T, T]`.
    set_query(
        &mut queries,
        PredicateKey::Type,
        "
        (type_alias_statement left: (type (identifier) @match))
        (type_alias_statement left: (type (generic_type (identifier) @match)))
        "
        .to_string(),
    );

    // Query for `import`, `from ... import` and `from __future__ import` statements.
    set_query(
        &mut queries,
        PredicateKey::Import,
        "
        [
            (import_statement) @match
            (import_from_statement) @match
            (future_import_statement) @match
        ]
        "
        .to_string(),
    );

    // Query for function and method call sites.
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
       (call
           function: [
               (identifier) @match
               (attribute attribute: (identifier) @match)
           ]
       )
       ; The grammar reads `type(obj).attr = value` and `type(obj)[k] = value` as a PEP 695
       ; alias named `(obj).attr`: a real alias name is never parenthesised, so the `type`
       ; keyword there is a call of the builtin.
       (type_alias_statement
           \"type\" @match
           left: (type [
               (attribute object: (parenthesized_expression))
               (subscript value: (parenthesized_expression))
           ]))
       "
        .to_string(),
    );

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
        name: "Python",
        extensions: vec!["py", "pyi", "pyw"],
        language,
        queries,
        def_is_union: false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    pub(in super::super) const SOURCE: &str = r#"from __future__ import annotations
import os
import numpy as np
from typing import List, Optional
from . import sibling

@decorator
def top(a, b):
    """doc"""
    x = helper(a)
    obj.method(b)
    return x.attr

async def fetch():
    await client.get("u")

class Outer(Base):
    class Inner:
        def method(self):
            pass
    @property
    def prop(self):
        return f"val {self.x}"

lam = lambda q: q
type Ids = list[int]
type Pair[T] = tuple[T, T]
# a comment
s = 'single' + b"bytes"
"#;

    fn get(key: &PredicateKey) -> Vec<String> {
        captures("py", key, SOURCE)
    }

    #[test]
    fn definitions_include_decorated_async_and_nested_forms() {
        assert_eq!(get(&PredicateKey::Func), ["top", "fetch", "method", "prop"]);
        assert_eq!(get(&PredicateKey::Class), ["Outer", "Inner"]);
        assert_eq!(
            get(&PredicateKey::Def),
            [
                "top", "fetch", "Outer", "Inner", "method", "prop", "Ids", "Pair"
            ]
        );
        assert_eq!(get(&PredicateKey::Type), ["Ids", "Pair"]);
    }

    #[test]
    fn imports_are_whole_statements() {
        assert_eq!(
            get(&PredicateKey::Import),
            [
                "from __future__ import annotations",
                "import os",
                "import numpy as np",
                "from typing import List, Optional",
                "from . import sibling"
            ]
        );
    }

    #[test]
    fn calls_name_callees_but_not_attribute_reads_or_parameters() {
        assert_eq!(get(&PredicateKey::Call), ["helper", "method", "get"]);
    }

    #[test]
    fn comments_and_strings() {
        assert_eq!(get(&PredicateKey::Comment), ["# a comment"]);
        assert_eq!(
            get(&PredicateKey::Str),
            [
                "\"\"\"doc\"\"\"",
                "\"u\"",
                "f\"val {self.x}\"",
                "'single'",
                "b\"bytes\""
            ]
        );
    }

    #[test]
    fn type_builtin_calls_misread_as_aliases_are_calls() {
        // tree-sitter-python reads `type(obj).attr = v` as a PEP 695 alias; it is a call.
        let source =
            "type(mock).x = sig\ntype(m)[k] = g(z)\ntype Ids = list[int]\nprint(type(a))\n";
        assert_eq!(
            captures("py", &PredicateKey::Call, source),
            ["type", "type", "g", "print", "type"]
        );
        assert_eq!(captures("py", &PredicateKey::Type, source), ["Ids"]);
    }
}
