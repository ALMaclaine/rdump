//! Definition outlines: the signatures of a file's definitions, without their bodies.
//!
//! An outline reuses the semantic machinery: the file's language profile is selected the
//! same way (override, SQL dialect, extension, shebang), its parse goes through the parse
//! gate and stops at the semantic deadline or on cancellation, and the definitions are
//! found with the profile's own definition queries (`def`, `func`, `class`, `struct`,
//! ...). Each query marks a definition's *name* with `@match`; the definition is the
//! name's parent node, and its signature is that node's text up to its body.

use super::{CodeAwareSettings, execution, profiles, selection};
use crate::content::LoadedContent;
use crate::evaluator::FileContext;
use crate::parser::PredicateKey;
use crate::{Match, SearchDiagnostic, SemanticSkipReason};
use anyhow::Result;
use rdump_contracts::OutlineEntry;
use std::collections::{BTreeMap, HashMap};
use std::ops::{ControlFlow, Range};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tree_sitter::{Node, QueryCursor, QueryCursorOptions, StreamingIterator};

/// Longest signature kept, in bytes; longer ones are cut at a character boundary.
pub(crate) const MAX_SIGNATURE_BYTES: usize = 512;

/// Longest definition name kept, in bytes.
const MAX_NAME_BYTES: usize = 256;

/// Definition predicates in order of preference: when several queries find the same
/// definition, the first key listed here names its kind (`def` is the generic fallback).
const DEFINITION_KEYS: [PredicateKey; 14] = [
    PredicateKey::Func,
    PredicateKey::Class,
    PredicateKey::Struct,
    PredicateKey::Enum,
    PredicateKey::Interface,
    PredicateKey::Trait,
    PredicateKey::Protocol,
    PredicateKey::Object,
    PredicateKey::Type,
    PredicateKey::Impl,
    PredicateKey::Module,
    PredicateKey::Macro,
    PredicateKey::Component,
    PredicateKey::Def,
];

/// How an outline is computed.
#[derive(Debug, Clone, Default)]
pub(crate) struct OutlineSettings {
    /// Profile selection, budgets and cancellation, shared with semantic predicates.
    pub(crate) code_aware: CodeAwareSettings,
    /// List every definition, not only those containing a match.
    pub(crate) all: bool,
    /// Stop after this many definitions (the item is then truncated).
    pub(crate) max_definitions: Option<usize>,
}

impl OutlineSettings {
    /// Settings for `options`'s language, SQL and semantic-budget choices, with no
    /// search clock or cancellation (callers that have them set them afterwards).
    pub(crate) fn from_options(options: &crate::SearchOptions, all: bool) -> Self {
        Self {
            code_aware: CodeAwareSettings::from_options(options),
            all,
            max_definitions: None,
        }
    }
}

/// A file's outline and why it may be incomplete.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FileOutline {
    /// Definitions in source order.
    pub(crate) definitions: Vec<OutlineEntry>,
    /// Whether definitions were dropped by `max_definitions` or the time budget.
    pub(crate) truncated: bool,
    /// Why the outline could not be computed (or stopped early), if it could not.
    pub(crate) skip_reasons: Vec<SemanticSkipReason>,
    /// Diagnostics recorded while selecting the profile or parsing.
    pub(crate) diagnostics: Vec<SearchDiagnostic>,
}

impl FileOutline {
    /// Whether the outline is incomplete: definitions dropped or a signature shortened.
    pub(crate) fn is_truncated(&self) -> bool {
        self.truncated
            || self
                .definitions
                .iter()
                .any(|definition| definition.signature_truncated)
    }

    /// Tokens of the signatures an outline renders, under `tokens`.
    pub(crate) fn tokens_estimate(&self, tokens: crate::tokens::TokenCounter) -> usize {
        self.definitions
            .iter()
            .map(|definition| tokens.count(&definition.signature))
            .sum()
    }
}

/// The file whose outline is computed: its paths and already-loaded content.
pub(crate) struct OutlineSource<'a> {
    /// Path shown to users.
    pub(crate) display_path: PathBuf,
    /// Backend-resolved path (its extension selects the language).
    pub(crate) resolved_path: PathBuf,
    /// Backend the content came from (used only for shebang detection on a cached read).
    pub(crate) backend: Arc<dyn crate::backend::SearchBackend>,
    /// The file's content and its load state.
    pub(crate) content: LoadedContent,
    /// The result's matches; definitions containing one are listed by default.
    pub(crate) matches: &'a [Match],
}

/// Computes the outline of `source`.
///
/// # Errors
///
/// Returns an error when a strict semantic mode rejects the file's parse (as a semantic
/// predicate would), or when a definition query fails to compile.
pub(crate) fn outline_file(
    source: OutlineSource<'_>,
    settings: &OutlineSettings,
) -> Result<FileOutline> {
    let OutlineSource {
        display_path,
        resolved_path,
        backend,
        content,
        matches,
    } = source;
    let extension = resolved_path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_lowercase();
    let mut context =
        FileContext::with_loaded_content(display_path, resolved_path, backend, content);
    let code_aware = &settings.code_aware;

    if !context.content_state()?.is_loaded() {
        return Ok(skipped(
            &mut context,
            SemanticSkipReason::ContentUnavailable,
            "its content was withheld",
        ));
    }
    let Some((profile_key, profile)) =
        selection::select_language_profile(code_aware, &extension, &mut context)?
    else {
        return Ok(skipped(
            &mut context,
            SemanticSkipReason::UnsupportedLanguage,
            "no supported language profile matched",
        ));
    };
    if profiles::outline_support_for_language(profile.name) == profiles::OutlineSupport::Unsupported
    {
        return Ok(skipped(
            &mut context,
            SemanticSkipReason::UnsupportedLanguage,
            "its language profile cannot tell definitions from their bodies",
        ));
    }
    let mut outline = FileOutline::default();
    let Some(plan) =
        execution::resolve_execution_plan(&mut context, profile_key, profile, code_aware)?
    else {
        // The parse stopped at its deadline, was cancelled, or failed (recorded as a skip).
        outline.truncated = true;
        return Ok(finish(outline, &mut context));
    };

    let file_text = context.get_content_arc()?;
    let (found, stopped) = collect_definitions(&plan, file_text.as_bytes(), code_aware)?;
    if stopped && !code_aware.is_cancelled() {
        context.push_semantic_skip(
            SemanticSkipReason::BudgetExhausted,
            format!(
                "outline of {} stopped at its time budget",
                context.display_path.display()
            ),
        );
    }
    outline.truncated = stopped;
    select_definitions(found, matches, settings, &mut outline);
    Ok(finish(outline, &mut context))
}

/// Definitions found in a file, keyed by the definition node's byte span, each with the
/// [`DEFINITION_KEYS`] rank of the query that named it.
type FoundDefinitions = BTreeMap<(usize, usize), (usize, OutlineEntry)>;

/// An empty outline for a file that was not outlined, recording `reason`.
fn skipped(context: &mut FileContext, reason: SemanticSkipReason, why: &str) -> FileOutline {
    let message = format!(
        "no outline for {} because {why}",
        context.display_path.display()
    );
    context.push_semantic_skip(reason, message);
    finish(FileOutline::default(), context)
}

/// Runs every definition query of `plan`'s profile over its tree. Several queries can
/// find the same definition (a Rust struct is both `struct` and `def`); the most
/// specific key names it. Returns the definitions and whether the semantic deadline or
/// cancellation stopped the queries early.
///
/// # Errors
///
/// Returns an error when a definition query fails to compile.
fn collect_definitions(
    plan: &execution::ExecutionPlan,
    source: &[u8],
    code_aware: &CodeAwareSettings,
) -> Result<(FoundDefinitions, bool)> {
    let deadline = code_aware.semantic_deadline();
    let stop =
        || deadline.is_some_and(|deadline| Instant::now() >= deadline) || code_aware.is_cancelled();
    let mut found = FoundDefinitions::new();
    let mut names = Vec::new();
    for (rank, key) in DEFINITION_KEYS.iter().enumerate() {
        // `def:` is usually the union of the queries above; running it again only adds work.
        if *key == PredicateKey::Def && plan.profile.def_is_union {
            continue;
        }
        if stop() {
            break;
        }
        let Some(query_text) = plan
            .profile
            .queries
            .get(key)
            .filter(|query| !query.is_empty())
        else {
            continue;
        };
        let query = super::cache::compiled_query(&plan.profile_key, plan.profile, key, query_text)?;
        let Some(match_index) = query.capture_index_for_name("match") else {
            continue;
        };
        let mut cursor = QueryCursor::new();
        let mut progress = |_state: &tree_sitter::QueryCursorState| {
            if stop() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        let mut query_matches = cursor.matches_with_options(
            &query,
            plan.tree.root_node(),
            source,
            QueryCursorOptions::new().progress_callback(&mut progress),
        );
        while let Some(matched) = query_matches.next() {
            names.extend(
                matched
                    .captures()
                    .iter()
                    .filter(|capture| capture.index == match_index)
                    .map(|capture| (rank, key, capture.node)),
            );
        }
    }
    let definitions = definition_nodes(plan.tree.root_node(), &names, &stop);
    for (&(rank, key, name), definition) in names.iter().zip(definitions) {
        let Some(definition) = definition else {
            continue;
        };
        let span = (definition.start_byte(), definition.end_byte());
        if found
            .get(&span)
            .is_none_or(|(existing, _)| *existing > rank)
        {
            let entry = outline_entry(key, name, definition, source);
            let _replaced = found.insert(span, (rank, entry));
        }
    }
    Ok((found, stop()))
}

/// A captured definition name: its [`DEFINITION_KEYS`] rank, key and node.
type CapturedName<'t, 'k> = (usize, &'k PredicateKey, Node<'t>);

/// The definition node of each captured name in `names` (`None` once `stop` fires).
///
/// One walk from `root` keeps the path of ancestors, so climbing from a name to its
/// definition costs nothing per level: `Node::parent` costs the node's depth, which made
/// outlining deeply nested definitions quadratic. Subtrees holding no captured name are
/// not entered.
fn definition_nodes<'t>(
    root: Node<'t>,
    names: &[CapturedName<'t, '_>],
    stop: &impl Fn() -> bool,
) -> Vec<Option<Node<'t>>> {
    let mut definitions = vec![None; names.len()];
    if names.is_empty() {
        return definitions;
    }
    let mut by_id: HashMap<usize, Vec<usize>> = HashMap::new();
    for (index, (_, _, name)) in names.iter().enumerate() {
        by_id.entry(name.id()).or_default().push(index);
    }
    let mut starts: Vec<usize> = names.iter().map(|(_, _, name)| name.start_byte()).collect();
    starts.sort_unstable();
    // Whether a captured name starts inside `node` (a zero-width node is always entered).
    let holds_a_name = |node: Node<'_>| {
        let first = starts.partition_point(|start| *start < node.start_byte());
        node.start_byte() == node.end_byte()
            || starts
                .get(first)
                .is_some_and(|start| *start < node.end_byte())
    };
    let mut lineage = vec![root];
    let mut cursor = root.walk();
    let mut visited = 0usize;
    loop {
        let node = cursor.node();
        visited += 1;
        if visited.is_multiple_of(STOP_CHECK_INTERVAL) && stop() {
            return definitions;
        }
        if let Some(indices) = by_id.get(&node.id()) {
            let definition = definition_node(&lineage);
            for index in indices {
                if let Some(slot) = definitions.get_mut(*index) {
                    *slot = Some(definition);
                }
            }
        }
        if holds_a_name(node) && cursor.goto_first_child() {
            lineage.push(cursor.node());
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                if let Some(last) = lineage.last_mut() {
                    *last = cursor.node();
                }
                break;
            }
            if !cursor.goto_parent() {
                return definitions;
            }
            let _ = lineage.pop();
        }
    }
}

/// How many nodes [`definition_nodes`] visits between checks of the deadline.
const STOP_CHECK_INTERVAL: usize = 4096;

/// Moves the definitions `settings` asks for from `found` into `outline`, in source
/// order: those containing one of `matches` (all of them when there are no matches or
/// `settings.all`), at most `settings.max_definitions`.
fn select_definitions(
    found: FoundDefinitions,
    matches: &[Match],
    settings: &OutlineSettings,
    outline: &mut FileOutline,
) {
    let match_ranges: Vec<Range<usize>> = matches
        .iter()
        .map(|matched| matched.byte_range.clone())
        .collect();
    let list_all = settings.all || match_ranges.is_empty();
    let contains_a_match = |start: usize, end: usize| {
        match_ranges
            .iter()
            .any(|range| start <= range.start && range.end <= end)
    };
    for ((start, end), (_, entry)) in found {
        if !list_all && !contains_a_match(start, end) {
            continue;
        }
        if settings
            .max_definitions
            .is_some_and(|max| outline.definitions.len() >= max)
        {
            outline.truncated = true;
            break;
        }
        outline.definitions.push(entry);
    }
}

/// Computes the outline of a materialized `result` from its loaded content.
///
/// # Errors
///
/// Same as [`outline_file`].
pub(crate) fn outline_result(
    result: &crate::SearchResult,
    backend: Arc<dyn crate::backend::SearchBackend>,
    settings: &OutlineSettings,
) -> Result<FileOutline> {
    outline_file(
        OutlineSource {
            display_path: result.path.clone(),
            resolved_path: result.file_identity().resolved_path.clone(),
            backend,
            content: LoadedContent {
                content: Arc::from(result.content.as_str()),
                state: result.content_state,
                diagnostics: Vec::new(),
            },
            matches: &result.matches,
        },
        settings,
    )
}

/// Moves the context's skip reasons and diagnostics into `outline`.
fn finish(mut outline: FileOutline, context: &mut FileContext) -> FileOutline {
    outline.skip_reasons = context.take_semantic_skip_reasons();
    outline.diagnostics = context.take_diagnostics();
    outline
}

/// The definition a captured name belongs to.
///
/// Starts at the name's parent, climbs out of declarators (C's `function_declarator`,
/// JavaScript's `variable_declarator`) to the node that holds them, then out of wrappers
/// whose only named child is the definition (OCaml's `type_definition`, Go's
/// `type_declaration`, `export_statement`), so the signature keeps its leading keyword.
/// It never climbs into a body, a block, or the file's root node.
fn definition_node<'t>(lineage: &[Node<'t>]) -> Node<'t> {
    // `lineage` runs from the root to the captured name: the node before each is its
    // parent, and index 0 is the root.
    let at = |index: usize| lineage.get(index).copied();
    let kind_at = |index: usize| at(index).map(|node| node.kind()).unwrap_or_default();
    let name_at = lineage.len().saturating_sub(1);
    if let Some(call) = elixir_defining_call(lineage, name_at) {
        return call;
    }
    let mut index = name_at.saturating_sub(1);
    let can_climb_to =
        |parent: usize| parent > 0 && at(parent).is_some_and(|parent| !is_body_kind(parent.kind()));
    // A function assigned to a property (`exports.f = function () {}`) is named by the
    // member expression on the assignment's left; the definition is the assignment.
    if kind_at(index) == "member_expression"
        && let Some(parent) = index.checked_sub(1)
        && let Some(assignment) = at(parent)
        && assignment.kind() == "assignment_expression"
        && assignment.child_by_field_name("left") == at(index)
    {
        index = parent;
    }
    let wraps_name = |wrapper_at: usize| {
        let kind = kind_at(wrapper_at);
        NAME_WRAPPERS.contains(&kind)
            // Python `type Alias = int` names the alias in a `type` node.
            || (kind == "type"
                && wrapper_at
                    .checked_sub(1)
                    .is_some_and(|parent| kind_at(parent) == "type_alias_statement"))
    };
    while wraps_name(index) {
        match index.checked_sub(1) {
            Some(parent) if can_climb_to(parent) => index = parent,
            _ => break,
        }
    }
    while kind_at(index).contains("declarator") {
        match index.checked_sub(1) {
            Some(parent) if can_climb_to(parent) => index = parent,
            _ => break,
        }
    }
    // OCaml's `sig … end` and `struct … end` hold a module's members: a one-member
    // signature is not a wrapper of its `val`. (Haskell's `signature` is a definition
    // itself and never has a single named child.)
    while let Some(parent) = index.checked_sub(1) {
        // An object literal with one property is not a wrapper around that property.
        if !can_climb_to(parent)
            || at(parent).is_none_or(|parent| parent.named_child_count() != 1)
            || matches!(kind_at(parent), "signature" | "structure" | "object")
        {
            break;
        }
        index = parent;
    }
    at(index)
        .or_else(|| lineage.last().copied())
        .unwrap_or_else(|| unreachable!("a lineage holds at least the root"))
}

/// Node kinds that only wrap a definition's name, so the definition is their parent: an
/// operator in parentheses (OCaml `( >>= )`, Haskell `(<>)`) or backticks (Haskell
/// `` `op` ``), one of several names (Scala `val a, b`), a qualified type name (OCaml
/// `type _ Effect.t += …`), a SQL object name (`CREATE TABLE s.t`).
const NAME_WRAPPERS: [&str; 6] = [
    "parenthesized_operator",
    "prefix_id",
    "infix_id",
    "identifiers",
    "type_constructor_path",
    // SQL: the created object's (possibly schema-qualified) name in `CREATE TABLE s.t`.
    "object_reference",
];

/// The Elixir macro call (`def`, `defmodule`, …) whose first argument holds `name`.
///
/// An Elixir definition head (`name(args)`, `name(args) when guard`, a bare `name`, or a
/// module alias) is an argument of the defining macro call, so the definition, keyword
/// included, is that call. Only tree-sitter-elixir has `call` nodes with a `target` field.
fn elixir_defining_call<'t>(lineage: &[Node<'t>], name_at: usize) -> Option<Node<'t>> {
    let mut index = name_at;
    for _ in 0..3 {
        let parent = index.checked_sub(1)?;
        if lineage.get(parent)?.kind() == "arguments" {
            let call = *lineage.get(parent.checked_sub(1)?)?;
            return (call.kind() == "call" && call.child_by_field_name("target").is_some())
                .then_some(call);
        }
        index = parent;
    }
    None
}

/// Builds the outline entry for `definition`, named by `name`.
fn outline_entry(
    key: &PredicateKey,
    name: Node<'_>,
    definition: Node<'_>,
    source: &[u8],
) -> OutlineEntry {
    let text = |range: Range<usize>| {
        String::from_utf8_lossy(source.get(range).unwrap_or_default()).into_owned()
    };
    let start = definition.start_byte();
    // Up to the body, or the first line of a definition without one (`def empty; end`).
    let end = match body_start(definition) {
        Some(body) if body > start => body,
        _ => {
            let rest = source.get(start..definition.end_byte()).unwrap_or_default();
            start
                + rest
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .unwrap_or(rest.len())
        },
    };
    let raw_signature = without_comments(definition, start..end)
        .into_iter()
        .map(&text)
        .collect::<Vec<_>>()
        .join(" ");
    let (signature, signature_truncated) = cap_bytes(
        trim_signature(&collapse_whitespace(&raw_signature)),
        MAX_SIGNATURE_BYTES,
    );
    let (name, _) = cap_bytes(
        collapse_whitespace(&text(name.start_byte()..name.end_byte())),
        MAX_NAME_BYTES,
    );
    OutlineEntry {
        kind: key.as_ref().to_string(),
        name,
        start_line: definition.start_position().row + 1,
        end_line: last_line(definition),
        signature,
        signature_truncated,
    }
}

/// The 1-indexed last line of `node`. A node that ends with its line break (C's
/// `#define M 1\n`) ends at column 0 of the next line, which holds none of it.
fn last_line(node: Node<'_>) -> usize {
    let (start, end) = (node.start_position(), node.end_position());
    if end.column == 0 && end.row > start.row {
        end.row
    } else {
        end.row + 1
    }
}

/// The parts of `range` (a signature) outside the comments in it. Comments between a
/// header and its body (`def f(x):  # why`, Ruby/Lua doc comments, a comment between C#
/// attributes) are extras the grammar puts before the body node, not part of the signature.
fn without_comments(definition: Node<'_>, range: Range<usize>) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut from = range.start;
    let mut pending = vec![definition];
    let mut comments = Vec::new();
    while let Some(node) = pending.pop() {
        if node.end_byte() <= range.start || node.start_byte() >= range.end {
            continue;
        }
        if node.is_extra() && node.kind().contains("comment") {
            comments.push(node.start_byte()..node.end_byte());
            continue;
        }
        let mut cursor = node.walk();
        pending.extend(node.children(&mut cursor));
    }
    comments.sort_by_key(|comment| comment.start);
    for comment in comments {
        if comment.start > from {
            parts.push(from..comment.start.min(range.end));
        }
        from = from.max(comment.end);
    }
    if from < range.end {
        parts.push(from..range.end);
    }
    parts
}

/// How many levels below a definition its body is looked for (Go's
/// `type_declaration > type_spec > struct_type > field_declaration_list` is three).
const MAX_BODY_DEPTH: usize = 3;

/// Where `node`'s body starts: the shallowest `body` field or body-like child within
/// [`MAX_BODY_DEPTH`] levels (breadth-first, so a function's own body wins over a lambda
/// in a parameter default).
fn body_start(node: Node<'_>) -> Option<usize> {
    let mut level = vec![node];
    for _ in 0..MAX_BODY_DEPTH {
        if let Some(body) = level.iter().copied().find_map(direct_body) {
            return Some(body.start_byte());
        }
        level = level
            .iter()
            .flat_map(|parent| {
                let mut cursor = parent.walk();
                parent.named_children(&mut cursor).collect::<Vec<_>>()
            })
            .collect();
    }
    None
}

/// `node`'s `body` field, or its first named child whose kind is a body or block.
fn direct_body(node: Node<'_>) -> Option<Node<'_>> {
    if let Some(body) = node.child_by_field_name("body") {
        // Since tree-sitter-ocaml 0.26 a type abbreviation's right-hand side (`type t = int`)
        // is its `body` too; it is the definition, so only constructors and fields are cut.
        if node.kind() == "type_binding"
            && !matches!(body.kind(), "variant_declaration" | "record_declaration")
        {
            return None;
        }
        return Some(body);
    }
    let mut cursor = node.walk();
    if let Some(body) = node
        .named_children(&mut cursor)
        .find(|child| is_body_kind(child.kind()))
    {
        return Some(body);
    }
    // Zig containers (`struct { … }`) have no body node: the body opens at their `{`.
    if ZIG_CONTAINERS.contains(&node.kind()) {
        let mut token_cursor = node.walk();
        return node
            .children(&mut token_cursor)
            .find(|child| child.kind() == "{");
    }
    None
}

/// Zig container kinds whose fields follow their `{` directly. Other grammars with these
/// kinds (C#, Java, PHP, TypeScript enums) have a body child, found first.
const ZIG_CONTAINERS: [&str; 5] = [
    "struct_declaration",
    "enum_declaration",
    "union_declaration",
    "opaque_declaration",
    "error_set_declaration",
];

/// Whether a node kind is a definition body in the supported grammars.
///
/// Haskell's `match` (`= expr`), constructors and class/instance declaration lists, and
/// Elixir's `keywords` (the `, do: expr` of a one-line definition), are bodies too; those
/// kinds occur only in those grammars.
fn is_body_kind(kind: &str) -> bool {
    kind.contains("body")
        || kind == "block"
        || kind.ends_with("_block")
        || kind.ends_with("declaration_list")
        || kind == "compound_statement"
        || kind == "do_block"
        || matches!(
            kind,
            "match"
                | "class_declarations"
                | "instance_declarations"
                | "data_constructors"
                | "newtype_constructor"
                | "gadt_constructors"
                | "keywords"
                | "column_definitions"
        )
}

/// Replaces each run of whitespace with one space and trims both ends.
fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Drops a trailing opening brace, which belongs to the body, or the comma before an
/// Elixir one-line body (`def name(x), do: x`).
fn trim_signature(signature: &str) -> String {
    let trimmed = signature.trim_end();
    let trimmed = trimmed.strip_suffix('{').unwrap_or(trimmed).trim_end();
    let trimmed = trimmed.strip_suffix(',').unwrap_or(trimmed).trim_end();
    trimmed.to_string()
}

/// `text` cut to at most `max` bytes at a character boundary, and whether it was cut.
fn cap_bytes(text: String, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text.get(..end).unwrap_or_default().to_string(), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ContentState;

    fn source<'a>(path: &str, text: &str, matches: &'a [Match]) -> OutlineSource<'a> {
        OutlineSource {
            display_path: PathBuf::from(path),
            resolved_path: PathBuf::from(path),
            backend: Arc::new(crate::backend::RealFsSearchBackend),
            content: LoadedContent {
                content: Arc::from(text),
                state: ContentState::Loaded,
                diagnostics: Vec::new(),
            },
            matches,
        }
    }

    fn signatures(outline: &FileOutline) -> Vec<&str> {
        outline
            .definitions
            .iter()
            .map(|definition| definition.signature.as_str())
            .collect()
    }

    fn all_definitions() -> OutlineSettings {
        OutlineSettings {
            all: true,
            ..OutlineSettings::default()
        }
    }

    /// Deeply nested definitions: climbing from each name with `Node::parent` (whose cost
    /// is the node's depth) made this quadratic (depth 5000 took 15 s).
    #[test]
    fn deeply_nested_definitions_are_all_outlined() {
        let depth = 5000;
        let text = format!("{}f(1);{}\n", "fn a() {".repeat(depth), "}".repeat(depth));
        let outline =
            outline_file(source("a.rs", &text, &[]), &all_definitions()).expect("outline");
        assert_eq!(outline.definitions.len(), depth);
        assert!(!outline.truncated);
        let last = outline.definitions.last().expect("definitions");
        assert_eq!((last.signature.as_str(), last.start_line), ("fn a()", 1));
    }

    #[test]
    fn python_type_aliases_and_sql_objects_show_their_statement() {
        let outline_of = |path: &str, text: &str| {
            signatures(&outline_file(source(path, text, &[]), &all_definitions()).expect("outline"))
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            outline_of("a.py", "type Alias = int\n"),
            ["type Alias = int"]
        );
        assert_eq!(
            outline_of("a.sql", "CREATE TABLE app.users (id INT);\n"),
            ["CREATE TABLE app.users"]
        );
    }

    #[test]
    fn a_definition_ending_with_its_line_break_ends_on_that_line() {
        let outline = outline_file(
            source(
                "a.c",
                "#define M 1\n#define F(x) (x)\nint f(void) {\n  return 0;\n}\n",
                &[],
            ),
            &all_definitions(),
        )
        .expect("outline");
        let lines: Vec<_> = outline
            .definitions
            .iter()
            .map(|definition| (definition.start_line, definition.end_line))
            .collect();
        assert_eq!(lines, [(1, 1), (2, 2), (3, 5)]);
    }

    #[test]
    fn every_definition_query_compiles_in_every_profile() {
        for entry in profiles::list_canonical_language_profiles() {
            for key in &DEFINITION_KEYS {
                let Some(query) = entry
                    .profile
                    .queries
                    .get(key)
                    .filter(|query| !query.is_empty())
                else {
                    continue;
                };
                let compiled =
                    super::super::cache::compiled_query(entry.id, entry.profile, key, query);
                assert!(
                    compiled.is_ok(),
                    "{} `{}` query does not compile: {:?}",
                    entry.profile.name,
                    key.as_ref(),
                    compiled.err()
                );
            }
        }
    }

    #[test]
    fn an_expired_semantic_budget_stops_the_outline_and_says_so() {
        let settings = OutlineSettings {
            code_aware: CodeAwareSettings {
                semantic_budget_ms: Some(0),
                ..CodeAwareSettings::default()
            },
            all: true,
            max_definitions: None,
        };
        let outline = outline_file(source("a.rs", "fn a() {}\n", &[]), &settings).expect("outline");
        assert!(outline.definitions.is_empty());
        assert!(outline.truncated);
        assert_eq!(outline.skip_reasons, [SemanticSkipReason::BudgetExhausted]);
    }

    #[test]
    fn a_cancelled_search_stops_the_outline_without_counting_a_budget() {
        let token = crate::SearchCancellationToken::new();
        token.cancel();
        let settings = OutlineSettings {
            code_aware: CodeAwareSettings {
                cancellation: Some(token),
                ..CodeAwareSettings::default()
            },
            all: true,
            max_definitions: None,
        };
        let outline = outline_file(source("a.rs", "fn a() {}\n", &[]), &settings).expect("outline");
        assert!(outline.definitions.is_empty());
        assert!(outline.truncated);
        assert!(
            !outline
                .skip_reasons
                .contains(&SemanticSkipReason::BudgetExhausted),
            "{:?}",
            outline.skip_reasons
        );
    }

    #[test]
    fn a_long_signature_is_cut_at_the_byte_limit() {
        let params = (0..200)
            .map(|index| format!("p{index}: u8"))
            .collect::<Vec<_>>()
            .join(", ");
        let text = format!("fn long({params}) {{}}\n");
        let outline =
            outline_file(source("a.rs", &text, &[]), &all_definitions()).expect("outline");
        let definition = outline.definitions.first().expect("one definition");
        assert!(definition.signature.len() <= MAX_SIGNATURE_BYTES);
        assert!(definition.signature_truncated);
        assert!(outline.is_truncated());
    }

    #[test]
    fn withheld_content_has_no_outline() {
        let mut withheld = source("a.rs", "", &[]);
        withheld.content.state = ContentState::Skipped {
            reason: crate::ContentSkipReason::Binary,
        };
        let outline = outline_file(withheld, &OutlineSettings::default()).expect("outline");
        assert!(outline.definitions.is_empty());
        assert_eq!(
            outline.skip_reasons,
            [SemanticSkipReason::ContentUnavailable]
        );
    }

    #[test]
    fn signatures_leave_out_comments_before_the_body() {
        let settings = all_definitions();
        for (path, text, expected) in [
            (
                "a.py",
                "def alpha(x):  # why\n    # more\n    return x\n",
                vec!["def alpha(x):"],
            ),
            (
                "a.rb",
                "module Beta # doc\n  # more doc\n  X = 1\nend\n",
                vec!["module Beta"],
            ),
            ("b.rb", "def empty # :nodoc:\nend\n", vec!["def empty"]),
            (
                "a.lua",
                "local function gamma(a) -- a: thing\n  return a\nend\n",
                vec!["local function gamma(a)"],
            ),
            (
                "a.cs",
                "class D {\n  [Fact] // note\n  [Trait(\"k\")]\n  void Delta() { }\n}\n",
                vec!["class D", "[Fact] [Trait(\"k\")] void Delta()"],
            ),
        ] {
            let outline = outline_file(source(path, text, &[]), &settings).expect("outline");
            assert_eq!(signatures(&outline), expected, "{path}");
        }
    }

    #[test]
    fn signatures_keep_keywords_and_return_types_but_not_bodies() {
        let settings = all_definitions();
        let c_outline = outline_file(
            source("a.c", "static int *alpha(int x) { return 0; }\n", &[]),
            &settings,
        )
        .expect("outline");
        assert_eq!(signatures(&c_outline), ["static int *alpha(int x)"]);

        let go_outline = outline_file(
            source("a.go", "package main\ntype Beta struct { F int }\n", &[]),
            &settings,
        )
        .expect("outline");
        assert_eq!(signatures(&go_outline), ["type Beta struct"]);

        let ocaml_outline =
            outline_file(source("a.ml", "type color = Red | Green\n", &[]), &settings)
                .expect("outline");
        assert_eq!(signatures(&ocaml_outline), ["type color ="]);

        let ocaml_aliases = outline_file(
            source(
                "a.ml",
                "type env = (string * int) list\ntype point = { x : int }\ntype ext = ..\n",
                &[],
            ),
            &settings,
        )
        .expect("outline");
        assert_eq!(
            signatures(&ocaml_aliases),
            [
                "type env = (string * int) list",
                "type point =",
                "type ext = .."
            ]
        );
    }

    #[test]
    fn javascript_property_functions_keep_their_parameters() {
        let source_text =
            "const api = { get: (id) => id };\nexports.handler = function (req) { return req; };\n";
        let outline =
            outline_file(source("a.js", source_text, &[]), &all_definitions()).expect("outline");
        assert_eq!(
            signatures(&outline),
            ["get: (id) =>", "exports.handler = function (req)"]
        );
    }

    /// A name inside a wrapper (an operator in parentheses, one of several names, a
    /// qualified type name) still shows its whole definition, and a one-member OCaml
    /// `sig … end` is not taken for its member.
    #[test]
    fn wrapped_names_show_their_definition_not_the_wrapper() {
        let settings = all_definitions();
        let outline_of = |path: &str, text: &str| {
            signatures(&outline_file(source(path, text, &[]), &settings).expect("outline"))
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            outline_of("a.ml", "let ( >>= ) m f = m\ntype _ Effect.t += Yield\n"),
            ["let ( >>= ) m f =", "type _ Effect.t +="]
        );
        assert_eq!(
            outline_of("a.mli", "module type S = sig\n  val size : int\nend\n"),
            ["module type S =", "val size : int"]
        );
        assert_eq!(
            outline_of("a.hs", "(=:) :: Int -> Int -> Int\n(=:) = (+)\n"),
            ["(=:) :: Int -> Int -> Int", "(=:)"]
        );
        assert_eq!(
            outline_of("a.scala", "object A {\n  val b, c = 1\n}\n"),
            ["object A", "val b, c = 1"]
        );
    }
}
