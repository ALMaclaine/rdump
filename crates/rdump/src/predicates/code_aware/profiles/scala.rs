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
    // Concrete methods and abstract declarations (`def area: Double` in a trait), operator
    // methods (`def *>(next: Tx): Tx`) included.
    let func_query = "
    (function_definition name: (identifier) @match)
    (function_definition name: (operator_identifier) @match)
    (function_declaration name: (identifier) @match)
    (function_declaration name: (operator_identifier) @match)
    ";
    // `def:` also counts named givens and the `val`/`var` members of a file, class, object
    // or trait body (like OCaml's top-level `let`s). Locals in a method body are not
    // definitions.
    let mut value_patterns = vec!["(given_definition name: (identifier) @match)".to_string()];
    for body in ["compilation_unit", "template_body", "with_template_body"] {
        for kind in ["val_definition", "var_definition"] {
            value_patterns.push(format!("({body} ({kind} pattern: (identifier) @match))"));
            value_patterns.push(format!(
                "({body} ({kind} pattern: (identifiers (identifier) @match)))"
            ));
        }
    }

    set_query(&mut queries, PredicateKey::Class, class_query.to_string());
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());
    set_query(&mut queries, PredicateKey::Object, object_query.to_string());
    set_query(&mut queries, PredicateKey::Trait, trait_query.to_string());
    set_query(&mut queries, PredicateKey::Enum, enum_query.to_string());
    set_query(&mut queries, PredicateKey::Func, func_query.to_string());
    set_query(&mut queries, PredicateKey::Def, value_patterns.join("\n"));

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
        (instance_expression (type_identifier) @match)
        (instance_expression (generic_type type: (type_identifier) @match))
        (instance_expression (stable_type_identifier (type_identifier) @match))
        (instance_expression (generic_type type: (stable_type_identifier (type_identifier) @match)))
        "
        .to_string(),
    );

    // --- Comments / Strings ---
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "[(comment) @match (block_comment) @match]".to_string(),
    );
    // Plain and triple-quoted strings, and interpolated strings (`s"hi $x"`) whole.
    set_query(
        &mut queries,
        PredicateKey::Str,
        "[(string) @match (interpolated_string_expression) @match]".to_string(),
    );

    LanguageProfile {
        name: "Scala",
        // sbt build definitions (`build.sbt`) are Scala.
        extensions: vec!["scala", "sbt"],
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
        let mut found = super::super::captures("scala", key, source);
        found.sort();
        found
    }

    pub(in super::super) const SOURCE: &str = r#"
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

    /// Constructs a corpus pass over real Scala code found missing.
    const SCALA3: &str = r#"
object Ops:
  val limit, slack = 2
  var count: Int = 0
  def *>[B](next: => B): B = next
  given intOrd: Ord[Int] with
    def compare(x: Int, y: Int) = 0
  given Ord[String] = ???
  def label(v: Any) = Item(1,
    v match
      case s: String => s
      case other => other.toString, 2)
  def make = { val local = 1; new java.util.ArrayDeque[Int](local) }
  def feed = new Projector.Feed(1)
/* block */
/** Scaladoc */
"#;

    #[test]
    fn operator_methods_block_comments_and_qualified_new_are_found() {
        assert_eq!(
            got(&PredicateKey::Func, SCALA3),
            ["*>", "compare", "feed", "label", "make"]
        );
        assert_eq!(
            got(&PredicateKey::Comment, SCALA3),
            ["/* block */", "/** Scaladoc */"]
        );
        let calls = got(&PredicateKey::Call, SCALA3);
        assert!(calls.contains(&"ArrayDeque".to_string()), "{calls:?}");
        assert!(calls.contains(&"Feed".to_string()), "{calls:?}");
    }

    #[test]
    fn def_adds_named_givens_and_member_values_but_not_locals() {
        assert_eq!(
            got(&PredicateKey::Def, SCALA3),
            [
                "*>", "Ops", "compare", "count", "feed", "intOrd", "label", "limit", "make",
                "slack",
            ]
        );
    }

    /// tree-sitter-scala 0.24 failed on an indented `match` used as an argument (Scala 3
    /// braceless syntax); 0.26 parses it.
    #[test]
    fn scala3_indented_match_argument_parses_without_errors() {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_scala::LANGUAGE.into())
            .expect("scala grammar");
        let tree = parser.parse(SCALA3, None).expect("parse");
        assert!(
            !tree.root_node().has_error(),
            "{}",
            tree.root_node().to_sexp()
        );
    }
}
