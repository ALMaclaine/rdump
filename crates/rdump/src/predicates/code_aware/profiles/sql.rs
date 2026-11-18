//! Tree-sitter language profile for `sql` files.

use super::{LanguageProfile, set_query};
use crate::parser::PredicateKey;
use crate::predicates::code_aware::SqlDialect;
use std::collections::HashMap;

fn base_sql_queries() -> HashMap<PredicateKey, String> {
    let mut queries = HashMap::new();

    let table_query = "(create_table (object_reference name: (identifier) @match))";
    let view_query = "(create_view (object_reference name: (identifier) @match))";
    let mat_view_query = "(create_materialized_view (object_reference name: (identifier) @match))";
    let function_query = "(create_function (object_reference name: (identifier) @match))";
    let type_query = "(create_type (object_reference name: (identifier) @match))";
    // Other named objects. The grammar puts an index's name in its `column` field, and the
    // trigger's own name is the object reference right after `TRIGGER` (the second one is
    // the table it fires on).
    let object_query = "
    [
      (create_index (keyword_index) . column: (identifier) @match)
      (create_sequence (object_reference name: (identifier) @match))
      (create_schema (identifier) @match)
      (create_trigger (keyword_trigger) . (object_reference name: (identifier) @match))
    ]
    ";

    set_query(
        &mut queries,
        PredicateKey::Def,
        [
            table_query,
            view_query,
            mat_view_query,
            function_query,
            type_query,
            object_query,
        ]
        .join("\n"),
    );
    set_query(&mut queries, PredicateKey::Func, function_query.to_string());
    set_query(&mut queries, PredicateKey::Type, type_query.to_string());

    // SQL has no import statement; `import:` means "references this object" (a table, view
    // or function name anywhere in the file), so `import:users` finds every file that
    // depends on `users`.
    set_query(
        &mut queries,
        PredicateKey::Import,
        "(object_reference name: (identifier) @match)".to_string(),
    );

    set_query(
        &mut queries,
        PredicateKey::Call,
        // A trigger's `EXECUTE FUNCTION f()` / `EXECUTE PROCEDURE f()` names the function
        // it calls without an `invocation` node.
        "
        (invocation . (object_reference name: (identifier) @match))
        (create_trigger [(keyword_function) (keyword_procedure)] . (object_reference name: (identifier) @match))
        "
        .to_string(),
    );
    // `--` comments are `comment`; `/* … */` comments are `marginalia`.
    set_query(
        &mut queries,
        PredicateKey::Comment,
        "[(comment) @match (marginalia) @match]".to_string(),
    );
    // String literals only: `literal` also covers numbers and booleans. Quoted strings may
    // carry an `E`/`N`/`B`/`X` prefix; MySQL also quotes strings with `"`.
    set_query(
        &mut queries,
        PredicateKey::Str,
        r#"((literal) @match (#match? @match "^([EeNnBbXx]?'|\")"))"#.to_string(),
    );

    queries
}

fn sql_language() -> tree_sitter::Language {
    // tree-sitter-sequel exports LANGUAGE as a LanguageFn; convert to a Language
    tree_sitter_sequel::LANGUAGE.into()
}

fn extensions_for_dialect(dialect: SqlDialect) -> Vec<&'static str> {
    match dialect {
        SqlDialect::Generic => vec!["sql"],
        SqlDialect::Postgres => vec!["psql", "pgsql"],
        SqlDialect::Mysql => vec!["mysql"],
        // `.sqlite` is in practice a SQLite database file, not SQL text; SQLite SQL lives in
        // `.sql` files and is reached by dialect detection or `--dialect sqlite`.
        SqlDialect::Sqlite => vec![],
    }
}

fn make_profile(dialect: SqlDialect, display_name: &'static str) -> LanguageProfile {
    LanguageProfile {
        name: display_name,
        extensions: extensions_for_dialect(dialect),
        language: sql_language(),
        queries: base_sql_queries(),
        def_is_union: false,
    }
}

pub(super) fn create_generic_profile() -> LanguageProfile {
    make_profile(SqlDialect::Generic, "SQL (Generic)")
}

pub(super) fn create_postgres_profile() -> LanguageProfile {
    make_profile(SqlDialect::Postgres, "SQL (Postgres)")
}

pub(super) fn create_mysql_profile() -> LanguageProfile {
    make_profile(SqlDialect::Mysql, "SQL (MySQL)")
}

pub(super) fn create_sqlite_profile() -> LanguageProfile {
    make_profile(SqlDialect::Sqlite, "SQL (SQLite)")
}

#[cfg(test)]
mod tests {
    use super::super::captures;
    use crate::parser::PredicateKey;

    const SOURCE: &str = "-- line comment
/* block */
CREATE TABLE app.users (id INT PRIMARY KEY, name TEXT DEFAULT 'anon');
CREATE VIEW active_users AS SELECT * FROM app.users WHERE id > 10;
CREATE MATERIALIZED VIEW mv AS SELECT count(*) FROM orders;
CREATE FUNCTION add_one(x INT) RETURNS INT AS $$ SELECT x + 1 $$ LANGUAGE sql;
CREATE INDEX idx_name ON users (name);
CREATE TYPE mood AS ENUM ('sad', 'ok');
CREATE SCHEMA billing;
CREATE SEQUENCE seq_ids;
CREATE TRIGGER trg BEFORE INSERT ON users FOR EACH ROW EXECUTE FUNCTION audit();
SELECT upper(name), my_schema.fn(1) FROM users WHERE flag = TRUE AND n = 42;
INSERT INTO logs VALUES ('x', 3.5);
";

    fn get(key: &PredicateKey) -> Vec<String> {
        captures("sql", key, SOURCE)
    }

    #[test]
    fn def_lists_every_created_object() {
        assert_eq!(
            get(&PredicateKey::Def),
            [
                "users",
                "active_users",
                "mv",
                "add_one",
                "idx_name",
                "mood",
                "billing",
                "seq_ids",
                "trg"
            ]
        );
        assert_eq!(get(&PredicateKey::Func), ["add_one"]);
        assert_eq!(get(&PredicateKey::Type), ["mood"]);
    }

    #[test]
    fn calls_and_comments() {
        assert_eq!(get(&PredicateKey::Call), ["count", "audit", "upper", "fn"]);
        assert_eq!(
            get(&PredicateKey::Comment),
            ["-- line comment", "/* block */"]
        );
    }

    /// `substring(id FROM 10)` and `extract(epoch FROM t)` parse their first operand as an
    /// object reference too; only the function name is the callee.
    #[test]
    fn call_is_the_function_name_not_a_keyword_operand() {
        let source = "SELECT substring(id FROM 10), extract(epoch FROM now()) FROM t;";
        assert_eq!(
            captures("sql", &PredicateKey::Call, source),
            ["substring", "extract", "now"]
        );
    }

    /// A trigger calls the function it executes; the trigger and its table are not calls.
    #[test]
    fn trigger_execute_names_its_function_as_a_call() {
        let source = "CREATE TRIGGER a BEFORE UPDATE ON t FOR EACH ROW EXECUTE PROCEDURE s.f(1);\n\
                      CREATE OR REPLACE TRIGGER b AFTER INSERT ON t\n\
                      FOR EACH STATEMENT EXECUTE FUNCTION g();\n";
        assert_eq!(captures("sql", &PredicateKey::Call, source), ["f", "g"]);
    }

    #[test]
    fn import_is_any_object_reference() {
        let imports = get(&PredicateKey::Import);
        for name in ["users", "orders", "logs", "audit"] {
            assert!(imports.contains(&name.to_string()), "{name}: {imports:?}");
        }
    }

    #[test]
    fn strings_exclude_numbers_and_booleans() {
        assert_eq!(get(&PredicateKey::Str), ["'anon'", "'sad'", "'ok'", "'x'"]);
    }
}
