//! Tree-sitter language profile for `scala` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use std::collections::HashMap;

/// Creates the profile for the Scala language.
pub(super) fn create_scala_profile() -> LanguageProfile {
    let language = tree_sitter_scala::LANGUAGE.into();
    let mut queries = HashMap::new();

    // --- Definitions ---
    let class_query = "(class_definition name: (identifier) @match)";
    let object_query = "(object_definition name: (identifier) @match)";
    let trait_query = "(trait_definition name: (identifier) @match)";
    let enum_query = "(enum_definition name: (identifier) @match)";
    // `type Id = Int` is Scala's type alias (an `object` is not a type definition).
    let type_query = "(type_definition name: (type_identifier) @match)";
    // Concrete methods and abstract declarations (`def area: Double` in a trait).
    let func_query = "[(function_definition name: (identifier) @match) (function_declaration name: (identifier) @match)]";

    set_query(
        &mut queries,
        PredicateKey::Def,
        [
            class_query,
            object_query,
            trait_query,
            enum_query,
            type_query,
            func_query,
        ]
        .join("\n"),
    );
    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());
    set_query(&mut queries, PredicateKey::Object, object_query.to_string());
    set_query(&mut queries, PredicateKey::Trait, trait_query.to_string());
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());

    // --- Imports ---
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(import_declaration) @match".to_string(),
    );

    // --- Calls ---
    // Callee names: plain (`f(x)`), member (`xs.map(f)`), explicit type arguments
    // (`Foo.bar[Int](2)`) and `new T(...)`. Capturing the whole call made `call:` match its
    // arguments too.
    set_query(
        &mut queries,
        PredicateKey::Call,
        "
        (call_expression function: [
            (identifier) @match
            (field_expression field: (identifier) @match)
            (generic_function function: [
                (identifier) @match
                (field_expression field: (identifier) @match)
            ])
        ])
        (instance_expression [
            (type_identifier) @match
            (generic_type type: (type_identifier) @match)
        ])
        "
        .to_string(),
    );

    // --- Comments / Strings ---
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "(comment) @match".to_string(),
    );
    // Plain and triple-quoted strings, and interpolated strings (`s"hi $x"`) whole.
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[(string) @match (interpolated_string_expression) @match]".to_string(),
    );

    LanguageProfile {
        name: "Scala",
        extensions: vec!["scala"],
        language,
        queries,
    }
}

#[cfg(test)]
mod tests {
    use crate::parser::PredicateKey;

    /// Sorted captures of `key` over `source`.
    fn got(key: &PredicateKey, source: &str) -> Vec<String> {
        let mut found = super::super::captures("scala", key, source);
        found.sort();
        found
    }

    const SOURCE: &str = r#"
package app.core
import scala.collection.mutable
import a.{b, c => d}
case class Point(x: Int)
enum Color { case Red }
type Id = Int
trait Shape { def area: Double }
object Main {
  def run[T](value: T): Unit = {
    println(value)
    xs.map(f)
    List(1)
    new Point(1)
    Foo.bar[Int](2)
    val field = value.x
    // line comment
    val s = "text"
    val t = s"hi $value"
  }
}
"#;

    #[test]
    fn definitions_capture_their_names() {
        assert_eq!(got(&PredicateKey::Class, SOURCE), ["Point"]);
        assert_eq!(got(&PredicateKey::Object, SOURCE), ["Main"]);
        assert_eq!(got(&PredicateKey::Trait, SOURCE), ["Shape"]);
        assert_eq!(got(&PredicateKey::Enum, SOURCE), ["Color"]);
        assert_eq!(got(&PredicateKey::Type, SOURCE), ["Id"]);
        assert_eq!(got(&PredicateKey::Func, SOURCE), ["area", "run"]);
        assert_eq!(
            got(&PredicateKey::Def, SOURCE),
            ["Color", "Id", "Main", "Point", "Shape", "area", "run"]
        );
    }

    #[test]
    fn calls_capture_callee_names_not_whole_calls() {
        // A whole-call capture made `call:value` match `println(value)`.
        assert_eq!(
            got(&PredicateKey::Call, SOURCE),
            ["List", "Point", "bar", "map", "println"]
        );
    }

    #[test]
    fn imports_comments_and_strings_capture_whole_nodes() {
        assert_eq!(
            got(&PredicateKey::Import, SOURCE),
            ["import a.{b, c => d}", "import scala.collection.mutable"]
        );
        assert_eq!(got(&PredicateKey::Comment, SOURCE), ["// line comment"]);
        assert_eq!(
            got(&PredicateKey::Str, SOURCE),
            ["\"text\"", "s\"hi $value\""]
        );
    }
}
