//! Per-language profiles: grammar, extensions, and tree-sitter queries per predicate.

use crate::parser::PredicateKey;
use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Write as _};
use std::sync::LazyLock;

use super::SqlDialect;

mod bash;
mod c;
mod cpp;
mod csharp;
mod css;
mod elixir;
mod go;
mod haskell;
mod html;
mod java;
mod javascript;
mod lua;
mod ocaml;
mod php;
mod python;
mod react; // Add react module
mod ruby;
mod rust;
mod scala;
mod sql;
mod swift;
mod typescript;
mod zig;

/// Set the tree-sitter query for `key`, replacing any query set earlier for that key.
/// The predicates whose captures are definitions. `def:` is their union in every language
/// except those in [`keeps_own_def`]; `impl` is not listed, because an impl block does not
/// define its type's name.
pub(crate) const DEFINITION_PREDICATES: [PredicateKey; 12] = [
    PredicateKey::Func,
    PredicateKey::Class,
    PredicateKey::Struct,
    PredicateKey::Enum,
    PredicateKey::Interface,
    PredicateKey::Trait,
    PredicateKey::Protocol,
    PredicateKey::Object,
    PredicateKey::Type,
    PredicateKey::Module,
    PredicateKey::Macro,
    PredicateKey::Component,
];

/// Whether the language named `name` keeps its own `def:` query. HTML (`def:` is any tag),
/// CSS (selectors) and SQL (created objects) have no definition predicates to unite.
fn keeps_own_def(name: &str) -> bool {
    matches!(name, "HTML" | "CSS") || name.starts_with("SQL")
}

/// Sets `profile`'s `def:` to the union of its [`DEFINITION_PREDICATES`] queries, so `def:`
/// means "where this name is defined" in every language and a definition predicate added
/// later is part of it automatically. A `def:` query the profile set itself is kept as an
/// extra (OCaml: plain top-level values; Scala: member values and named givens). Each query is a separate top-level pattern, so
/// joining never nests an alternation (a capture on a nested alternation matches only its
/// first branch in tree-sitter 0.26).
fn with_unified_def(mut profile: LanguageProfile) -> LanguageProfile {
    if keeps_own_def(profile.name) {
        return profile;
    }
    let mut parts: Vec<String> = DEFINITION_PREDICATES
        .iter()
        .filter_map(|key| profile.queries.get(key))
        .filter(|query| !query.trim().is_empty())
        .cloned()
        .collect();
    let extra = profile.queries.get(&PredicateKey::Def).cloned();
    profile.def_is_union = extra.is_none() && !parts.is_empty();
    parts.extend(extra);
    let _replaced = profile.queries.insert(PredicateKey::Def, parts.join("\n"));
    profile
}

/// Capture role that removes hits: a node a query captures as `@exclude` is never reported,
/// even when another pattern captures it as `@match` (Zig `str:` drops the string inside a
/// quoted identifier `@"enum"`; a query cannot express "not inside"). Search honours it;
/// the outline runs only definition queries, which must not use it
/// (`definition_queries_do_not_exclude`).
pub(super) const EXCLUDE_CAPTURE: &str = "exclude";

pub(super) fn set_query(
    queries: &mut HashMap<PredicateKey, String>,
    key: PredicateKey,
    query: String,
) {
    let _replaced = queries.insert(key, query);
}

/// Defines the tree-sitter queries and metadata for a specific language.
#[derive(Debug)]
pub struct LanguageProfile {
    /// Human-readable language name (e.g. `Rust`).
    pub name: &'static str,
    /// File extensions (without the dot) this profile handles.
    pub extensions: Vec<&'static str>,
    pub(super) language: tree_sitter::Language,
    /// Tree-sitter query per supported semantic predicate; each marks hits with `@match`.
    pub queries: HashMap<PredicateKey, String>,
    /// Whether `def:` is exactly the union of the definition predicates (set by
    /// [`with_unified_def`]), so the outline need not run it again.
    pub(super) def_is_union: bool,
}

/// One language in the deduplicated catalog, with every registry key that maps to it.
#[derive(Debug, Clone)]
pub struct CanonicalLanguageProfile {
    /// Canonical registry key for the language (e.g. `rs`, `sqlpg`).
    pub id: &'static str,
    /// The shared profile definition.
    pub profile: &'static LanguageProfile,
    /// All registry keys (including `id`) that resolve to this profile, sorted.
    pub aliases: Vec<&'static str>,
}

/// The support tier advertised for a canonical language id.
pub fn support_tier_for_id(id: &str) -> rdump_contracts::LanguageSupportTier {
    match id {
        "html" | "css" | "sql" => rdump_contracts::LanguageSupportTier::Partial,
        "hs" | "ml" | "mli" | "swift" | "scala" => {
            rdump_contracts::LanguageSupportTier::Experimental
        },
        _ => rdump_contracts::LanguageSupportTier::Stable,
    }
}

pub(super) static LANGUAGE_PROFILES: LazyLock<HashMap<&'static str, LanguageProfile>> =
    LazyLock::new(|| {
        HashMap::from([
            ("c", c::create_c_profile()),
            ("cpp", cpp::create_cpp_profile()),
            ("cc", cpp::create_cpp_profile()),
            ("cxx", cpp::create_cpp_profile()),
            ("hpp", cpp::create_cpp_profile()),
            ("hh", cpp::create_cpp_profile()),
            ("hxx", cpp::create_cpp_profile()),
            ("cs", csharp::create_csharp_profile()),
            ("csx", csharp::create_csharp_profile()),
            ("php", php::create_php_profile()),
            ("rb", ruby::create_ruby_profile()),
            ("rake", ruby::create_ruby_profile()),
            ("gemspec", ruby::create_ruby_profile()),
            ("ru", ruby::create_ruby_profile()),
            ("sh", bash::create_bash_profile()),
            ("bash", bash::create_bash_profile()),
            ("css", css::create_css_profile()),
            ("ex", elixir::create_elixir_profile()),
            ("exs", elixir::create_elixir_profile()),
            ("html", html::create_html_profile()),
            ("lua", lua::create_lua_profile()),
            ("ml", ocaml::create_ocaml_profile()),
            ("mli", ocaml::create_ocaml_interface_profile()),
            ("zig", zig::create_zig_profile()),
            ("hs", haskell::create_haskell_profile()),
            ("scala", scala::create_scala_profile()),
            ("sbt", scala::create_scala_profile()),
            ("swift", swift::create_swift_profile()),
            ("rs", rust::create_rust_profile()),
            ("py", python::create_python_profile()),
            ("pyi", python::create_python_profile()),
            ("pyw", python::create_python_profile()),
            ("go", go::create_go_profile()),
            ("java", java::create_java_profile()),
            ("ts", typescript::create_typescript_profile()),
            ("js", javascript::create_javascript_profile()),
            ("jsx", react::create_react_profile()),
            ("tsx", react::create_react_profile()),
            (SqlDialect::Generic.key(), sql::create_generic_profile()),
            (SqlDialect::Postgres.key(), sql::create_postgres_profile()),
            (SqlDialect::Mysql.key(), sql::create_mysql_profile()),
            (SqlDialect::Sqlite.key(), sql::create_sqlite_profile()),
        ])
        .into_iter()
        .map(|(key, profile)| (key, with_unified_def(profile)))
        .collect()
    });

/// Returns a list of all configured language profiles.
pub fn list_language_profiles() -> Vec<&'static LanguageProfile> {
    LANGUAGE_PROFILES.values().collect()
}

/// Returns a deduplicated, stably sorted language catalog with aliases.
pub fn list_canonical_language_profiles() -> Vec<CanonicalLanguageProfile> {
    let mut aliases_by_id: BTreeMap<&'static str, Vec<&'static str>> = BTreeMap::new();

    for (alias, profile) in LANGUAGE_PROFILES.iter() {
        let id = canonical_profile_id(alias, profile);
        aliases_by_id.entry(id).or_default().push(*alias);
    }

    let mut catalog: Vec<_> = aliases_by_id
        .into_iter()
        .filter_map(|(id, mut aliases)| {
            aliases.sort_unstable();
            aliases.dedup();
            let profile = LANGUAGE_PROFILES.get(id)?;
            Some(CanonicalLanguageProfile {
                id,
                profile,
                aliases,
            })
        })
        .collect();

    catalog.sort_by(|left, right| {
        left.profile
            .name
            .cmp(right.profile.name)
            .then(left.id.cmp(right.id))
    });
    catalog
}

/// Find a catalog entry by id, language name, alias, or extension (case-insensitive).
pub fn find_canonical_language_profile(query: &str) -> Option<CanonicalLanguageProfile> {
    let query = query.to_lowercase();
    list_canonical_language_profiles()
        .into_iter()
        .find(|entry| {
            entry.id == query
                || entry.profile.name.to_lowercase() == query
                || entry.aliases.iter().any(|alias| *alias == query)
                || entry.profile.extensions.iter().any(|ext| *ext == query)
        })
}

pub(super) fn get_profile(key: &str) -> Option<&'static LanguageProfile> {
    LANGUAGE_PROFILES.get(key)
}

/// Declared extensions that are not registry keys themselves (`h` for C, `htm`, `phtml`,
/// `pgsql`, ...), mapped to the canonical id of the profile that declares them.
static EXTENSION_IDS: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    let mut ids = HashMap::new();
    for entry in list_canonical_language_profiles() {
        for extension in &entry.profile.extensions {
            if !LANGUAGE_PROFILES.contains_key(extension) {
                let _ = ids.entry(*extension).or_insert(entry.id);
            }
        }
    }
    ids
});

/// The registry key and profile for a lowercase file `extension`: a registry key itself, or
/// an extension a profile declares (so every extension `rdump lang` lists is searchable).
pub(super) fn profile_for_extension(
    extension: &str,
) -> Option<(&'static str, &'static LanguageProfile)> {
    if let Some((key, profile)) = LANGUAGE_PROFILES.get_key_value(extension) {
        return Some((key, profile));
    }
    let id = EXTENSION_IDS.get(extension)?;
    LANGUAGE_PROFILES.get(id).map(|profile| (*id, profile))
}

/// Check profile consistency (alias drift, missing `@match`, capture naming).
///
/// Returns sorted, deduplicated human-readable issues; empty means the profiles are consistent.
pub fn lint_language_profiles() -> Vec<String> {
    let mut issues = Vec::new();

    for entry in list_canonical_language_profiles() {
        for alias in &entry.aliases {
            let Some(alias_profile) = LANGUAGE_PROFILES.get(alias) else {
                issues.push(format!("alias `{alias}` is missing from LANGUAGE_PROFILES"));
                continue;
            };

            if alias_profile.name != entry.profile.name {
                issues.push(format!(
                    "alias `{alias}` drifted from canonical `{}` name: `{}` != `{}`",
                    entry.id, alias_profile.name, entry.profile.name
                ));
            }

            if alias_profile.extensions != entry.profile.extensions {
                issues.push(format!(
                    "alias `{alias}` drifted from canonical `{}` extensions",
                    entry.id
                ));
            }

            if alias_profile.queries.len() != entry.profile.queries.len() {
                issues.push(format!(
                    "alias `{alias}` drifted from canonical `{}` predicate coverage",
                    entry.id
                ));
            }
        }

        for (predicate, query) in &entry.profile.queries {
            if query.trim().is_empty() {
                continue;
            }
            if !query.contains("@match") {
                issues.push(format!(
                    "language `{}` predicate `{}` is missing the required @match capture",
                    entry.id,
                    predicate.as_ref()
                ));
            }

            let captures = query_capture_names(query);
            let mut seen = BTreeMap::<String, usize>::new();
            for capture in captures {
                let count = seen.entry(capture).or_default();
                *count = count.saturating_add(1);
            }
            for (capture, count) in seen {
                if count > 1 && capture != "match" && !capture.starts_with('_') {
                    issues.push(format!(
                        "language `{}` predicate `{}` reuses capture role `@{capture}` {} times",
                        entry.id,
                        predicate.as_ref(),
                        count
                    ));
                }
                if !capture
                    .chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
                {
                    issues.push(format!(
                        "language `{}` predicate `{}` uses non-canonical capture role `@{capture}`",
                        entry.id,
                        predicate.as_ref()
                    ));
                }
            }
        }
    }

    issues.sort();
    issues.dedup();
    issues
}

/// Render the Markdown language-profile reference published in `docs/generated`.
pub fn render_language_profile_reference() -> String {
    let mut out = String::from(
        "# Language Semantic Profile Reference\n\nGenerated from live tree-sitter profiles. Capture convention: `@match`.\n\n",
    );
    // Formatting into a `String` cannot fail.
    let _infallible: fmt::Result = write_language_profile_reference(&mut out);
    out
}

fn write_language_profile_reference(out: &mut String) -> fmt::Result {
    for entry in list_canonical_language_profiles() {
        let mut predicates: Vec<_> = entry
            .profile
            .queries
            .keys()
            .map(|key| key.as_ref())
            .collect();
        predicates.sort_unstable();
        predicates.dedup();

        write!(
            out,
            "## {} ({})\n\n- Support tier: `{}`\n- Aliases: `{}`\n- Extensions: `{}`\n- Semantic predicates: `{}`\n",
            entry.profile.name,
            entry.id,
            format!("{:?}", support_tier_for_id(entry.id)).to_lowercase(),
            entry.aliases.join(", "),
            entry.profile.extensions.join(", "),
            predicates.join(", "),
        )?;

        let caveats = semantic_caveats_for_id(entry.id);
        if caveats.is_empty() {
            out.push_str("- Caveats: none recorded\n");
        } else {
            out.push_str("- Caveats:\n");
            for caveat in caveats {
                writeln!(out, "  - {caveat}")?;
            }
        }

        out.push_str("\n### Matching Rules\n\n");
        let mut query_entries: Vec<_> = entry.profile.queries.iter().collect();
        query_entries.sort_by(|(left, _), (right, _)| left.as_ref().cmp(right.as_ref()));
        for (predicate, _) in query_entries {
            writeln!(
                out,
                "- `{}`: {}",
                predicate.as_ref(),
                predicate_matching_rule(predicate)
            )?;
        }
        out.push('\n');
    }

    Ok(())
}

/// A one-sentence description of how `predicate` values are compared with captured text.
pub fn predicate_matching_rule(predicate: &PredicateKey) -> &'static str {
    match predicate {
        PredicateKey::Import | PredicateKey::Comment | PredicateKey::Str | PredicateKey::Call => {
            "Substring match against captured text by default, with `.` accepted as the broad wildcard. `semantic_match_mode` can tighten this to exact, prefix, regex, or wildcard semantics."
        },
        PredicateKey::Hook | PredicateKey::CustomHook => {
            "Exact match by default, with `.` accepted as the broad wildcard. `semantic_match_mode=wildcard` enables shell-style `*` matching."
        },
        PredicateKey::Ext
        | PredicateKey::Name
        | PredicateKey::Path
        | PredicateKey::PathExact
        | PredicateKey::Contains
        | PredicateKey::Matches
        | PredicateKey::Size
        | PredicateKey::Modified
        | PredicateKey::Changed
        | PredicateKey::In
        | PredicateKey::Def
        | PredicateKey::Func
        | PredicateKey::Class
        | PredicateKey::Struct
        | PredicateKey::Enum
        | PredicateKey::Interface
        | PredicateKey::Trait
        | PredicateKey::Type
        | PredicateKey::Impl
        | PredicateKey::Macro
        | PredicateKey::Module
        | PredicateKey::Object
        | PredicateKey::Protocol
        | PredicateKey::Component
        | PredicateKey::Element
        | PredicateKey::Prop
        | PredicateKey::Other(_) => {
            "Exact match by default, with `.` accepted as the broad wildcard. `semantic_match_mode` can switch to case-insensitive, prefix, regex, or wildcard behavior."
        },
    }
}

/// How well definition outlines (`--format outline`, `output: outline`) work for a language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutlineSupport {
    /// Definitions are listed with their signature up to the body.
    Signatures,
    /// Definitions are listed, but only their opening line or name (HTML start tags,
    /// CSS selectors, SQL object names).
    Partial,
    /// No outline: the profile's definition queries match identifiers anywhere, so they
    /// cannot tell a definition from its body.
    Unsupported,
}

impl OutlineSupport {
    /// The stable lowercase name (`signatures`, `partial`, `none`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Signatures => "signatures",
            Self::Partial => "partial",
            Self::Unsupported => "none",
        }
    }
}

/// Outline support for the language a profile is named after (`LanguageProfile::name`).
#[must_use]
pub fn outline_support_for_language(name: &str) -> OutlineSupport {
    match name {
        "HTML" | "CSS" => OutlineSupport::Partial,
        name if name.starts_with("SQL") => OutlineSupport::Partial,
        _ => OutlineSupport::Signatures,
    }
}

/// Known coverage caveats for a canonical language id, for generated documentation.
pub fn semantic_caveats_for_id(id: &str) -> Vec<&'static str> {
    let mut caveats = Vec::new();
    match id {
        "html" => caveats.push("HTML semantic coverage is partial and focuses on structural nodes rather than browser/runtime behavior."),
        "css" => caveats.push("CSS semantic coverage is partial and focuses on selectors and declarations, not cascade resolution."),
        "sql" | "sqlgeneric" | "sqlpostgres" | "sqlmysql" | "sqlsqlite" => caveats.push("SQL dialect selection is heuristic unless overridden; enable strict mode to fail instead of falling back."),
        "jsx" | "tsx" => caveats.push("React-specific predicates are only available on JSX/TSX profiles and remain more permissive than language-core predicates."),
        "hs" | "ml" | "mli" | "swift" | "scala" => caveats.push("This profile is experimental; expect narrower predicate coverage and fewer regression fixtures."),
        _ => {}
    }
    if matches!(
        support_tier_for_id(id),
        rdump_contracts::LanguageSupportTier::Partial
    ) {
        caveats.push("Support tier is partial; some language constructs may not produce semantic captures yet.");
    }
    caveats
}

/// Names of all `@capture` markers in a tree-sitter query, in order of appearance.
fn query_capture_names(query: &str) -> Vec<String> {
    query
        .split('@')
        .skip(1)
        .filter_map(|rest| {
            let name: String = rest
                .chars()
                .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
                .collect();
            (!name.is_empty()).then_some(name)
        })
        .collect()
}

fn canonical_profile_id(alias: &'static str, profile: &LanguageProfile) -> &'static str {
    if alias.starts_with("sql") {
        alias
    } else {
        profile.extensions.first().copied().unwrap_or(alias)
    }
}

#[cfg(test)]
/// Test helper shared by every profile's tests: the text of every `@match` capture of `key`'s
/// query for language `id` over `source`, in match order. Like search (`execute_captures`), a
/// node captured by several patterns is reported once.
pub(super) fn captures(id: &str, key: &PredicateKey, source: &str) -> Vec<String> {
    let entry = list_canonical_language_profiles()
        .into_iter()
        .find(|entry| entry.id == id)
        .unwrap_or_else(|| panic!("no language `{id}`"));
    let text = entry
        .profile
        .queries
        .get(key)
        .unwrap_or_else(|| panic!("{id} has no `{}` query", key.as_ref()));
    let query = tree_sitter::Query::new(&entry.profile.language, text)
        .unwrap_or_else(|error| panic!("{id} `{}`: {error}", key.as_ref()));
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&entry.profile.language).unwrap();
    let tree = parser.parse(source, None).unwrap();
    let Some(index) = query.capture_index_for_name("match") else {
        return Vec::new();
    };
    let exclude = query.capture_index_for_name(EXCLUDE_CAPTURE);
    let mut cursor = tree_sitter::QueryCursor::new();
    let mut hits = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut excluded = std::collections::BTreeSet::new();
    let mut matches = cursor.matches(&query, tree.root_node(), source.as_bytes());
    while let Some(found_match) = tree_sitter::StreamingIterator::next(&mut matches) {
        for capture in found_match.captures {
            let range = (capture.node.start_byte(), capture.node.end_byte());
            if Some(capture.index) == exclude {
                let _ = excluded.insert(range);
            } else if capture.index == index && seen.insert(range) {
                hits.push((
                    range,
                    capture
                        .node
                        .utf8_text(source.as_bytes())
                        .unwrap()
                        .to_string(),
                ));
            }
        }
    }
    hits.into_iter()
        .filter(|(range, _)| !excluded.contains(range))
        .map(|(_, text)| text)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn ocaml_import_and_call_capture_open_statements_and_applied_names() {
        let source = "open List\nlet total xs = fold_left ( + ) 0 (List.map succ xs)\n";
        assert_eq!(captures("ml", &PredicateKey::Import, source), ["open List"]);
        let calls = captures("ml", &PredicateKey::Call, source);
        assert!(calls.contains(&"fold_left".to_string()), "{calls:?}");
        assert!(calls.contains(&"map".to_string()), "{calls:?}");
        assert!(
            !calls.contains(&"xs".to_string()),
            "a parameter is not a call: {calls:?}"
        );
    }

    #[test]
    fn zig_comment_captures_comments() {
        let source = "// top\nconst x = 1; // trailing\n";
        assert_eq!(
            captures("zig", &PredicateKey::Comment, source),
            ["// top", "// trailing"]
        );
    }

    /// Each language's own fixture, for the tests that compare predicates across profiles.
    fn fixtures() -> [(&'static str, &'static str); 21] {
        [
            ("Bash", bash::tests::SOURCE),
            ("C", c::tests::SOURCE),
            ("C++", cpp::tests::SOURCE),
            ("C#", csharp::tests::SOURCE),
            ("Elixir", elixir::tests::SOURCE),
            ("Go", go::tests::SOURCE),
            ("Haskell", haskell::tests::SOURCE),
            ("Java", java::tests::SOURCE),
            ("JavaScript", javascript::tests::SOURCE),
            ("Lua", lua::tests::SOURCE),
            ("OCaml", ocaml::tests::SOURCE),
            ("OCaml Interface", ocaml::tests::INTERFACE),
            ("PHP", php::tests::SOURCE),
            ("Python", python::tests::SOURCE),
            ("React", react::tests::SOURCE),
            ("Ruby", ruby::tests::SOURCE),
            ("Rust", rust::tests::SOURCE),
            ("Scala", scala::tests::SOURCE),
            ("Swift", swift::tests::SOURCE),
            ("TypeScript", typescript::tests::SOURCE),
            ("Zig", zig::tests::SOURCE),
        ]
    }

    /// Sorted, deduplicated capture texts of `key` for the language named `name`.
    fn capture_set(name: &str, key: &PredicateKey, source: &str) -> BTreeSet<String> {
        let entry = list_canonical_language_profiles()
            .into_iter()
            .find(|entry| entry.profile.name == name)
            .unwrap_or_else(|| panic!("no language named {name}"));
        if !entry.profile.queries.contains_key(key) {
            return BTreeSet::new();
        }
        captures(entry.id, key, source).into_iter().collect()
    }

    /// Languages whose `def:` adds named values to the definition predicates: OCaml's
    /// top-level `let`s and interface `val`s, Scala's member `val`/`var`s and named givens.
    fn def_adds_values(name: &str) -> bool {
        matches!(name, "OCaml" | "OCaml Interface" | "Scala")
    }

    /// The outline skips `def:` only where it adds nothing: a profile with its own `def:`
    /// (HTML, CSS, SQL) or with extra `def:` patterns (named values) still runs it.
    #[test]
    fn def_is_marked_as_a_plain_union_only_where_it_adds_nothing() {
        for entry in list_canonical_language_profiles() {
            let adds = keeps_own_def(entry.profile.name) || def_adds_values(entry.profile.name);
            assert_eq!(
                entry.profile.def_is_union, !adds,
                "{} def_is_union",
                entry.profile.name
            );
        }
    }

    /// `def:` finds every kind of definition the language's own definition predicates find
    /// (functions included), and nothing those predicates do not: not `impl` blocks, not
    /// calls. Only [`def_adds_values`] languages add named values (OCaml `let`/`val`, Scala
    /// members and givens). HTML, CSS and SQL keep their own `def:` and are not listed.
    #[test]
    fn def_is_the_union_of_the_definition_predicates_in_every_language() {
        let mut failures = Vec::new();
        for (name, source) in fixtures() {
            let def = capture_set(name, &PredicateKey::Def, source);
            let mut union = BTreeSet::new();
            for key in &DEFINITION_PREDICATES {
                union.extend(capture_set(name, key, source));
            }
            let funcs = capture_set(name, &PredicateKey::Func, source);
            if !funcs.is_subset(&def) {
                let missing: Vec<_> = funcs.difference(&def).collect();
                failures.push(format!("{name}: def misses functions {missing:?}"));
            }
            let missing: Vec<_> = union.difference(&def).collect();
            if !missing.is_empty() {
                failures.push(format!("{name}: def misses definitions {missing:?}"));
            }
            let extra: Vec<_> = def.difference(&union).collect();
            if !extra.is_empty() && !def_adds_values(name) {
                failures.push(format!("{name}: def has non-definitions {extra:?}"));
            }
            for other in [PredicateKey::Impl, PredicateKey::Call] {
                let only: BTreeSet<_> = capture_set(name, &other, source)
                    .difference(&union)
                    .cloned()
                    .collect();
                let leaked: Vec<_> = only.intersection(&def).collect();
                if !leaked.is_empty() {
                    failures.push(format!(
                        "{name}: def has `{}` names {leaked:?}",
                        other.as_ref()
                    ));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// Every predicate query of every profile compiles against its grammar. A query naming a
    /// node type or field the grammar lacks fails at search time, so a predicate silently
    /// errors on every file of that language.
    #[test]
    fn every_advertised_extension_selects_its_profile() {
        // `lang` and the language matrix list `extensions`; each must reach its profile
        // (`.h`, `.htm`, `.phtml` and the SQL dialect extensions once did not).
        for (key, profile) in LANGUAGE_PROFILES.iter() {
            for extension in &profile.extensions {
                let selected = profile_for_extension(extension).map(|(_, found)| found.name);
                assert_eq!(selected, Some(profile.name), "`.{extension}` of `{key}`");
            }
        }
        assert!(profile_for_extension("unknown-ext").is_none());
    }

    #[test]
    fn definition_queries_do_not_exclude() {
        // The outline runs definition queries and does not honour `@exclude`.
        for entry in list_canonical_language_profiles() {
            for key in DEFINITION_PREDICATES.iter().chain([&PredicateKey::Def]) {
                if let Some(query) = entry.profile.queries.get(key) {
                    assert!(
                        !query.contains(&format!("@{EXCLUDE_CAPTURE}")),
                        "{} {}",
                        entry.id,
                        key.as_ref()
                    );
                }
            }
        }
    }

    #[test]
    fn every_query_compiles_against_its_grammar() {
        let mut failures = Vec::new();
        for entry in list_canonical_language_profiles() {
            let mut queries: Vec<_> = entry.profile.queries.iter().collect();
            queries.sort_by_key(|(key, _)| key.as_ref().to_string());
            for (key, query) in queries {
                if query.trim().is_empty() {
                    continue;
                }
                if let Err(error) = tree_sitter::Query::new(&entry.profile.language, query) {
                    failures.push(format!("{} `{}`: {error}", entry.id, key.as_ref()));
                }
            }
        }
        assert!(
            failures.is_empty(),
            "{} queries do not compile:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn stub_script_and_build_file_extensions_use_their_language() {
        for (ext, name) in [
            ("pyi", "Python"),
            ("pyw", "Python"),
            ("rake", "Ruby"),
            ("gemspec", "Ruby"),
            ("ru", "Ruby"),
        ] {
            assert_eq!(
                get_profile(ext).map(|profile| profile.name),
                Some(name),
                "{ext}"
            );
        }
        let ruby = find_canonical_language_profile("rake").map(|entry| entry.id);
        assert_eq!(ruby, Some("rb"));
    }

    #[test]
    fn canonical_language_profiles_pass_lint() {
        let issues = lint_language_profiles();
        assert!(
            issues.is_empty(),
            "language profile lint found issues:\n{}",
            issues.join("\n")
        );
    }

    #[test]
    fn rendered_language_profile_reference_mentions_capture_convention() {
        let rendered = render_language_profile_reference();
        assert!(rendered.contains("Capture convention: `@match`"));
        assert!(rendered.contains("Rust (rs)"));
    }
}
