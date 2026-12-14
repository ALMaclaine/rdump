//! RQL (rdump Query Language) parsing: grammar entry point, AST, and canonical form.
//!
//! RQL strings arrive from CLI arguments, configuration presets, and MCP clients, so
//! [`parse_query`] treats them as untrusted input (Rust-OE INPUT-1): it enforces
//! [`MAX_QUERY_BYTES`], [`MAX_QUERY_NESTING`], and [`MAX_QUERY_PREDICATES`] before the
//! recursive grammar, AST builder, and evaluator can exhaust the stack.

use anyhow::{Result, anyhow};
/// Re-export of pest's parser trait for the generated grammar.
///
/// Hidden and outside semver: it exposes the `pest` dependency, which may change
/// without a major release. Use [`parse_query`] instead.
#[doc(hidden)]
pub use pest::Parser;
use pest::iterators::{Pair, Pairs};
use pest::pratt_parser::{Assoc, Op, PrattParser};
use std::sync::LazyLock;

/// The pest-generated grammar and its rule enum.
///
/// Hidden and outside semver: grammar changes add or reorder `Rule` variants in any
/// release. Use [`parse_query`] and [`AstNode`] instead.
#[doc(hidden)]
pub use grammar::{RqlParser, Rule};

#[expect(
    missing_docs,
    reason = "pest_derive generates an undocumented `Rule::all_rules`; rule variants are documented in rql.pest"
)]
mod grammar {
    use pest_derive::Parser;

    /// Pest parser generated from `rql.pest`; use [`super::parse_query`] for validated parsing.
    #[derive(Parser, Debug, Clone, Copy)]
    #[grammar = "rql.pest"]
    pub struct RqlParser;
}

/// Maximum accepted query length in bytes (64 KiB).
///
/// Longer queries are rejected with an `Invalid query syntax` error before parsing.
pub const MAX_QUERY_BYTES: usize = 64 * 1024;

/// Maximum parenthesis nesting depth accepted by [`parse_query`].
///
/// The grammar, AST builder, and evaluator recurse once per nesting level; without this
/// bound roughly 1,000 nested `(` abort the process with a stack overflow on an 8 MiB main
/// thread, and a few hundred suffice on the 2 MiB worker threads used by searches and the
/// MCP server in debug builds. Parentheses inside quoted values are not
/// counted, because the grammar treats them as value text.
pub const MAX_QUERY_NESTING: usize = 64;

/// Maximum number of `key:value` predicates in one query.
///
/// Operator chains build an AST whose depth grows with the predicate count, and the
/// recursive evaluator walks it on worker threads with small stacks.
pub const MAX_QUERY_PREDICATES: usize = 1024;

static PRATT_PARSER: LazyLock<PrattParser<Rule>> = LazyLock::new(|| {
    PrattParser::new()
        .op(Op::infix(Rule::OR, Assoc::Left))
        .op(Op::infix(Rule::AND, Assoc::Left))
});

/// The key of a `key:value` predicate, resolved from its textual name or alias.
#[derive(Debug, PartialEq, Eq, Hash, Clone)]
#[non_exhaustive]
pub enum PredicateKey {
    /// `ext:` — file extension without the leading dot.
    Ext,
    /// `name:` — file name glob.
    Name,
    /// `path:` — substring/glob match on the relative path.
    Path,
    /// `path_exact:` — exact relative path match.
    PathExact,
    /// `contains:` (aliases `c:`, `content:`) — literal content substring.
    Contains,
    /// `matches:` (alias `m:`) — content regular expression.
    Matches,
    /// `size:` — file size comparison such as `>10kb`.
    Size,
    /// `modified:` — modification time comparison such as `<1d`.
    Modified,
    /// `changed:` — files git reports as changed (`worktree`, `staged`, or a revision).
    Changed,
    /// `in:` — restrict to files under a directory.
    In,
    // --- SEMANTIC PREDICATES ---
    /// `def:` — any named definition (class, struct, enum, ...).
    Def,
    /// `func:` — function or method definition.
    Func,
    /// `import:` — import/use/include statement.
    Import,
    /// `class:` — class definition.
    Class,
    /// `struct:` — struct definition.
    Struct,
    /// `enum:` — enum definition.
    Enum,
    /// `interface:` — interface definition.
    Interface,
    /// `trait:` — trait definition.
    Trait,
    /// `type:` — type alias or type definition.
    Type,
    /// `impl:` — implementation block.
    Impl,
    /// `macro:` — macro definition or invocation, per language profile.
    Macro,
    /// `module:` — module/namespace definition.
    Module,
    /// `object:` — object/singleton definition (e.g. Scala `object`).
    Object,
    /// `protocol:` — protocol definition (e.g. Swift).
    Protocol,
    /// `comment:` — text inside comments.
    Comment,
    /// `str:` — text inside string literals.
    Str,
    /// `call:` — function or method call site.
    Call,
    // --- React-specific Predicates ---
    /// `component:` — React component definition.
    Component,
    /// `element:` — JSX element name.
    Element,
    /// `hook:` — React hook call.
    Hook,
    /// `customhook:` — custom React hook definition.
    CustomHook,
    /// `prop:` — JSX prop name.
    Prop,
    /// Any unrecognized key, kept verbatim so validation can report it.
    Other(String),
}

impl AsRef<str> for PredicateKey {
    fn as_ref(&self) -> &str {
        match self {
            PredicateKey::Ext => "ext",
            PredicateKey::Name => "name",
            PredicateKey::Path => "path",
            PredicateKey::PathExact => "path_exact",
            PredicateKey::Contains => "contains",
            PredicateKey::Matches => "matches",
            PredicateKey::Size => "size",
            PredicateKey::Modified => "modified",
            PredicateKey::Changed => "changed",
            PredicateKey::In => "in",
            PredicateKey::Def => "def",
            PredicateKey::Func => "func",
            PredicateKey::Import => "import",
            PredicateKey::Class => "class",
            PredicateKey::Struct => "struct",
            PredicateKey::Enum => "enum",
            PredicateKey::Interface => "interface",
            PredicateKey::Trait => "trait",
            PredicateKey::Type => "type",
            PredicateKey::Impl => "impl",
            PredicateKey::Macro => "macro",
            PredicateKey::Module => "module",
            PredicateKey::Object => "object",
            PredicateKey::Protocol => "protocol",
            PredicateKey::Comment => "comment",
            PredicateKey::Str => "str",
            PredicateKey::Call => "call",
            PredicateKey::Component => "component",
            PredicateKey::Element => "element",
            PredicateKey::Hook => "hook",
            PredicateKey::CustomHook => "customhook",
            PredicateKey::Prop => "prop",
            PredicateKey::Other(s) => s.as_str(),
        }
    }
}
impl From<&str> for PredicateKey {
    fn from(s: &str) -> Self {
        match s {
            "ext" => Self::Ext,
            "name" => Self::Name,
            "path" => Self::Path,
            "path_exact" => Self::PathExact,
            "contains" => Self::Contains,
            "c" => Self::Contains,
            "content" => Self::Contains,
            "matches" => Self::Matches,
            "m" => Self::Matches,
            "size" => Self::Size,
            "modified" => Self::Modified,
            "changed" => Self::Changed,
            "in" => Self::In,
            // --- SEMANTIC ---
            "def" => Self::Def,
            "func" => Self::Func,
            "import" => Self::Import,
            "class" => Self::Class,
            "struct" => Self::Struct,
            "enum" => Self::Enum,
            "interface" => Self::Interface,
            "trait" => Self::Trait,
            "type" => Self::Type,
            "impl" => Self::Impl,
            "macro" => Self::Macro,
            "module" => Self::Module,
            "object" => Self::Object,
            "protocol" => Self::Protocol,
            "comment" => Self::Comment,
            "str" => Self::Str,
            "call" => Self::Call,
            // --- REACT ---
            "component" => Self::Component,
            "element" => Self::Element,
            "hook" => Self::Hook,
            "customhook" => Self::CustomHook,
            "prop" => Self::Prop,
            // Any other key is captured here.
            other => Self::Other(other.to_string()),
        }
    }
}

/// A parsed RQL expression tree.
#[derive(Debug, PartialEq, Clone)]
pub enum AstNode {
    /// A `key:value` predicate; quoted values are unescaped.
    Predicate(PredicateKey, String),
    /// A binary `&`/`|` (or `and`/`or`) combination of two sub-expressions.
    LogicalOp(LogicalOperator, Box<AstNode>, Box<AstNode>),
    /// A negated sub-expression (`!` or `not`).
    Not(Box<AstNode>),
}

/// A binary logical operator in an [`AstNode::LogicalOp`].
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum LogicalOperator {
    /// Both operands must match (`&`, `and`).
    And,
    /// Either operand may match (`|`, `or`).
    Or,
}

impl AstNode {
    /// Render the tree back to a canonical RQL string.
    ///
    /// Operators are rendered as `&`/`|`, values are quoted only when required, and
    /// parentheses are added only where precedence needs them, so parsing the result
    /// yields an equivalent tree.
    pub fn to_canonical_string(&self) -> String {
        match self {
            AstNode::Predicate(key, value) => {
                format!("{}:{}", key.as_ref(), quote_if_needed(value))
            },
            AstNode::LogicalOp(op, left, right) => {
                let symbol = match op {
                    LogicalOperator::And => "&",
                    LogicalOperator::Or => "|",
                };
                format!(
                    "{} {symbol} {}",
                    wrap_if_needed(left, *op),
                    wrap_if_needed(right, *op)
                )
            },
            AstNode::Not(inner) => match &**inner {
                AstNode::Predicate(_, _) => format!("!{}", inner.to_canonical_string()),
                AstNode::LogicalOp(..) | AstNode::Not(_) => {
                    format!("!({})", inner.to_canonical_string())
                },
            },
        }
    }
}

/// Reject queries that exceed the length or nesting bounds before invoking the
/// recursive grammar.
fn check_query_bounds(query: &str) -> Result<()> {
    if query.len() > MAX_QUERY_BYTES {
        return Err(anyhow!(
            "invalid query syntax: query is {} bytes; the maximum is {MAX_QUERY_BYTES} bytes",
            query.len()
        ));
    }
    let mut depth: usize = 0;
    let bytes = query.as_bytes();
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'(' => {
                depth = depth.saturating_add(1);
                if depth > MAX_QUERY_NESTING {
                    return Err(anyhow!(
                        "invalid query syntax: parentheses nest deeper than {MAX_QUERY_NESTING} levels"
                    ));
                }
                i += 1;
            },
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
            },
            byte if is_identifier_byte(byte) => i = skip_identifier_and_value(bytes, i),
            _ => i += 1,
        }
    }
    Ok(())
}

/// Bytes allowed in an `identifier` (`rql.pest`).
const fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Grammar whitespace (`WHITESPACE` in `rql.pest`).
const fn is_rql_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

/// Skip an identifier and, when it is a predicate key, its value, mirroring the grammar:
/// a value starting with a quote is a quoted span (backslash escapes the next byte) when
/// it is terminated; otherwise the value is unquoted and ends at whitespace or a
/// parenthesis. Parentheses inside a quoted span never reach the recursive `factor`
/// rule, so they must not count toward nesting depth — and a `)` there must not lower it.
fn skip_identifier_and_value(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while bytes.get(i).copied().is_some_and(is_identifier_byte) {
        i += 1;
    }
    let mut j = i;
    while bytes.get(j).copied().is_some_and(is_rql_whitespace) {
        j += 1;
    }
    if bytes.get(j) != Some(&b':') {
        return i;
    }
    j += 1;
    while bytes.get(j).copied().is_some_and(is_rql_whitespace) {
        j += 1;
    }
    if let Some(&quote @ (b'"' | b'\'')) = bytes.get(j) {
        let mut k = j + 1;
        while let Some(&byte) = bytes.get(k) {
            if byte == b'\\' {
                k += 2;
            } else if byte == quote {
                return k + 1;
            } else {
                k += 1;
            }
        }
        // Unterminated: the grammar falls back to an unquoted value.
    }
    while bytes
        .get(j)
        .copied()
        .is_some_and(|byte| !is_rql_whitespace(byte) && byte != b'(' && byte != b')')
    {
        j += 1;
    }
    j
}

/// Parse an RQL query string into an [`AstNode`].
///
/// This is the single validated entry point for untrusted query text.
///
/// # Errors
///
/// Returns an error when the query is empty or whitespace, exceeds [`MAX_QUERY_BYTES`],
/// nests parentheses deeper than [`MAX_QUERY_NESTING`], contains more than
/// [`MAX_QUERY_PREDICATES`] predicates, or is syntactically invalid. Every error except
/// the empty-query case starts with `Invalid query syntax`, which the CLI and MCP
/// surfaces classify as a query-validation failure.
pub fn parse_query(query: &str) -> Result<AstNode> {
    parse_query_unclassified(query).map_err(|err| {
        crate::request::classify_as(rdump_contracts::ErrorCode::QueryValidation, err)
    })
}

/// [`parse_query`] without the explicit `QueryValidation` classification.
fn parse_query_unclassified(query: &str) -> Result<AstNode> {
    if query.trim().is_empty() {
        return Err(anyhow!("query cannot be empty"));
    }
    check_query_bounds(query)?;

    let mut pairs =
        RqlParser::parse(Rule::query, query).map_err(|e| anyhow!("invalid query syntax:\n{e}"))?;
    let predicate_count = pairs
        .clone()
        .flatten()
        .filter(|pair| pair.as_rule() == Rule::predicate)
        .count();
    if predicate_count > MAX_QUERY_PREDICATES {
        return Err(anyhow!(
            "invalid query syntax: query has {predicate_count} predicates; the maximum is {MAX_QUERY_PREDICATES}"
        ));
    }
    // Unpack query -> expression to get the token stream for the Pratt parser.
    let expression = pairs
        .next()
        .and_then(|query_pair| query_pair.into_inner().next())
        .ok_or_else(|| anyhow!("invalid query syntax: missing expression"))?;
    build_ast_from_expression_pairs(expression.into_inner())
}

/// Parse a query and render it in canonical form (see [`AstNode::to_canonical_string`]).
///
/// The canonical form can be longer than the query (aliases expand, values gain quotes);
/// it is returned only when it is itself a valid query.
///
/// # Errors
///
/// Returns the same errors as [`parse_query`], and an `invalid query syntax` error when the
/// canonical form would exceed [`MAX_QUERY_BYTES`].
pub fn normalize_query(query: &str) -> Result<String> {
    bounded_canonical_string(&parse_query(query)?)
}

/// `ast` in canonical form, or an `invalid query syntax` error when that form would exceed
/// [`MAX_QUERY_BYTES`] and so would not parse again.
pub(crate) fn bounded_canonical_string(ast: &AstNode) -> Result<String> {
    let canonical = ast.to_canonical_string();
    if canonical.len() > MAX_QUERY_BYTES {
        return Err(anyhow!(
            "invalid query syntax: normalized query is {} bytes; the maximum is {MAX_QUERY_BYTES} bytes",
            canonical.len()
        ));
    }
    Ok(canonical)
}

// This function is the heart of the parser, using the Pratt method. It consumes
// the token stream for a single expression level.
fn build_ast_from_expression_pairs(pairs: Pairs<'_, Rule>) -> Result<AstNode> {
    if pairs
        .clone()
        .next()
        .is_some_and(|p| matches!(p.as_rule(), Rule::AND | Rule::OR))
    {
        return Err(anyhow!(
            "invalid query syntax: query cannot start with an operator"
        ));
    }

    if pairs
        .clone()
        .next_back()
        .is_some_and(|p| matches!(p.as_rule(), Rule::AND | Rule::OR))
    {
        return Err(anyhow!(
            "invalid query syntax: query cannot end with an operator"
        ));
    }

    // The token stream must strictly alternate term, operator, term, ... so the Pratt
    // parser never sees a sequence it cannot reduce (it panics on those). Adjacent
    // terms are implicit operators, which are not supported; adjacent operators
    // (e.g. `a:1 & & b:2`, found by the `rql_parse` fuzz target) have no operand.
    let mut last_was_term: Option<bool> = None;
    for pair in pairs.clone() {
        let current_is_term = matches!(pair.as_rule(), Rule::term);
        match (last_was_term, current_is_term) {
            (Some(true), true) => {
                return Err(anyhow!(
                    "invalid query syntax: missing logical operator (like '&' or '|') between predicates. Implicit operators are not supported"
                ));
            },
            (Some(false), false) => {
                return Err(anyhow!(
                    "invalid query syntax: consecutive logical operators without a predicate between them"
                ));
            },
            (None | Some(true), false) | (None | Some(false), true) => {},
        }
        last_was_term = Some(current_is_term);
    }

    // The Pratt parser panics on token sequences it cannot reduce; the checks above
    // reject the known cases and this guard turns any remaining one into an error.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        PRATT_PARSER
            .map_primary(build_ast_from_term)
            .map_infix(|lhs, op, rhs| {
                let rule = op.as_rule();
                let operator = infix_operator(rule).ok_or_else(|| {
                    anyhow!("invalid query syntax: unexpected operator rule {rule:?}")
                })?;
                Ok(AstNode::LogicalOp(operator, Box::new(lhs?), Box::new(rhs?)))
            })
            .parse(pairs)
    }))
    .map_err(|panic_payload| {
        let detail = panic_payload
            .downcast_ref::<&str>()
            .map(|message| (*message).to_string())
            .or_else(|| panic_payload.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        anyhow!("invalid query syntax: expression could not be parsed. {detail}")
    })?
}

/// The logical operator for an infix token rule, if it is one.
fn infix_operator(rule: Rule) -> Option<LogicalOperator> {
    match rule {
        Rule::AND => Some(LogicalOperator::And),
        Rule::OR => Some(LogicalOperator::Or),
        Rule::EOI
        | Rule::query
        | Rule::expression
        | Rule::term
        | Rule::factor
        | Rule::predicate
        | Rule::generic_predicate
        | Rule::identifier
        | Rule::value
        | Rule::unquoted_value
        | Rule::quoted_value
        | Rule::single_quoted
        | Rule::double_quoted
        | Rule::NOT
        | Rule::KEYWORD_CHAR
        | Rule::WHITESPACE => None,
    }
}

// This function handles the "primary" parts of the grammar: predicates,
// parenthesized expressions, and negation.
fn build_ast_from_term(pair: Pair<'_, Rule>) -> Result<AstNode> {
    let rule = pair.as_rule();
    match rule {
        Rule::predicate => {
            let mut inner = pair.into_inner();
            if let Some(inner_predicate) = inner.next() {
                let inner_rule = inner_predicate.as_rule(); // Get the rule before moving
                let mut predicate_parts = inner_predicate.into_inner();
                let key_pair = predicate_parts
                    .next()
                    .ok_or_else(|| anyhow!("missing key in predicate for rule {inner_rule:?}"))?;
                let value_pair = predicate_parts.next().ok_or_else(|| {
                    anyhow!("missing value in predicate for key '{}'", key_pair.as_str())
                })?;
                let key = PredicateKey::from(key_pair.as_str());
                let value = unescape_value(value_pair.as_str());
                Ok(AstNode::Predicate(key, value))
            } else {
                Err(anyhow!("invalid predicate: empty inner rule"))
            }
        },
        Rule::expression => {
            // A parenthesized expression. Recurse by parsing its inner pairs.
            build_ast_from_expression_pairs(pair.into_inner())
        },
        Rule::term => {
            let mut inner = pair.into_inner();
            let first = inner
                .next()
                .ok_or_else(|| anyhow!("invalid query syntax: empty term"))?;
            if first.as_rule() == Rule::NOT {
                let factor = inner
                    .next()
                    .ok_or_else(|| anyhow!("invalid query syntax: negation without operand"))?;
                let ast = build_ast_from_term(factor)?;
                Ok(AstNode::Not(Box::new(ast)))
            } else {
                build_ast_from_term(first)
            }
        },
        Rule::factor => {
            let inner = pair
                .into_inner()
                .next()
                .ok_or_else(|| anyhow!("invalid query syntax: empty group"))?;
            build_ast_from_term(inner)
        },
        Rule::EOI
        | Rule::query
        | Rule::generic_predicate
        | Rule::identifier
        | Rule::value
        | Rule::unquoted_value
        | Rule::quoted_value
        | Rule::single_quoted
        | Rule::double_quoted
        | Rule::AND
        | Rule::OR
        | Rule::NOT
        | Rule::KEYWORD_CHAR
        | Rule::WHITESPACE => Err(anyhow!("unknown primary rule: {rule:?}")),
    }
}

fn unescape_value(value: &str) -> String {
    let mut chars = value.chars();
    let quote_char = chars.next();
    if matches!(quote_char, Some('"' | '\'')) {
        // Drop the closing quote; the grammar guarantees it matches the opening one.
        let _closing_quote = chars.next_back();
        let mut unescaped = String::with_capacity(value.len());
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next_c) = chars.next() {
                    unescaped.push(next_c);
                }
            } else {
                unescaped.push(c);
            }
        }
        return unescaped;
    }
    value.to_string()
}

fn quote_if_needed(value: &str) -> String {
    if value.is_empty()
        || value.starts_with(['"', '\''])
        || value.contains(char::is_whitespace)
        || value.contains('&')
        || value.contains('|')
        || value.contains('(')
        || value.contains(')')
    {
        // Escape backslashes first so `unescape_value` restores the exact value.
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        value.to_string()
    }
}

fn wrap_if_needed(node: &AstNode, parent: LogicalOperator) -> String {
    match (parent, node) {
        (LogicalOperator::And, AstNode::LogicalOp(LogicalOperator::Or, _, _)) => {
            format!("({})", node.to_canonical_string())
        },
        (LogicalOperator::And | LogicalOperator::Or, _) => node.to_canonical_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Helper to create a predicate node for cleaner tests.
    fn predicate(key: PredicateKey, value: &str) -> Box<AstNode> {
        Box::new(AstNode::Predicate(key, value.to_string()))
    }

    #[test]
    fn test_parse_simple_predicate() {
        let ast = parse_query("ext:rs").unwrap();
        assert_eq!(ast, *predicate(PredicateKey::Ext, "rs"));
    }

    #[test]
    fn test_parse_predicate_with_quoted_value() {
        let ast = parse_query("name:\"foo bar\"").unwrap();
        assert_eq!(ast, *predicate(PredicateKey::Name, "foo bar"));
    }

    #[test]
    fn test_parse_logical_and() {
        let ast = parse_query("ext:rs & name:\"foo\"").unwrap();
        assert_eq!(
            ast,
            AstNode::LogicalOp(
                LogicalOperator::And,
                predicate(PredicateKey::Ext, "rs"),
                predicate(PredicateKey::Name, "foo")
            )
        );
    }

    #[test]
    fn test_parse_logical_or() {
        let ast = parse_query("ext:rs | ext:toml").unwrap();
        assert_eq!(
            ast,
            AstNode::LogicalOp(
                LogicalOperator::Or,
                predicate(PredicateKey::Ext, "rs"),
                predicate(PredicateKey::Ext, "toml")
            )
        );
    }

    #[test]
    fn test_parse_negation() {
        let ast = parse_query("!ext:rs").unwrap();
        assert_eq!(ast, AstNode::Not(predicate(PredicateKey::Ext, "rs")));
    }

    #[test]
    fn test_parse_complex_query() {
        let ast = parse_query("ext:rs & (name:\"foo\" | name:\"bar\") & !path:tests").unwrap();
        let inner_or = AstNode::LogicalOp(
            LogicalOperator::Or,
            predicate(PredicateKey::Name, "foo"),
            predicate(PredicateKey::Name, "bar"),
        );
        let and_with_or = AstNode::LogicalOp(
            LogicalOperator::And,
            predicate(PredicateKey::Ext, "rs"),
            Box::new(inner_or),
        );
        let final_ast = AstNode::LogicalOp(
            LogicalOperator::And,
            Box::new(and_with_or),
            Box::new(AstNode::Not(predicate(PredicateKey::Path, "tests"))),
        );
        assert_eq!(ast, final_ast);
    }

    #[test]
    fn test_unescape_value() {
        assert_eq!(unescape_value(r#""hello \"world\"""#), "hello \"world\"");
        assert_eq!(unescape_value(r#"'hello \'world\'""#), "hello 'world'");
        assert_eq!(unescape_value(r#""a \\ b""#), "a \\ b");
        assert_eq!(unescape_value("no_quotes"), "no_quotes");
    }

    #[test]
    fn test_parse_predicate_with_special_chars_in_value() {
        let ast = parse_query(r#"name:"foo&bar""#).unwrap();
        assert_eq!(ast, *predicate(PredicateKey::Name, "foo&bar"));
    }

    #[test]
    fn test_parse_semantic_predicates() {
        let ast_def = parse_query("def:User").unwrap();
        assert_eq!(ast_def, *predicate(PredicateKey::Def, "User"));

        let ast_func = parse_query("func:get_user").unwrap();
        assert_eq!(ast_func, *predicate(PredicateKey::Func, "get_user"));

        let ast_import = parse_query("import:serde").unwrap();
        assert_eq!(ast_import, *predicate(PredicateKey::Import, "serde"));
    }

    #[test]
    fn test_parse_granular_and_syntactic_predicates() {
        assert_eq!(
            parse_query("class:Foo").unwrap(),
            *predicate(PredicateKey::Class, "Foo")
        );
        assert_eq!(
            parse_query("struct:Bar").unwrap(),
            *predicate(PredicateKey::Struct, "Bar")
        );
        assert_eq!(
            parse_query("comment:TODO").unwrap(),
            *predicate(PredicateKey::Comment, "TODO")
        );
        assert_eq!(
            parse_query("str:'api_key'").unwrap(),
            *predicate(PredicateKey::Str, "api_key")
        );
        assert_eq!(
            parse_query("call:my_func").unwrap(),
            *predicate(PredicateKey::Call, "my_func")
        );
    }

    #[test]
    fn test_parse_react_and_new_rust_predicates() {
        assert_eq!(
            parse_query("component:App").unwrap(),
            *predicate(PredicateKey::Component, "App")
        );
        assert_eq!(
            parse_query("hook:useState").unwrap(),
            *predicate(PredicateKey::Hook, "useState")
        );
        assert_eq!(
            parse_query("macro:my_macro").unwrap(),
            *predicate(PredicateKey::Macro, "my_macro")
        );
        assert_eq!(
            parse_query("impl:User").unwrap(),
            *predicate(PredicateKey::Impl, "User")
        );
    }

    #[test]
    fn test_error_on_trailing_operator() {
        let result = parse_query("ext:rs &");
        let err = result.unwrap_err();
        assert!(
            err.to_string()
                .contains("query cannot end with an operator")
        );
    }

    #[test]
    fn test_error_on_missing_value() {
        let result = parse_query("ext:");
        let err = result.unwrap_err();
        assert!(err.to_string().contains("invalid query syntax:"));
    }

    #[test]
    fn test_error_on_unclosed_parenthesis() {
        let result = parse_query("(ext:rs | path:src");
        let err = result.unwrap_err();
        assert!(err.to_string().contains("invalid query syntax:"));
    }

    #[test]
    fn test_error_on_empty_query() {
        let result = parse_query("");
        assert_eq!(result.unwrap_err().to_string(), "query cannot be empty");
    }

    #[test]
    fn test_error_on_whitespace_query() {
        let result = parse_query("   ");
        assert_eq!(result.unwrap_err().to_string(), "query cannot be empty");
    }

    #[test]
    fn test_parse_keyword_operators() {
        // AND
        let ast_and = parse_query("ext:rs and name:\"foo\"").unwrap();
        assert_eq!(
            ast_and,
            AstNode::LogicalOp(
                LogicalOperator::And,
                predicate(PredicateKey::Ext, "rs"),
                predicate(PredicateKey::Name, "foo")
            )
        );

        // OR
        let ast_or = parse_query("ext:rs or ext:toml").unwrap();
        assert_eq!(
            ast_or,
            AstNode::LogicalOp(
                LogicalOperator::Or,
                predicate(PredicateKey::Ext, "rs"),
                predicate(PredicateKey::Ext, "toml")
            )
        );

        // NOT
        let ast_not = parse_query("not ext:rs").unwrap();
        assert_eq!(ast_not, AstNode::Not(predicate(PredicateKey::Ext, "rs")));
    }

    #[test]
    fn test_parse_mixed_operators() {
        let ast = parse_query("ext:rs and (name:foo or name:bar) & not path:tests").unwrap();
        let inner_or = AstNode::LogicalOp(
            LogicalOperator::Or,
            predicate(PredicateKey::Name, "foo"),
            predicate(PredicateKey::Name, "bar"),
        );
        let and_with_or = AstNode::LogicalOp(
            LogicalOperator::And,
            predicate(PredicateKey::Ext, "rs"),
            Box::new(inner_or),
        );
        let final_ast = AstNode::LogicalOp(
            LogicalOperator::And,
            Box::new(and_with_or),
            Box::new(AstNode::Not(predicate(PredicateKey::Path, "tests"))),
        );
        assert_eq!(ast, final_ast);
    }

    #[test]
    fn test_parse_unknown_predicate() {
        let ast = parse_query("unknown:predicate").unwrap();
        assert_eq!(
            ast,
            *predicate(PredicateKey::Other("unknown".to_string()), "predicate")
        );
    }

    #[test]
    fn test_parse_all_metadata_predicates() {
        // Test all metadata predicates to exercise PredicateKey::from and as_ref
        assert_eq!(
            parse_query("path_exact:/foo/bar").unwrap(),
            *predicate(PredicateKey::PathExact, "/foo/bar")
        );
        assert_eq!(
            parse_query("contains:TODO").unwrap(),
            *predicate(PredicateKey::Contains, "TODO")
        );
        assert_eq!(
            parse_query("matches:^test_").unwrap(),
            *predicate(PredicateKey::Matches, "^test_")
        );
        assert_eq!(
            parse_query("size:>1000").unwrap(),
            *predicate(PredicateKey::Size, ">1000")
        );
        assert_eq!(
            parse_query("modified:<1d").unwrap(),
            *predicate(PredicateKey::Modified, "<1d")
        );
        assert_eq!(
            parse_query("in:src/").unwrap(),
            *predicate(PredicateKey::In, "src/")
        );
    }

    #[test]
    fn test_parse_all_semantic_predicates() {
        // Test all semantic predicates
        assert_eq!(
            parse_query("enum:Status").unwrap(),
            *predicate(PredicateKey::Enum, "Status")
        );
        assert_eq!(
            parse_query("interface:IUser").unwrap(),
            *predicate(PredicateKey::Interface, "IUser")
        );
        assert_eq!(
            parse_query("trait:Display").unwrap(),
            *predicate(PredicateKey::Trait, "Display")
        );
        assert_eq!(
            parse_query("type:UserId").unwrap(),
            *predicate(PredicateKey::Type, "UserId")
        );
    }

    #[test]
    fn test_parse_all_react_predicates() {
        // Test all React-specific predicates
        assert_eq!(
            parse_query("element:div").unwrap(),
            *predicate(PredicateKey::Element, "div")
        );
        assert_eq!(
            parse_query("customhook:useAuth").unwrap(),
            *predicate(PredicateKey::CustomHook, "useAuth")
        );
        assert_eq!(
            parse_query("prop:onClick").unwrap(),
            *predicate(PredicateKey::Prop, "onClick")
        );
    }

    #[test]
    fn test_predicate_key_as_ref() {
        // Directly test as_ref() for all PredicateKey variants
        assert_eq!(PredicateKey::Ext.as_ref(), "ext");
        assert_eq!(PredicateKey::Name.as_ref(), "name");
        assert_eq!(PredicateKey::Path.as_ref(), "path");
        assert_eq!(PredicateKey::PathExact.as_ref(), "path_exact");
        assert_eq!(PredicateKey::Contains.as_ref(), "contains");
        assert_eq!(PredicateKey::Matches.as_ref(), "matches");
        assert_eq!(PredicateKey::Size.as_ref(), "size");
        assert_eq!(PredicateKey::Modified.as_ref(), "modified");
        assert_eq!(PredicateKey::In.as_ref(), "in");
        assert_eq!(PredicateKey::Def.as_ref(), "def");
        assert_eq!(PredicateKey::Func.as_ref(), "func");
        assert_eq!(PredicateKey::Import.as_ref(), "import");
        assert_eq!(PredicateKey::Class.as_ref(), "class");
        assert_eq!(PredicateKey::Struct.as_ref(), "struct");
        assert_eq!(PredicateKey::Enum.as_ref(), "enum");
        assert_eq!(PredicateKey::Interface.as_ref(), "interface");
        assert_eq!(PredicateKey::Trait.as_ref(), "trait");
        assert_eq!(PredicateKey::Type.as_ref(), "type");
        assert_eq!(PredicateKey::Impl.as_ref(), "impl");
        assert_eq!(PredicateKey::Macro.as_ref(), "macro");
        assert_eq!(PredicateKey::Comment.as_ref(), "comment");
        assert_eq!(PredicateKey::Str.as_ref(), "str");
        assert_eq!(PredicateKey::Call.as_ref(), "call");
        assert_eq!(PredicateKey::Component.as_ref(), "component");
        assert_eq!(PredicateKey::Element.as_ref(), "element");
        assert_eq!(PredicateKey::Hook.as_ref(), "hook");
        assert_eq!(PredicateKey::CustomHook.as_ref(), "customhook");
        assert_eq!(PredicateKey::Prop.as_ref(), "prop");
        assert_eq!(PredicateKey::Other("custom".to_string()).as_ref(), "custom");
    }

    #[test]
    fn test_parse_deeply_nested_expression() {
        // Test deeply nested parentheses
        let ast = parse_query("((ext:rs))").unwrap();
        assert_eq!(ast, *predicate(PredicateKey::Ext, "rs"));
    }

    #[test]
    fn test_parse_multiple_negations() {
        // Test double negation with parentheses
        let ast = parse_query("!(!ext:rs)").unwrap();
        assert_eq!(
            ast,
            AstNode::Not(Box::new(AstNode::Not(predicate(PredicateKey::Ext, "rs"))))
        );
    }

    #[test]
    fn test_parse_complex_nested_with_negation() {
        // Complex query with nested groups and negations
        let ast = parse_query("!(ext:rs | ext:py) & func:main").unwrap();
        let inner_or = AstNode::LogicalOp(
            LogicalOperator::Or,
            predicate(PredicateKey::Ext, "rs"),
            predicate(PredicateKey::Ext, "py"),
        );
        let expected = AstNode::LogicalOp(
            LogicalOperator::And,
            Box::new(AstNode::Not(Box::new(inner_or))),
            predicate(PredicateKey::Func, "main"),
        );
        assert_eq!(ast, expected);
    }

    #[test]
    fn test_error_on_consecutive_predicates() {
        // Missing operator between predicates
        let result = parse_query("ext:rs name:foo");
        assert!(result.is_err());
    }

    #[test]
    fn test_error_on_missing_closing_paren() {
        let result = parse_query("(ext:rs | name:foo");
        assert!(result.is_err());
    }

    #[test]
    fn test_error_on_empty_parentheses() {
        let result = parse_query("()");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_value_with_colon() {
        // Value containing a colon
        let ast = parse_query("contains:\"key:value\"").unwrap();
        assert_eq!(ast, *predicate(PredicateKey::Contains, "key:value"));
    }

    #[test]
    fn test_parse_value_with_operators() {
        // Value containing operator characters
        let ast = parse_query("contains:\"a & b | c\"").unwrap();
        assert_eq!(ast, *predicate(PredicateKey::Contains, "a & b | c"));
    }

    fn nested(depth: usize) -> String {
        format!("{}ext:rs{}", "(".repeat(depth), ")".repeat(depth))
    }

    fn chain(predicates: usize) -> String {
        vec!["ext:rs"; predicates].join(" & ")
    }

    #[test]
    fn test_nesting_bound_accepts_limit_and_rejects_next_level() {
        let accepted = parse_query(&nested(MAX_QUERY_NESTING));
        assert!(
            accepted.is_ok(),
            "depth {MAX_QUERY_NESTING} must parse: {accepted:?}"
        );
        let rejected = parse_query(&nested(MAX_QUERY_NESTING + 1))
            .expect_err("depth beyond the limit must be rejected");
        assert!(
            rejected.to_string().starts_with("invalid query syntax"),
            "unexpected error: {rejected}"
        );
    }

    #[test]
    fn test_deep_nesting_is_rejected_without_stack_overflow() {
        // Previously ~1,000 levels (fewer on worker threads) aborted the process with a stack overflow.
        let rejected = parse_query(&nested(10_000)).expect_err("deep nesting must be rejected");
        assert!(
            rejected.to_string().contains("nest deeper"),
            "unexpected error: {rejected}"
        );
    }

    #[test]
    fn test_predicate_bound_accepts_limit_and_rejects_next() {
        let accepted = parse_query(&chain(MAX_QUERY_PREDICATES));
        assert!(
            accepted.is_ok(),
            "{MAX_QUERY_PREDICATES} predicates must parse: {accepted:?}"
        );
        let rejected = parse_query(&chain(MAX_QUERY_PREDICATES + 1))
            .expect_err("too many predicates must be rejected");
        assert!(
            rejected.to_string().starts_with("invalid query syntax")
                && rejected.to_string().contains("predicates"),
            "unexpected error: {rejected}"
        );
    }

    /// Regression for a `rql_parse` fuzz finding: a query under the byte limit whose
    /// canonical form is over it (aliases such as `c:` expand to `contains:`, and values
    /// gain quotes) normalized to a query that no longer parsed.
    #[test]
    fn normalization_never_returns_a_query_that_does_not_parse() {
        let predicate = format!("c:{}", "a".repeat(58));
        let query = vec![predicate; MAX_QUERY_PREDICATES].join(" & ");
        assert!(query.len() <= MAX_QUERY_BYTES, "fixture must parse");
        assert!(parse_query(&query).is_ok(), "fixture must parse");
        match normalize_query(&query) {
            Ok(normalized) => {
                let reparsed = parse_query(&normalized);
                assert!(
                    reparsed.is_ok(),
                    "normalized query must parse: {reparsed:?}"
                );
            },
            Err(error) => assert!(
                error
                    .to_string()
                    .starts_with("invalid query syntax: normalized query is"),
                "unexpected error: {error}"
            ),
        }
    }

    #[test]
    fn test_length_bound_accepts_limit_and_rejects_next_byte() {
        let prefix = "contains:";
        let at_limit = format!("{prefix}{}", "a".repeat(MAX_QUERY_BYTES - prefix.len()));
        assert_eq!(
            at_limit.len(),
            MAX_QUERY_BYTES,
            "fixture must be exactly at the limit"
        );
        let accepted = parse_query(&at_limit);
        assert!(
            accepted.is_ok(),
            "query at the byte limit must parse: {accepted:?}"
        );
        let over_limit = format!("{at_limit}a");
        let rejected = parse_query(&over_limit).expect_err("oversized query must be rejected");
        assert!(
            rejected.to_string().starts_with("invalid query syntax")
                && rejected.to_string().contains("bytes"),
            "unexpected error: {rejected}"
        );
    }

    #[test]
    fn normalized_quoted_values_round_trip() {
        // Regression for a `rql_parse` fuzz finding: an escaped quote at the end of a
        // quoted value used to consume the closing quote, so normalization did not
        // round-trip.
        for query in [
            r#"name:"a|\"\"""#,
            r#"path:"C:\\dir\\""#,
            r#"e:r|""#,
            r#"name:"'abc""#,
        ] {
            let normalized = normalize_query(query).expect("query should parse");
            let reparsed = normalize_query(&normalized).expect("normalized form should parse");
            assert_eq!(
                normalized, reparsed,
                "normalization must be idempotent for {query:?}"
            );
        }
    }

    /// Regression for a `rql_parse` fuzz finding: consecutive operators used to reach a
    /// Pratt-parser panic (caught by `catch_unwind`, but printed to stderr and fatal
    /// under `panic = "abort"`). They must be rejected before Pratt parsing.
    #[test]
    fn consecutive_operators_are_rejected_without_panicking() {
        for query in [
            "!(ext:md) & &1z:skb",
            "ext:rs & & ext:md",
            "ext:rs | & ext:md",
        ] {
            let rejected = parse_query(query).expect_err("consecutive operators must fail");
            assert!(
                rejected.to_string().starts_with("invalid query syntax"),
                "unexpected error for {query:?}: {rejected}"
            );
        }
    }

    /// Mutation-pilot findings (TEST-5): pin canonical output and quoting rules, which
    /// the idempotence test alone cannot distinguish from an empty result.
    #[test]
    fn normalize_query_produces_canonical_quoting() {
        let cases = [
            ("ext:rs", "ext:rs"),
            (r#"name:"a b""#, r#"name:"a b""#),
            (r#"contains:"x&y""#, r#"contains:"x&y""#),
            (r#"contains:"x|y""#, r#"contains:"x|y""#),
            (r#"contains:"f(x""#, r#"contains:"f(x""#),
            (r#"contains:"x)""#, r#"contains:"x)""#),
            (r#"name:"plain""#, "name:plain"),
        ];
        for (query, expected) in cases {
            assert_eq!(
                normalize_query(query).expect("query should parse"),
                expected,
                "canonical form of {query:?}"
            );
        }
    }

    #[test]
    fn sequential_groups_at_shallow_depth_are_within_the_nesting_bound() {
        let groups = vec!["(ext:rs)"; MAX_QUERY_NESTING + 1].join(" | ");
        assert!(
            check_query_bounds(&groups).is_ok(),
            "closing parentheses must reduce depth; {} sibling groups are depth 1",
            MAX_QUERY_NESTING + 1
        );
    }

    /// Run `parse_query` on a thread with a production-sized (2 MiB) worker stack, so
    /// a recursion regression fails the test instead of passing on the larger main stack.
    fn parse_on_worker_stack(query: String) -> Result<AstNode, String> {
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || parse_query(&query).map_err(|err| format!("{err:#}")))
            .map_err(|err| format!("spawn parser thread: {err}"))?
            .join()
            .map_err(|panic| format!("parser thread panicked: {panic:?}"))?
    }

    fn quoted_paren_bypass() -> String {
        let unit = format!("{}contains:\"{}\" & ", "(".repeat(60), ")".repeat(60));
        unit.repeat(40)
    }

    /// Audit finding: `)` inside a quoted value used to lower the counted depth, so 40 x 60
    /// real levels passed the 64-level bound and overflowed the stack.
    #[test]
    fn quoted_parentheses_do_not_bypass_the_nesting_bound() {
        let err = parse_on_worker_stack(quoted_paren_bypass())
            .expect_err("real depth 2400 must be rejected");
        assert!(err.contains("nest deeper"), "unexpected error: {err}");
    }

    #[test]
    fn parentheses_inside_quoted_values_do_not_count_toward_depth() {
        let query = format!(
            "contains:\"{}\" & ext:rs",
            "(".repeat(MAX_QUERY_NESTING * 2)
        );
        assert!(check_query_bounds(&query).is_ok());
        let escaped = format!(
            r#"contains:"\"{}" & ext:rs"#,
            "(".repeat(MAX_QUERY_NESTING * 2)
        );
        assert!(check_query_bounds(&escaped).is_ok());
        let single = format!("name:'{}'", "(".repeat(MAX_QUERY_NESTING * 2));
        assert!(check_query_bounds(&single).is_ok());
    }

    #[test]
    fn unterminated_quote_falls_back_to_counting_like_the_grammar() {
        // The grammar parses `contains:"x` as an unquoted value that stops at `(`, so the
        // following parentheses are real groups.
        let query = format!("contains:\"x {}ext:rs{}", "(".repeat(100), ")".repeat(100));
        assert!(check_query_bounds(&query).is_err());
    }

    #[test]
    fn inputs_at_every_bound_parse_on_a_worker_stack() {
        assert!(parse_on_worker_stack(nested(MAX_QUERY_NESTING)).is_ok());
        assert!(parse_on_worker_stack(chain(MAX_QUERY_PREDICATES)).is_ok());
        let or_chain = vec!["ext:rs"; MAX_QUERY_PREDICATES].join(" | ");
        assert!(parse_on_worker_stack(or_chain).is_ok());
        let not_chain = format!("{}ext:rs", "!".repeat(MAX_QUERY_BYTES - 16));
        // `term` allows one NOT, so a long `!` run is a syntax error, not deep recursion.
        assert!(parse_on_worker_stack(not_chain).is_err());
        let deep_groups = (0..16)
            .map(|_| nested(MAX_QUERY_NESTING))
            .collect::<Vec<_>>()
            .join(" & ");
        assert!(parse_on_worker_stack(deep_groups).is_ok());
    }

    /// Audit finding: `notes:foo` parsed as `NOT es:foo` because the `not` keyword had
    /// no word boundary.
    #[test]
    fn keyword_operators_require_a_word_boundary() {
        assert_eq!(
            parse_query("notes:foo").unwrap(),
            AstNode::Predicate(PredicateKey::Other("notes".to_string()), "foo".to_string()),
            "`notes` is the whole key, not `not` + `es`"
        );
        assert_eq!(normalize_query("not ext:rs").unwrap(), "!ext:rs");
        assert_eq!(normalize_query("NOT(ext:rs)").unwrap(), "!ext:rs");
        assert_eq!(
            normalize_query("ext:rs and ext:py").unwrap(),
            "ext:rs & ext:py"
        );
        assert_eq!(
            normalize_query("ext:rs OR(ext:py)").unwrap(),
            "ext:rs | ext:py"
        );
        assert_eq!(
            normalize_query("ext:rs & name:notes").unwrap(),
            "ext:rs & name:notes"
        );
        assert!(parse_query("ext:rs andext:py").is_err());
    }
}
