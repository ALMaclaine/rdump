//! Tree-sitter language profile for `elixir` files.
//!
//! Elixir definitions, imports and module attributes are all macro calls (`def handle(x)`,
//! `defmodule App`, `import Enum`, `@doc "…"`), so every query selects `call` nodes by their
//! `target` with `#any-of?` / `#not-any-of?`. A definition's name is the identifier at the
//! head of the macro's first argument: `def name(args)`, `def name(args) when guard`, or
//! the bare `def name` of a zero-arity function.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Macros that define a function.
const FUNCTION_MACROS: &str = r#""def" "defp" "defdelegate" "defguard" "defguardp" "defn" "defnp""#;

/// Macros that define a macro.
const MACRO_MACROS: &str = r#""defmacro" "defmacrop""#;

/// Every defining macro, whose first argument is a definition head, never a call.
const DEFINING_MACROS: &str = r#""def" "defp" "defdelegate" "defguard" "defguardp" "defn" "defnp" "defmacro" "defmacrop" "defmodule" "defprotocol" "defimpl""#;

/// Targets that are definitions, imports or special forms rather than calls (the list
/// tree-sitter-elixir's `tags.scm` ignores).
const NOT_CALLS: &str = r#""def" "defp" "defdelegate" "defguard" "defguardp" "defmacro" "defmacrop" "defn" "defnp" "defmodule" "defprotocol" "defimpl" "defstruct" "defexception" "defoverridable" "alias" "case" "cond" "else" "for" "if" "import" "quote" "raise" "receive" "require" "reraise" "super" "throw" "try" "unless" "unquote" "unquote_splicing" "use" "with""#;

/// The name of a definition made by one of `macros`.
fn definition_query(macros: &str) -> String {
    format!(
        r#"(call
  target: (identifier) @_macro
  (arguments .
    [
      (identifier) @match
      (call target: (identifier) @match)
      (binary_operator left: (call target: (identifier) @match) operator: "when")
    ])
  (#any-of? @_macro {macros}))"#
    )
}

/// The alias a `defmodule`/`defprotocol`/`defimpl` call names.
fn alias_definition_query(macro_name: &str) -> String {
    format!(
        r#"(call target: (identifier) @_macro (arguments . (alias) @match) (#eq? @_macro "{macro_name}"))"#
    )
}

/// Calls in every position a call can appear except a definition head (the first
/// argument of a defining macro, or the left of its `when` guard) and a module attribute
/// (`@doc "…"`). The callee is the local name or the right of a remote call's dot.
fn call_query() -> String {
    let callee = format!(
        "(call target: [(identifier) @match (dot right: (identifier) @match)] (#not-any-of? @match {NOT_CALLS}))"
    );
    let mut patterns: Vec<String> = [
        "source",
        "do_block",
        "body",
        "block",
        "after_block",
        "else_block",
        "rescue_block",
        "catch_block",
        "list",
        "tuple",
        "map_content",
        "bitstring",
        "interpolation",
        "access_call",
    ]
    .iter()
    .map(|parent| format!("({parent} {callee})"))
    .collect();
    patterns.extend([
        format!("(pair value: {callee})"),
        // Fields in source order: a pattern naming `right:` before `operator:` never matches.
        format!("(binary_operator operator: _ @_op right: {callee} (#not-eq? @_op \"::\"))"),
        format!(
            "(binary_operator left: {callee} operator: _ @_op (#not-any-of? @_op \"when\" \"::\"))"
        ),
        format!("(unary_operator operator: _ @_op operand: {callee} (#not-eq? @_op \"@\"))"),
        // Not the first argument: never a definition head.
        // The preceding sibling is captured: in tree-sitter 0.26 an uncaptured `(_) .` only
        // ever binds the first argument, so the third and later arguments were missed.
        format!("(arguments (_) @_previous . {callee})"),
        // The first argument of anything but a defining macro.
        format!(
            "(call target: (identifier) @_outer (arguments . {callee}) (#not-any-of? @_outer {DEFINING_MACROS}))"
        ),
        format!("(call target: (dot) (arguments . {callee}))"),
        format!("(call target: (call) (arguments . {callee}))"),
        // A clause head that is a condition (`cond do is_list(x) -> …`).
        format!("(stab_clause left: (arguments . {callee}))"),
        // The receiver of a chained remote call (`Mix.shell().info("…")`).
        format!("(dot left: {callee})"),
        // `value |> name` pipes into a function without parentheses.
        "(binary_operator operator: \"|>\" right: (identifier) @match)".to_string(),
    ]);
    patterns.join("\n")
}

/// Creates the profile for the Elixir language.
pub(super) fn create_elixir_profile() -> LanguageProfile {
    let language = tree_sitter_elixir::LANGUAGE.into();
    let mut queries = HashMap::new();

    let func_query = definition_query(FUNCTION_MACROS);
    let macro_query = definition_query(MACRO_MACROS);
    let module_query = alias_definition_query("defmodule");
    let protocol_query = alias_definition_query("defprotocol");
    let impl_query = alias_definition_query("defimpl");

    set_query(&mut queries, PredicateKey::Func, func_query);
    set_query(&mut queries, PredicateKey::Macro, macro_query);
    set_query(&mut queries, PredicateKey::Module, module_query);
    set_query(&mut queries, PredicateKey::Protocol, protocol_query);
    set_query(&mut queries, PredicateKey::Impl, impl_query);

    // `import`, `alias`, `require` and `use` statements, whole.
    set_query(
        &mut queries,
        PredicateKey::Import,
        r#"(call target: (identifier) @_directive (#any-of? @_directive "import" "alias" "require" "use")) @match"#
            .to_string(),
    );
    set_query(&mut queries, PredicateKey::Call, call_query());

    // Comments / Strings.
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
        name: "Elixir",
        extensions: vec!["ex", "exs"],
        language,
        queries,
        def_is_union: false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    pub(in super::super) const SOURCE: &str = r#"defmodule MyApp.Worker do
  @moduledoc "a worker"
  import Enum
  alias MyApp.Repo
  require Logger
  use GenServer
  # a comment
  @spec handle(integer, integer) :: integer
  def handle(x, y) when x > 0 do
    z = x + y
    Logger.info("handled #{z}")
    if valid?(z), do: helper(z), else: z
    z |> finish
  end

  defp helper(v), do: transform(v)
  defmacro trace(expr), do: expr
  def zero, do: 0
end

defprotocol Size do
  def size(data)
end

defimpl Size, for: Map do
  def size(map), do: map_size(map)
end
"#;

    fn of(key: &PredicateKey) -> Vec<String> {
        captures("ex", key, SOURCE)
    }

    #[test]
    fn functions_are_named_by_their_heads() {
        assert_eq!(
            of(&PredicateKey::Func),
            ["handle", "helper", "zero", "size", "size"]
        );
        assert_eq!(of(&PredicateKey::Macro), ["trace"]);
    }

    #[test]
    fn modules_protocols_and_impls_are_named_by_their_alias() {
        assert_eq!(of(&PredicateKey::Module), ["MyApp.Worker"]);
        assert_eq!(of(&PredicateKey::Protocol), ["Size"]);
        assert_eq!(of(&PredicateKey::Impl), ["Size"]);
        let defs = of(&PredicateKey::Def);
        for name in [
            "MyApp.Worker",
            "Size",
            "handle",
            "helper",
            "zero",
            "size",
            "trace",
        ] {
            assert!(defs.contains(&name.to_string()), "{name}: {defs:?}");
        }
    }

    #[test]
    fn definitions_never_capture_parameters_locals_or_attributes() {
        let defs = of(&PredicateKey::Def);
        for not_a_definition in [
            "x",
            "y",
            "z",
            "v",
            "data",
            "map",
            "moduledoc",
            "Enum",
            "Repo",
        ] {
            assert!(
                !defs.contains(&not_a_definition.to_string()),
                "{not_a_definition}: {defs:?}"
            );
        }
    }

    #[test]
    fn imports_are_whole_directives() {
        assert_eq!(
            of(&PredicateKey::Import),
            [
                "import Enum",
                "alias MyApp.Repo",
                "require Logger",
                "use GenServer"
            ]
        );
    }

    #[test]
    fn calls_are_callee_names_not_heads_keywords_or_attributes() {
        let calls = of(&PredicateKey::Call);
        assert_eq!(
            calls,
            [
                "info",
                "valid?",
                "helper",
                "finish",
                "transform",
                "map_size"
            ]
        );
    }

    #[test]
    fn calls_in_every_argument_operand_clause_and_receiver_position() {
        let source = r#"defmodule Calls do
  def run(x) do
    y = first(x)
    second(x) + third(x)
    outer(a, b, fourth(x), fifth(x))
    cond do
      sixth(x) -> :ok
    end
    Mix.seventh().eighth(x)
    unquote(f)(ninth(x))
  end
end
"#;
        assert_eq!(
            captures("ex", &PredicateKey::Call, source),
            [
                "first", "second", "third", "outer", "fourth", "fifth", "sixth", "seventh",
                "eighth", "ninth"
            ]
        );
    }

    #[test]
    fn comments_and_strings() {
        assert_eq!(of(&PredicateKey::Comment), ["# a comment"]);
        let strings = of(&PredicateKey::Str);
        assert_eq!(strings, ["\"a worker\"", "\"handled #{z}\""]);
    }
}
