//! Tree-sitter language profile for `haskell` files.
//!
//! Definitions are top-level (`declarations`) or class/instance members, so `let` and
//! `where` bindings, parameters and pattern variables are never captured.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Haskell language.
pub(super) fn create_haskell_profile() -> LanguageProfile {
    let language = tree_sitter_haskell::LANGUAGE.into();
    let mut queries = HashMap::new();

    // Functions and values: equations, plain bindings and type signatures, at the top
    // level or as class/instance members.
    // Operators count by their symbol: `(<>) = mappend` and `(=:) :: a -> b` name it in
    // parentheses, `x <+> y = ...` defines it infix (backticked names too: ``x `op` y``).
    // Foreign imports declare functions (`foreign import ccall "sin" c_sin :: ...`).
    let mut func_patterns = Vec::new();
    for parent in [
        "declarations",
        "class_declarations",
        "instance_declarations",
    ] {
        for kind in ["function", "bind", "signature"] {
            func_patterns.push(format!("({parent} ({kind} name: (variable) @match))"));
            func_patterns.push(format!(
                "({parent} ({kind} name: (prefix_id (operator) @match)))"
            ));
        }
        func_patterns.push(format!(
            "({parent} (function (infix operator: (operator) @match)))"
        ));
        func_patterns.push(format!(
            "({parent} (function (infix operator: (infix_id (variable) @match))))"
        ));
    }
    func_patterns
        .push("(foreign_import signature: (signature name: (variable) @match))".to_string());
    let func_query = func_patterns.join("\n");
    let type_query = "
    [
      (data_type name: (name) @match)
      (newtype name: (name) @match)
      (type_synomym name: (name) @match)
      (type_family name: (name) @match)
    ]
    ";
    let class_query = "(class name: (name) @match)";

    set_query(&mut queries, PredicateKey::Func, func_query);
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());
    set_query(&mut queries, PredicateKey::Class, class_query.to_string());

    // Import declarations, whole (`import qualified Data.Map as M`).
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(import) @match".to_string(),
    );

    // Calls: the function of an application, local (`sort xs`) or qualified
    // (`M.fromList xs`). A curried application nests, so only the innermost function is
    // captured.
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
        [
          (apply function: (variable) @match)
          (apply function: (qualified id: (variable) @match))
        ]
        "
        .to_string(),
    );

    // The module this file declares (`module Main where`), not module references.
    set_query(
        &mut queries,
        PredicateKey::Module,
        "(header module: (module) @match)".to_string(),
    );

    // Comments (including Haddock) / Strings.
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "[(comment) @match (haddock) @match]".to_string(),
    );
    set_query(
        &mut queries,
        PredicateKey::Str,
        "(string) @match".to_string(),
    );

    LanguageProfile {
        name: "Haskell",
        extensions: vec!["hs"],
        language,
        queries,
        def_is_union: false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    pub(in super::super) const SOURCE: &str = r#"module Main (main) where

import qualified Data.Map as M
import Data.List (sort)

-- | A shape.
data Shape = Circle Double | Square Double
newtype Age = Age Int
type Name = String

class Describable a where
  describe :: a -> String

instance Describable Shape where
  describe _ = "shape"

area :: Shape -> Double
area (Circle r) = pi * r * r
area (Square s) = s * s

main :: IO ()
main = do
  let xs = sort [3, 1, 2]
  print (M.fromList [(1, "a")])
  putStrLn (helper xs)
  where
    helper ys = show ys
"#;

    fn of(key: &PredicateKey) -> Vec<String> {
        captures("hs", key, SOURCE)
    }

    #[test]
    fn functions_are_top_level_or_member_names() {
        assert_eq!(
            of(&PredicateKey::Func),
            [
                "describe", "describe", "area", "area", "area", "main", "main"
            ]
        );
    }

    #[test]
    fn types_and_classes_are_named() {
        assert_eq!(of(&PredicateKey::Type), ["Shape", "Age", "Name"]);
        assert_eq!(of(&PredicateKey::Class), ["Describable"]);
    }

    #[test]
    fn definitions_never_capture_parameters_locals_or_where_bindings() {
        let defs = of(&PredicateKey::Def);
        for not_a_definition in ["r", "s", "xs", "ys", "helper", "a", "pi", "sort"] {
            assert!(
                !defs.contains(&not_a_definition.to_string()),
                "{not_a_definition}: {defs:?}"
            );
        }
    }

    #[test]
    fn imports_are_whole_declarations_and_module_is_the_header() {
        assert_eq!(
            of(&PredicateKey::Import),
            ["import qualified Data.Map as M", "import Data.List (sort)"]
        );
        assert_eq!(of(&PredicateKey::Module), ["Main"]);
    }

    #[test]
    fn calls_are_applied_functions_not_operands_or_constructors() {
        assert_eq!(
            of(&PredicateKey::Call),
            ["sort", "print", "fromList", "putStrLn", "helper", "show"]
        );
    }

    #[test]
    fn comments_and_strings() {
        assert_eq!(of(&PredicateKey::Comment), ["-- | A shape."]);
        assert_eq!(of(&PredicateKey::Str), ["\"shape\"", "\"a\""]);
    }

    /// Definitions a corpus pass over real Haskell code found missing.
    const MORE: &str = r#"module Ops where

class Monad m => MonadAsk m where
  ask :: m Int
  ask = pure 0
  (<+>) :: m a -> m a -> m a

(=:) :: Int -> Int -> Int
(=:) = (+)

x <^> y = x
a `dot` b = a

instance Semigroup T where
  (<>) = mergeT

foreign import ccall "sin" c_sin :: Double -> Double
"#;

    #[test]
    fn operators_class_defaults_and_foreign_imports_are_functions() {
        let mut found = captures("hs", &PredicateKey::Func, MORE);
        found.sort();
        assert_eq!(
            found,
            ["<+>", "<>", "<^>", "=:", "=:", "ask", "ask", "c_sin", "dot"]
        );
    }

    /// Literate Haskell (`.lhs`) is prose with `>`-prefixed or `\begin{code}` code; the
    /// grammar parses it as Haskell, so bird-track code was lost and prose matched `str:`.
    #[test]
    fn literate_haskell_is_not_claimed() {
        assert!(super::super::find_canonical_language_profile("lhs").is_none());
    }
}
