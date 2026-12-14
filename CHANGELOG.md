# Changelog

## Unreleased

### Compatibility classification (Rust-OE CI-7)

cargo-semver-checks 0.51.0 against `main` (all features) reports these semver-major changes:

- `copy_impl_added` (the types now derive `Copy`; intentional: small plain-value types, and the
  workspace keeps `missing_copy_implementations` at `forbid`):
  - `rdump-contracts`: `Limits`, `ErrorCode`.
  - `rdump`: `request::ResolvedLimits`, `SearchExecutionPolicy`, `ConfigArgs`,
    `RealFsSearchBackend` (also `backend::`), `ColorChoice`, `Format`, `ContentState` (also
    `content::`), `parser::LogicalOperator`, `ConfigAction`.
- `enum_marked_non_exhaustive`: `rdump_contracts::{SearchStatus, ErrorCode, SemanticSkipReason,
  ProgressEvent, ResultKind, PathResolution, SearchItem, StabilityTier, LanguageSupportTier}`;
  `rdump::{SemanticSkipReason, SearchMaterializationFailureKind, DiagnosticKind,
  ContentSkipReason, ContentState}`, `rdump::parser::PredicateKey`.
- `*_now_doc_hidden` (outside semver from now on): `rdump::evaluator`, `rdump::predicates`,
  `rdump::parser::{Rule, RqlParser}` and the `pest::Parser` re-export;
  `rdump_mcp::{languages, responses, search, stdio}`. `SqlDialect` is now defined at
  `rdump::SqlDialect`; the tool still reports its old hidden path
  `rdump::predicates::code_aware::SqlDialect`.
- Removed: `rdump_mcp::limits::{DEFAULT_*, ResolvedLimits, resolve_limits, resolve_limit}`
  (unused duplicates of `rdump`'s defaults). `rdump_mcp::run_stdio` now returns
  `Box<dyn Error + Send + Sync>`.
- `auto_trait_impl_removed`: `rdump_mcp::RdumpServer` is no longer `UnwindSafe`/`RefUnwindSafe`.

Breaking changes the tool does not detect: `SearchStatus::Failed` and the `Unknown` variants;
request limits and `SearchRequest` reject unknown fields; serializing a lone `LimitValue::Unset`
or an `Unknown` variant is an error; `SearchRequest::error_mode` is `Option<ErrorMode>`;
`limits.max_results: 0` is rejected; a discovery-phase budget returns a truncated response
instead of an error. Together with the behavior changes below, release this as **0.2.0** for `rdump`,
`rdump-contracts`, and `rdump-mcp` (0.x minor = breaking). The crates.io baseline for
`rdump-mcp` is still 0.1.0, which also reports these never-published 0.1.1–0.1.3 changes:
`rdump_mcp::types::{SearchRequest, SearchResponse, SearchStats, Limits, MatchInfo, Snippet,
LanguageInfo, LanguagePredicates, RqlReference, SdkReference, FunctionDoc, TypeDoc, FieldDoc,
ValidateQueryResponse}` and `types::{OutputMode, LimitValue, SearchItem, SqlDialectOption}`
removed (use `rdump-contracts`); `rdump_mcp::search::format_search_text` and
`RdumpServer::run_custom_stdio` removed; `rdump_mcp::types::SearchArgs` gained 20 fields
(exhaustively constructible). Checked with cargo-semver-checks 0.51.0 against crates.io
`rdump` 0.1.11, `rdump-contracts` 0.1.1 and `rdump-mcp` 0.1.0 (seventh pass). Eighth pass:
additive only (`explain_query_with_runtime_and_cancellation`); MCP wire error codes and every
error message's casing changed as listed under Behavior changes (breaking for callers that
match message text). Context-packing work (Added, below) adds `Limits::max_total_tokens`,
`tokens_estimate` on `SearchItem::{Matches, Snippets, Full}`, `SearchResponse::{estimated_tokens,
token_estimator}`, `CapabilityMetadata::token_estimator`, `Format::Xml`, `PredicateKey::Changed`
and `SearchArgs::{token_budget, fail_over_budget}`; outline adds `OutputMode::Outline`
(exhaustive), `SearchItem::Outline`, `OutlineEntry`, `SearchRequest::outline_all`,
`LanguageInfo::outline`, `SearchArgs::outline_all` and `Format::Outline`. Struct literals must
name the new fields; matches on `OutputMode` and `Format` need the new arms. Pack adds
`Format::Pack`, `PackStyle`, `PackContent`, `PackTree` and `SearchArgs::{pack_style,
pack_content, pack_tree, pack_instructions}`; `rdump::render` and the `SearchItem::{path,
tokens_estimate}` accessors are additive. Pack diffs and content shaping add
`SearchArgs::{pack_diff, pack_diff_base, remove_comments, remove_empty_lines}`;
`DiagnosticKind::CommentRemoval` and the `rdump::content` additions are additive. MCP pack is
additive: `rdump::pack`, `rdump::request::resolve_limits` (now public), and in rdump-mcp
`types::{PackArgs, PackResponse, PackStyleOption, PackContentOption, PackTreeOption}`;
`capability_metadata().stability` gains `mcp.pack` (provisional). The optional tokenizer adds
`TokenEstimatorKind` (`#[non_exhaustive]`), `SearchRequest::token_estimator`,
`CapabilityMetadata::token_estimators`, `SearchArgs::token_estimator`, `TokenEstimatorFlag`,
`PackRequest::token_estimator`, `PackArgs::token_estimator` and `rdump::tokens::TokenCounter`.
`--format summary` lines gain a trailing `tokens_estimate=` column. Also reported:
`rdump::request::ResolvedLimits::max_total_tokens`; `rdump_mcp::types::SearchArgs::{outline_all,
token_estimator}` (22 fields in all since crates.io 0.1.0);
and `Format::{Paths, Cat, Find}` change discriminant (`as isize` casts) because the new formats
sit before them; so do `DiagnosticKind::{LanguageSelection, SqlDialectTrace,
DeprecatedQueryAlias, SnapshotDrift, FormatResolution, QueueOverload}`, after the new
`SemanticDegraded`. Rechecked with cargo-semver-checks 0.51.0 against crates.io after this work:
every reported major change is listed here.

### Added: context for LLM prompts

- **Token estimates and budgets.** Text-carrying results report `tokens_estimate`, and every
  response `estimated_tokens` and `token_estimator` (`bytes_div_4`: UTF-8 bytes ÷ 4, rounded up;
  an estimate, not a tokenizer count). `limits.max_total_tokens` ends a page at that many
  estimated tokens (`truncation_reason: "token_budget"`, at least one result per page), resumable
  by `continuation_token` or `offset`. MCP caps a `null` token budget at 2097152, the estimate of
  the byte ceiling. CLI: `--token-budget N` stops output at about N estimated tokens of rendered
  output (JSON budgets the results' text), reports the cut on stderr and exits 0;
  `--fail-over-budget` exits 3 instead.
- **`--format xml`:** one `<document>` per result (index, path, language, match count, estimated
  tokens) under `<documents>`, with the file text in CDATA, laid out for LLM prompts. Always
  well-formed: attributes are escaped, `]]>` is split across CDATA sections, characters XML 1.0
  forbids become U+FFFD (counted in `replaced_chars`), withheld files are empty `<document/>`
  elements with `content_state`, and footer notes are `<note>` elements inside the root.
- **`changed:` predicate:** `changed:worktree` (or `changed:""`) selects files that differ from
  `HEAD` in the index or working tree plus untracked, non-ignored files; `changed:staged` the
  index; `changed:<rev>` the working tree against that commit plus untracked files. git runs
  once per search and only for queries that use `changed:`. Not a work tree, an unknown
  revision, or a value starting with `-` is `query_validation` (exit 2).
- **Outline output.** `--format outline` (CLI) and `output: "outline"` (library, MCP) list each
  matched file's definitions as signatures without bodies: `SearchItem::Outline` with
  `definitions` (`OutlineEntry { kind, name, start_line, end_line, signature,
  signature_truncated }`) and `tokens_estimate` of the signatures. By default the definitions
  that contain a match are listed (a `func:` match also lists the class or `impl` around it);
  whole-file matches, `--outline-all` and `outline_all: true` list every definition. Signatures
  stop at the body and are capped at 512 bytes. Outlines go through the parse gate, budgets and
  cancellation; `max_matches_per_file` caps definitions per item. `LanguageInfo::outline` and
  `rdump lang describe` report support: `signatures` (every language with definitions, including
  Elixir, Haskell and Zig after the query audit) or `partial` (HTML, CSS, SQL).
- **`--format pack`:** one prompt-ready document: a summary (query, root, content mode, files and
  `files_omitted`, bytes, estimated tokens of the whole pack, status and truncation reason), a
  tree of the matched files, one document per result, notes, and `--pack-instructions` text.
  `--pack-style xml|markdown` (default xml; XML documents as in `--format xml`, always
  well-formed), `--pack-content full|snippets|outline`, `--pack-tree matched|none`.
  `--pack-instructions FILE` must be a UTF-8 regular file of at most 1 MiB, opened without
  blocking (exit 2 otherwise, before searching). `--token-budget` covers the whole pack.
  `--pack-*` without `--format pack` exits 2. CLI only.
- **`rdump::render::Renderer`:** `render(&mut self, &SearchResponse, &mut dyn Write) ->
  anyhow::Result<()>`, object safe and not sealed, with built-in `JsonRenderer` and
  `XmlRenderer`; `SearchItem::path()` and `SearchItem::tokens_estimate()` accessors in
  `rdump-contracts`.
- **`--pack-diff`** (with `--format pack`): each changed file's document carries its `git diff`
  (`<diff base truncated tokens>` in XML, a `diff` fence in Markdown) and a `status`
  (`modified`, `untracked`, `added`); the summary states `diff_base`. `--pack-diff-base
  worktree|staged|<rev>` overrides the base, which defaults to the query's only `changed:`
  value, else `worktree`, and is validated like `changed:` values. Each diff is capped at
  256 KiB and all diffs at 16 MiB (cut diffs are `truncated="true"`); `--token-budget` counts
  diff text. Outside a work tree, an unknown base or an option-shaped value is
  `query_validation` (exit 2).
- **`--remove-comments` / `--remove-empty-lines`** (with `--format xml`, `markdown`, or `pack` full
  content): comments are removed with each file's tree-sitter grammar, keeping strings, line
  breaks and a `#!` line; a file that cannot be stripped keeps its text, is marked
  `comments="kept"` and is counted on stderr. Empty-line removal is rejected with
  `--line-numbers`; other formats exit 2. Library: `rdump::content::{strip_comments,
  remove_empty_lines, CommentRemoval, StrippedText}`.
- **Fixed:** `changed:` under a subdirectory root missed every change in a repository with
  `diff.relative=true`; git now runs with `diff.relative`, `diff.noprefix` and
  `diff.mnemonicPrefix` overridden.
- **Pack over MCP and as a library call.** `rdump::pack::render_pack` (`PackRequest`,
  `PackOutput`, `PackSummary`) renders a search as a pack; `--format pack` uses it, byte for byte
  unchanged. The MCP `pack` tool returns the pack as text content and a `PackResponse` summary
  (files, files_omitted, total_files, offset, next_offset, continuation_token, bytes, pack_bytes,
  estimated_tokens, token_estimator, status, truncation_reason, diff_base, comments_kept,
  warnings) as structured content. Inputs are the search inputs plus style, content, tree,
  outline_all, line_numbers, inline `instructions` (≤ 64 KiB; the server never reads a
  client-named file), remove_comments, remove_empty_lines, diff and diff_base. Packs are cut to
  `limits.max_results` documents, `max_total_bytes` (≤ 4 MiB) and `max_total_tokens` for the
  whole pack; each body is cut at a line to `max_bytes_per_file` and marked `truncated`. The
  continuation token is stateless (offset plus argument fingerprint) and refused for other
  arguments.
- **Exact token counts (optional).** Builds with the `tokenizer` cargo feature (`cargo install
  rdump --features tokenizer`, likewise `rdump-mcp`) accept `token_estimator: "o200k_base"`
  (library, MCP `search` and `pack`) or `--token-estimator o200k` (CLI). Every token count and
  token budget then uses OpenAI's `o200k_base` BPE (`bpe-openai`), including pack summaries,
  documents and diffs, and responses report `token_estimator: "o200k_base"`;
  `capability_metadata.token_estimators` lists what a build accepts. Without the feature the
  request is `invalid_request` (CLI exit 2), never a silent fallback. The encoder is linear in
  input length; its table loads on first use (about 30 ms, 70 MB). The feature adds about 33 MB
  to each binary and is off by default, including in release archives.
- **Fixed:** `capability_metadata().supported_outputs` now lists `outline`.
- **`cargo binstall rdump rdump-mcp`** installs the release archives (`[package.metadata.binstall]`,
  tied to the release workflow's archive names by `tests/binstall_metadata.rs`).
- **Fixed:** `--format markdown` used a fixed three-backtick fence, so a file containing a
  ```` ``` ```` line closed its block and the rest of its text rendered as Markdown. The fence now
  outgrows the longest backtick run in the text, and the info string keeps only plain
  extension characters.
- **Fixed:** OCaml `type:` never compiled (it used a node type the grammar lacks) and `module:`
  could not match a module name; both now capture definition names.
- **Fixed: tree-sitter query audit (every language).** Every query now compiles against its
  grammar (a test enforces it; OCaml `import:`/`call:` and Zig `comment:` named node types their
  grammars lack and errored on every file), and every predicate of every profile has an
  exact-capture test with negative cases. Queries that compiled but matched the wrong things:
  - **Elixir, Haskell, Zig, Ruby:** definitions, calls and imports matched any identifier
    (Elixir `def`/`func`/`call`/`import`/`module`/`protocol`, Haskell `def`/`func`/`type`/
    `import`/`call`, Zig `def`/`func`/`struct`/`enum`/`type`/`call`, Ruby `import`), so
    `func:handle` matched files whose only `handle` was a parameter. Haskell `module:` matched
    every module reference, Zig `import:` every builtin. Ruby class and module names include
    namespaced names (`Api::Client`) and `func:` any method name. Elixir, Haskell and Zig gain
    outline signatures.
  - **JavaScript/TypeScript/React:** `customhook:` matched every function; `hook:` matched
    `users()`; `comment:` included regex literals; `func:` missed bound arrows, function
    expressions, generators and `#private` methods; `class:` missed abstract classes; `import:`
    missed `require` and `import()`. React `component:` matched handlers, helpers and hooks; it
    now needs a capitalized name, a `memo`/`forwardRef` wrapper or a `Component` base, and
    JSX/TSX files gain every TypeScript predicate.
  - **PHP:** `import:` captured every qualified name; `call:` whole call expressions; `func:`
    missed methods. **HTML:** `import:` captured only the tag name, so `import:jquery` never
    matched. **CSS:** `def:` missed compound selectors; `str:` captured keywords. **SQL:**
    `str:` captured numbers; `comment:` missed `/* */`; `def:` missed indexes, types, schemas,
    sequences and triggers.
  - **Scala, Swift, Bash:** `call:` captured whole calls or commands, so `call:x` matched any
    call passing `x` (Bash `call:grep` matched `echo "grep $1"`). **Lua:** `import:` was every
    call; **Bash:** `import:` every command. **Swift:** `class:` matched structs and enums.
    **C/C++:** `struct:`/`enum:`/`class:` counted references and forward declarations; C++
    `func:` missed methods, out-of-class definitions and destructors; C `type:` missed pointer
    and function typedefs. **Rust:** `impl:` missed generic and path-qualified types; `call:`
    missed `Foo::new()`, turbofish and path macros. **OCaml:** `def:`/`func:` captured `()`,
    locals and plain values. **C#, Java, Go:** records, aliases, qualified namespaces, `new`
    calls and raw strings were missed.

  New predicates: Elixir `macro:`/`impl:`, Haskell `class:`, PHP `enum:`, CSS `call:`
  (functions), SQL `type:`, C++ `type:`/`module:`, C# `module:`, Scala `enum:`, Swift
  `struct:`/`enum:`/`type:`, OCaml `class:`.
- **Fixed: corpus language pass (every language).** Every predicate was run on 100–1,300 real
  files per language and compared, byte range for byte range, with a tree walk that counts the
  grammar's nodes directly. Cross-language:
  - `.` matches any value for `call:`, `import:`, `comment:` and `str:` as documented; it used
    to match only text containing a dot, so `!import:.` listed files that do import.
  - Every extension a profile lists selects it: `.h` (C), `.htm`, `.phtml`, `.psql`, `.pgsql`,
    `.mysql` matched no language at all. `.sqlite` is no longer claimed: such files are
    SQLite databases, not SQL text (SQLite SQL in `.sql` files is still detected).
  - Shebangs are judged by the interpreter name (`#!/usr/bin/env sh` is Bash;
    `#!/home/shared/venv/bin/python` no longer is), and `deno`, `bun`, `ts-node` and `tsx`
    (also via `npx`/`bunx`/`pnpx`) select TypeScript.
  - Outline signatures drop comments between a header and its body, keep the parameters of
    `exports.f = function (x)`, and show the definition, not the wrapper, for parenthesised
    operators, multi-name `val`s and qualified type names.

  Per language (misses unless noted):
  - **C/C++:** functions and typedefs returning function pointers; C++ calls qualified to any
    depth (`std::this_thread::sleep_for`), the class in `new ns::T`/`new T<U>`; C++ `struct:`
    includes unions. **Rust:** `extern crate` imports, `impl Read for &File`. **Go:** explicitly
    instantiated generic calls (`Map[K, V](x)`). **Zig:** negated calls (`!isOk(x)`). **Bash:**
    `$'…'` strings and heredoc bodies.
  - **JS/TS:** functions named by properties, assignments (`exports.f = …`) and class fields;
    TS `declare`/overload signatures, abstract and interface methods; class expressions bound
    to a name; re-exports (`export … from`); `#private` calls. False positive: `app.use(mw)` was
    a `hook:`. **PHP:** nowdoc strings. **HTML:** upper-case `<SCRIPT SRC>`/`<LINK HREF>`.
  - **Python:** `from __future__ import`. **Ruby:** `Integer(x)`-style calls; false positive:
    `YAML.load` was an `import:`. **Elixir:** about one call in five (right of operators, third
    and later arguments, `cond` heads, chained receivers). **C#:** `a?.F()` calls.
  - **Scala:** every `/* */` comment, operator methods, `new a.b.C()`. **Swift:** operator
    functions, `/* */` comments, implicit member calls (`.success(x)`) and calls under prefix
    operators. **Haskell:** operator and infix definitions, class defaults, foreign imports.
    **OCaml:** operator bindings, externals, type extensions, quoted strings (`{|…|}`),
    record-field callees; `.mli` files were parsed with the implementation grammar and now use
    the interface grammar (new profile `mli`, "OCaml Interface": `func:` is a function-typed
    `val`/`external`, no `call:`). **SQL:** false positive: keyword operands (`id` in
    `substring(id FROM 10)`) were calls; dialect detection recognises `AUTO_INCREMENT`,
    `ENGINE=`, `AUTOINCREMENT`, `PRAGMA`, `WITHOUT ROWID`, `$$` bodies, Postgres-only types and
    `CREATE EXTENSION` (it labelled 6 of 432 real files, now about 250), and `LANGUAGE plpgsql`
    in any case.

  New predicates: `module:` for TypeScript/React namespaces, PHP namespaces, and Java packages
  and modules; `type:` for Python PEP 695 aliases and C# delegates; CSS `def:` includes
  `@keyframes` names and custom properties. New extensions: `.mjs`/`.cjs`, `.mts`/`.cts`,
  `.pyi`/`.pyw`, `.rake`/`.gemspec`/`.ru`, `.sbt`, `.c++`/`.h++`/`.ipp`/`.inl`/`.tpp`/`.tcc`;
  `.bashrc`, `.bash_profile`, `.bash_login`, `.bash_logout` and `.profile` are Bash. Grammars:
  tree-sitter-scala 0.26.13 (parse errors on the Scala sample 82 files → 0), tree-sitter-swift
  0.7.4, tree-sitter-sequel 0.3.13.
- **Fixed: native-parser language pass (every language).** A third pass checked rdump against
  each language's own parser or an independent one (Python `ast`, Ruby Ripper, the TypeScript
  compiler, clang, `syn`, `swiftc`, javac, `std.zig.Ast`, go/ast, luaparse, a PHP parser,
  html.parser, tinycss2, shfmt, sqlglot), which also exposes grammar misparses:
  - **C/C++:** calls through function pointers (`(*fn)(x)`) and functions returning
    pointer-returning function pointers; C++ calls in direct initialisers (`T p(make(x));`).
    False positives: C++ casts (`static_cast<T>(x)`) and `noexcept(…)` were calls, the `"C"`
    of `extern "C"` a string.
  - **Rust:** `impl:` on primitives and reference chains, trait associated types (`type
    Item;`), unions as `struct:`, `(self.op)(x)` calls. **Java:** annotation elements as
    `func:`, `super(…)`/`this(…)` as `call:`. **Go:** parenthesised callees (`(int8)(0)`).
  - **Swift:** calls after `+ - * / %` (the grammar binds them tighter than the call), generic
    constructors (`Box<T>(x)`), `associatedtype`. False positives: subscripts and `defer` were
    calls. **Zig:** generic types in type positions (`*List(u8)`) are calls. False positives:
    quoted identifiers (`@"enum"`) were strings; `const e: struct {…} = …` defined a struct.
  - **JS/TS:** generic calls under a prefix operator (`await db.get<T>(k)`, `!isA<T>(x)`). False
    positive: `await (x)(y)` was a call of `await`. **Python:** `type(obj)` in `type(obj).attr =
    v`, which the grammar reads as a type alias. **Ruby:** operator methods called by name
    (`a.-(b)`). **PHP:** parenthesised callees (`($this->handler)($x)`).
  - **Bash:** `unset` and the declaration builtins (`export`, `local`, `declare`, `readonly`,
    `typeset`) are calls; `\.`/`\source` are imports. **SQL:** a trigger's `EXECUTE FUNCTION
    f()`. **HTML:** an attribute value starting with `<!--` (SSI `href="<!--#echo … -->"`) is a
    string, not a comment.
- **Fixed: robustness.** Outline and `--remove-comments` are linear in nesting depth (5,000
  nested functions took 15 s to outline, now 0.06 s; comment removal on 1,000 took 35 s, now
  0.01 s). `--semantic-match-mode case-insensitive` folds non-ASCII letters, as `contains:`
  does. An outline entry for a definition ending with its own line break ends on that line (C
  `#define M 1` was two lines). The outline shows Python `type` aliases and SQL `CREATE …`
  statements with their keywords. `search --help` lists `module:`, `object:` and `protocol:`.
  A shebang behind a UTF-8 byte-order mark selects its language.

### Added: mostly-error parses are reported

- A file whose syntax tree is more than half parse errors (usually a grammar limitation, such
  as tree-sitter-bash losing the rest of a script after `"${var%]}"`, upstream issue #285) used
  to be searched silently, so its definitions and calls were just missing. It is now counted in
  `stats.semantic_degraded_parses` and `semantic_degraded_parses_by_language` (library and
  `rdump-contracts` `SearchStats`; struct literals must name the new fields), gets a
  warn-level diagnostic (new `DiagnosticKind::SemanticDegraded`, `"semanticdegraded"` in the
  JSON `diagnostics`), and the
  CLI prints `rdump: warning: N file(s) mostly failed to parse, so semantic matches in them may
  be missing` on stderr. The status and exit code do not change: the file was searched, and
  its matches are a best effort rather than unexamined. `query explain` names it as the likely
  cause of an empty result.
- A `.h` header is no longer always C: when it has parse errors as C it is also parsed as
  C++, and the parse with fewer error bytes is used, so `class:`, `namespace:` and the other
  C++ predicates work on C++ headers. Clean C headers are parsed once, as before. On a local
  corpus of 195k files this removed about 3,800 of 8,600 mostly-error reports.
- CMake's `compiler_depend.ts` timestamp files (a `#` comment, written into every target's
  build directory) are no longer parsed as TypeScript, so they no longer each report a
  mostly-error parse. Other predicates (`contains:`, `path:` and so on) still see them.

### Dependencies

- tree-sitter core 0.26.6 -> 0.27.2 (query-engine fixes for alternations, anchors and
  `MISSING` nodes; error-recovery fixes; lexer speedups). Every grammar loads unchanged and
  no capture in the test suite changed.
- Grammars: tree-sitter-rust 0.24.0 -> 0.24.2 (0.24.0 read a borrow of a variable named
  `raw`, as in `from_str(&raw)`, as the start of `&raw const`, which could turn a whole file
  into one parse error), tree-sitter-c 0.24.1 -> 0.24.2, tree-sitter-scala 0.26.13 -> 0.26.14.
- Grammars: tree-sitter-c-sharp 0.23.1 -> 0.24.0, tree-sitter-haskell 0.23.1 -> 0.24.1,
  tree-sitter-ocaml 0.24.2 -> 0.26.0, tree-sitter-php 0.24.2 -> 0.25.2 (newer syntax: C#
  collection expressions and extension blocks, OCaml modes, kinds and comprehensions, PHP
  partial-application placeholders). Queries were updated for the renamed Haskell
  `type_synonym` node and OCaml's `open` in signatures, and the outline still shows an OCaml
  type abbreviation's right-hand side. Every predicate and the outline give the same results as
  before on 735 local C#, Haskell, OCaml and PHP files.
- pin-project-lite 0.2.17 -> 0.2.19 (0.2.17 was yanked).
- `url` 2.5.8 -> 2.5.9 for RUSTSEC-2026-0592 (stack overflow in `Url::origin()` on nested
  `blob:` URLs), reached through the MCP server's dependencies.
- `serde_json` 1.0.150 -> 1.0.157 for RUSTSEC-2026-0649 (`RawValue` from a `Map` skipped JSON
  validation), RUSTSEC-2026-0650 (stack overflow when parsing untrusted input) and
  RUSTSEC-2026-0659 (non-UTF-8 error message for a `bool` map key). The MCP server parses
  client JSON with it. It adds `foldhash` 0.2.0, which an imported Mozilla audit covers.
- Lockfile security updates from GitHub's Dependabot alerts: `rand` 0.9.2 -> 0.9.3
  (GHSA-cq8v-f236-94qc; reached through the MCP server's `turbomcp`), and `quinn-proto`
  0.11.14 -> 0.11.15 (GHSA-4w2j-m93h-cj5j) and `rkyv` 0.8.15 -> 0.8.16 (GHSA-vfvv-c25p-m7mm),
  which are locked but not built in any configuration. Each moves to the lowest fixed version.

### Licensing

- rdump, rdump-contracts and rdump-mcp are now dual-licensed under MIT OR Apache-2.0 (was
  MIT only, declared but never shipped with a license text). `LICENSE-MIT` and
  `LICENSE-APACHE` are in the repository, in every published package and in every release
  archive.

### Behavior changes

- Windows: result paths use `/` separators in every output format, JSON contract and MCP
  result (`./src/main.rs`, not `.\src\main.rs`), so output is the same on every platform and
  matches the git diff headers beside it. `--path-display absolute` prints `C:/work/a.rs`; the
  `resolved_path` metadata field keeps the native form. `path:` now matches `/`-separated
  patterns on Windows as documented (`path:src/utils` previously never matched there), and an
  absolute `path:` pattern may carry a `\\?\` prefix. Help text says `rdump`, not `rdump.exe`.
  This is the first release whose test suite runs on Windows CI.
- Fewer files are withheld as secret-like (`[content unavailable: secret_like]`). Naming a
  secret no longer counts: `private_key`, `secret_key`, `aws_secret_access_key`,
  `aws_access_key_id` and `Authorization: Bearer` now need a credential-shaped value on the
  same line (at least 20 base64/hex characters with a letter, a digit and a 12-character
  segment), so crypto sources (`EC_KEY_get0_private_key(...)`), HTTP clients and tests
  (`Authorization: Bearer ${TOKEN}`, `Bearer secret`) and CI files are searchable again. On a
  local corpus of 149k text files this cut withheld files from 1,782 to 392; what remains is
  private-key armor, JWTs and real-looking keys. Detection also widened: AWS access key ids
  (`AKIA`/`ASIA` + 16) anywhere, typed and spaced assignments (`SECRET_KEY = '...'`,
  `const AWS_SECRET_ACCESS_KEY: &str = "..."`) and suffixed names (`COSIGN_PRIVATE_KEY_B64=`).
  A short value such as `secret_key=mykey` is no longer withheld. This is still a heuristic,
  not a guarantee.
- `def:` finds where a name is defined whatever the kind, in every language: functions and
  methods, classes, structs, enums, traits, interfaces, protocols, objects, types, modules and
  macros (the union of the language's definition predicates; not `impl` blocks). Rust, Java,
  TypeScript and React used to leave out functions; C, C++, C# and Haskell left out macros,
  namespaces, aliases or the module header. HTML (any tag), CSS (selectors) and SQL (created
  objects) keep their own `def:`; OCaml also counts plain top-level values. A node captured by
  more than one pattern of a query is now one match (Go `type Empty struct{}` was two `def:`
  matches).
- rdump uses jiff instead of chrono (RUSTSEC-2026-0543, unmaintained) for `modified:` dates and
  `--format find` times; output and accepted forms are unchanged (checked by a differential run
  of about 600k inputs under 12 time zones before chrono was removed) except: absolute years
  beyond ±9999 are rejected and times beyond them print `-` (chrono went to ±262143); on days
  with a midnight time-zone transition, local midnight follows the tz database (America/Sao_Paulo
  2018-11-04 is now rejected and 1987-02-14 accepted); an unknown `TZ` means UTC, as in the C
  library, not `/etc/localtime`; an out-of-range file time no longer panics `modified:=<date>`.
- Query audit meaning changes: C# `type:` is a `using` alias (it was namespaces, now `module:`);
  Scala `type:` is a `type` alias (it was objects, still `object:`); Ruby `type:` (a duplicate
  of `module:`), CSS `type:` (a duplicate of `def:`) and HTML `call:` (an empty query) are
  removed. Every predicate listed under the audit returns different matches.
- Corpus pass meaning changes: `call:.`, `import:.`, `comment:.` and `str:.` match any capture;
  `.lhs` is no longer Haskell (the grammar does not parse literate Haskell, so prose matched
  `str:`); `.mli` reports language `mli` ("OCaml Interface"); C++ `struct:` matches unions;
  Swift `func:` includes `init`/`deinit`; OCaml `module:` includes module types; Scala `def:`
  adds named givens and member `val`/`var`s; Java and C# `def:` add packages and delegates; JS
  and TS `func:`/`def:` and outlines return the newly found functions; Bash `str:` matches
  heredoc bodies; extensionless `deno`/`bun` scripts use the TypeScript grammar.
- Native-parser pass meaning changes: C++ `call:` no longer matches casts or `noexcept`; Swift
  `call:` no longer matches subscripts or `defer`; Zig `str:` no longer matches quoted
  identifiers; Rust `struct:` matches unions; Bash `call:` matches `export`, `local`,
  `declare`, `readonly`, `typeset` and `unset`; Zig generic types in type positions are calls.
- `rdump query normalize` and `rdump::parser::normalize_query` (and query simplification) refuse
  with exit 2, `invalid query syntax: normalized query is N bytes; …`, when the canonical form
  exceeds the 64 KiB query limit: alias expansion and quoting can lengthen a query, and they used
  to print one that `rdump search` rejects (found by the `rql_parse` fuzz target). New cargo-fuzz
  target `fuzz/prompt_output`; `rql_parse` also checks `changed:` values.

- Result `fingerprint` values change once: they are now FNV-1a over a fixed encoding and stay
  reproducible across rdump builds, Rust releases, and platforms.
- MCP: `null` limits mean the server maximum (`SERVER_MAX_*`), not unbounded; long string
  fields are rejected; `RDUMP_MCP_ALLOWED_ROOTS` optionally restricts search roots.
- Errors are classified from explicit types first: an I/O error on a path containing
  "query" now exits 1, and query errors wrapped in context still exit 2.
- Files that grow past 10 MiB between metadata and read are skipped as too large; root
  `.gitignore`/`.rdumpignore` files over 1 MiB are ignored.
- Release assets: `release.yml` removed; only the `publish` job's archives are produced.
- Contract `schema_version` is now `rdump.v2` (was `rdump.v1`) because the items below
  change wire meaning.
- MCP error envelopes for searches that did not run or did not complete report the new
  status `failed` (was `partial_success`); request and query errors still report
  `invalid_query`.
- `Limits` serializes fields left unset by omitting them instead of writing `null`, so a
  serialized request reads back unchanged (previously `null` read back as unlimited).
- The published JSON Schema for each limit is now `integer >= 0 | null`, matching what the
  server accepts (it previously described the Rust enum shape).
- `SearchRequest::default()` now matches the serde defaults: `snapshot_drift_detection` and
  `include_match_text` are `true` (they were `false`).
- Result fingerprints change again before release: enums are encoded as fixed numeric tags
  instead of `Debug` names, and paths as raw OS-string bytes (non-UTF-8 paths no longer
  collide; Windows display paths hash with `/` separators).
- `SearchResult::result_kind()` is derived from `matches`, so it always agrees with
  `is_whole_file_match()`.
- `SearchRequest::error_mode` is now `Option<ErrorMode>` (omitted when unset). Execution
  profiles fill only an unset mode: `batch` with no `error_mode` runs `fail_fast`, and an
  explicit `skip_errors` under `batch` is now honored (it used to be overridden). The paged
  request API and `SearchResponse::error_mode` now use the resolved mode
  (`rdump::request::resolved_error_mode`); previously the pager ignored the profile.
- A content read failure during materialization keeps the underlying error (for example
  the `io::Error`) as the cause of `SearchMaterializationError` instead of flattening it to
  text, so it is classified as an I/O failure.

- **Execution budgets are terminal and count only active time.** Exceeding
  `execution_budget_ms` stops the search once: the response is `truncated` with
  `truncation_reason: "execution_budget"` and a single `search_budget_exceeded` error, in either
  error mode (previously every remaining file produced a `search_execution` error and the
  response claimed to be complete). Idle time between continuation pages is not charged.
  Discovery (the directory walk) is now inside the budget and observes cancellation.
- Tree-sitter parsing and query matching stop at the semantic/execution deadline
  (recorded as `budget_exhausted`) instead of running to completion on adversarial files.
- Per-file errors keep their cause chain and name the file; a missing root is classified
  `invalid_request` (CLI exit 2, was 1); missing presets and config-load errors are `config`;
  cancellation is `search_cancelled`. Skipped per-file errors become error diagnostics with the
  path and root cause.
- RQL: parentheses inside quoted values no longer count toward the nesting bound (they let
  deep queries bypass it and overflow the stack). `not`/`and`/`or` need a word boundary, so
  `notes:foo` is the predicate `notes`, not `!es:foo`.
- Config presets: include depth (32), preset count (256), and expanded size (64 KiB / 1,024
  clauses) are bounded; a repository `.rdump.toml` could previously exhaust memory or the stack.
- `rdump query dialect` reads at most 10 MiB; `--context`/`context_lines` saturate instead of
  overflowing.
- Syntax highlighting falls back to plain text for lines over 4 KiB or content over 1 MiB
  (highlighting was quadratic on long lines).
- The secret-content heuristic matches a JWT shape (`eyJ…​.…`) instead of any `eyj` substring,
  which hid ordinary files containing words like `keyJson`.
- MCP:
  - searches without a budget or profile stop after 60 s
    (`RDUMP_MCP_DEFAULT_EXECUTION_BUDGET_MS`; `0` disables);
  - `notifications/cancelled` cancels the request and suppresses its response;
  - notifications are never answered, and errors for unparseable lines carry `"id": null`;
  - after stdin EOF in-flight work gets `RDUMP_MCP_SHUTDOWN_DRAIN_MS` (10 s) before it is
    cancelled;
  - a broken stdout exits 0;
  - `explain_query` preset lists are bounded;
  - the session-cache resource reports `progress_dropped`;
  - `docs/{runtime-guide,mcp-stdio-guide,stability}.md` moved into `crates/rdump-mcp/docs/` so
    the crate can be packaged.
- Release: `release.sh prepare` runs no build (the release PR's CI is the gate) and bumps
  `fuzz/Cargo.lock`; `publish` never replaces assets of an existing release, refuses one built
  from another commit, ships `SOURCE_COMMIT`, and attests build provenance. Registry proc macros
  are allow-listed at exact versions; the fuzz graph is checked by cargo-deny.
- Release: crates version in lockstep with exact internal requirements (`=X.Y.Z`).
  `scripts/release.sh prepare X.Y.Z` opens a release branch for review and
  `scripts/release.sh tag X.Y.Z` tags the merged `main`; CI publishes only tags on `main`, after
  verifying each archive's recorded SHA-256. Archives ship with `SHA256SUMS`; Windows test
  failures block tag releases.
- **Config scope.** `.rdump.toml` is read only from the search root; parent directories are no
  longer searched (a relative root such as `.` already behaved this way). The global file is
  `<platform config dir>/rdump/config.toml` (e.g. `~/.config/rdump/` on Linux);
  `<cwd>/.rdump/config.toml` is ignored with a `legacy_global_config_ignored` diagnostic, with
  no automatic migration. Config files must be regular files owned by the current user (the local
  one not a symlink), opened without blocking and re-checked after open; others are skipped with
  a diagnostic.
  Preset resolution is capped at 16 MiB in total. `preset add/remove` refuse a symlinked config
  directory and files with keys rdump does not manage, and keep the file's mode.
- **Ignore files.** rdump loads every ignore file itself (root and nested `.rdumpignore`,
  `.gitignore`, `.ignore`, `info/exclude`, the global ignore file): only regular files, opened
  without blocking (a FIFO never hangs a search), at most 1 MiB each and 2 MiB / 10,000 rules per
  search; others are skipped with a diagnostic. Precedence is unchanged.
- **CLI failure contract.** Every non-JSON format prints a one-line stderr summary when results
  are incomplete (status, error count, truncation reason, unreadable entries and default-depth
  skips; `-o` names the file as incomplete). An exhausted execution **or semantic** budget exits
  **3** in every format; unreadable entries and the default depth cap make the status
  `partial_success` (exit 0). `--output` refuses FIFOs, sockets and block devices (exit 2). A
  malformed `RDUMP_MAX_SEARCH_MILLIS` or `RDUMP_LOG_DIAGNOSTICS` exits 2 and names the
  variable. Unknown presets and
  `--language-override` values exit 2. `rdump query validate` runs the same predicate checks as a
  search. `RDUMP_TEST_CONFIG_DIR` is honored only by debug builds.
- **Terminal safety.** Control characters, Unicode bidi controls and U+2028/2029 in file names
  are escaped in `paths`, `find`, headers and all stderr messages (use JSON for exact paths);
  content is neutralized only when stdout is a terminal (not for `cat`, `-o`, or JSON, which stay
  byte-exact).
- **Secrets.** RSA, EC, DSA, OpenSSH, encrypted PKCS#8 and PGP private keys are treated as
  secret content (previously only unencrypted PKCS#8 was).
- **Semantic match modes.** `regex`/`wildcard` values are validated up front (exit 2) and
  compiled once per predicate with size and DFA limits; wildcard `?` matches one character.
  `matches:` also sets a DFA limit, and its byte ranges are exact with `\r\n` line endings.
  A semantic budget exhaustion reports `partial_success`.
- **Contracts.** Response enums (`SearchStatus`, `ErrorCode`, `SemanticSkipReason`,
  `ProgressEvent`, `ResultKind`, `PathResolution`, `SearchItem`) deserialize unknown values as
  `Unknown`, which rdump never produces and which refuses to serialize. Enums that also appear in
  requests (`OutputMode`, `ErrorMode`, `ExecutionProfile`) stay strict. Request limits and
  `SearchRequest` reject unknown fields; `Limits` read as part of a response (e.g.
  `CapabilityMetadata.default_limits`) ignores them. `limits.max_results: 0` is
  `invalid_request`. Classified errors that wrap another error display that error's own message
  (the class label appears only for a typed error with no cause) and expose it as their source,
  so `chain()` reaches an `io::Error`. `SearchMaterializationError` no longer repeats its cause.
- **Library.** `search_all_async` follows `error_mode` like `search`; the async API returns an
  error outside a Tokio runtime instead of panicking. A budget exhausted during discovery
  returns a truncated response (`execution_budget`) instead of an error. Unreadable entries and
  default-depth skips make a search `partial_success`. `ProgressEvent::Started.effective_query`
  is the effective query. docs.rs builds with all features.
- **Seventh pass.**
  - `contains:` is linear in the file size (each match re-summed every earlier line: 1.1M
    matching lines in one 10 MiB file ran for an estimated 1.7 h and ignored the budget, which is
    checked between files); its byte ranges are exact with `\r\n` endings.
  - Tree-sitter parses share a process-wide gate weighted by source bytes (10 MiB): parsing
    amplifies memory 90–450×, and four concurrent MCP searches of one 10 MiB file peaked at
    3.5 GB (1.2 GB now). A parse that waits past its deadline is reported as semantic-budget
    exhaustion, so concurrent semantic searches with tight budgets can now finish
    `partial_success`. The CLI evaluates files one at a time and is unaffected.
  - Paged searches (CLI `paths`/`json`, every MCP search) no longer walk the tree a second
    time outside the budget and cancellation (a 500 ms budget ran 4.9 s over 100k files); the
    root is canonicalized once per walk instead of once per file.
  - `RealFsSearchBackend::discover` with a root that is not canonical (a symlinked directory,
    macOS `/var`) keeps the files under it (the sixth-pass re-check dropped them all).
  - `rdump-mcp` answers `--help` and `--version` and exits 2 on any other argument (it used to
    ignore its command line, so `rdump-mcp --root /x` served every root).
  - `RDUMP_MCP_MAX_CONCURRENT_SEARCHES` is capped at 1,048,576 (`u64::MAX` crashed the server);
    `RDUMP_MAX_CONCURRENT_SEARCHES`, its fallback, is validated at startup like the
    `RDUMP_MCP_*` settings; rdump's policy variables ignore surrounding whitespace.
  - Packages: `crates/rdump/.claude/` (a developer-local settings file, present in the
    published 0.1.11) and tests that read files outside the package are excluded;
    `cargo xtask package-contents` checks this in `ci`.
  - O_NONBLOCK is set for nine more Unix targets (illumos, Solaris, Haiku, QNX, AIX, Hurd,
    Cygwin, Redox, Emscripten). On Windows a file swapped for a symlink between the check and the
    open is still read (documented; a symlink already in place is rejected).
  - Docs: the MCP README lists every tool and resource and how to install and register the
    server; the runtime guide lists every setting (including `RDUMP_MCP_ALLOWED_ROOTS`); the
    READMEs no longer claim parallel evaluation; `# Errors` sections on every fallible public
    function; `stability.md` says which payloads are open and which strict. CI: the
    `platforms` lane runs clippy on macOS and Windows (Windows failed it).
- **Eighth pass.**
  - Cancelling a search stops semantic work on the file in progress (parse and query watch the
    cancellation token, and a search waiting at the parse gate gives up): one 10 MiB file kept
    a CPU busy for about 16 s after an MCP `notifications/cancelled`; now under 0.5 s.
    `RDUMP_CANCEL_CHECK_INTERVAL` is applied (checked before every Nth candidate; default 1).
  - A thread that already holds a parse-gate permit (for example a caller keeping two
    `FileContext` trees) is admitted at once; it used to wait for itself, forever without a
    deadline.
  - The planner's preflight walk (`explain_query*`, MCP `validate_query`/`explain_query`) honours
    `execution_budget_ms` and cancellation; the two MCP tools take a search slot and run under
    the server's default budget (64 concurrent calls ran 64 unbounded walks that ignored
    cancellation). New `explain_query_with_runtime_and_cancellation`.
  - MCP errors keep rdump's error class instead of a guess from the message text (an undefined
    preset was `search_execution`, a missing root whose path contained "query" was
    `query_validation`, a broken config was not `config`); a continuation page that ran and
    failed is a search failure, not an invalid `continuation_token`; panic text is no longer
    sent to clients; unknown tools and prompts use JSON-RPC `-32602`.
  - `validate_query` reports as invalid what `search` rejects (`size:abc`, `modified:E`, a bad
    regex or glob, an unknown predicate); `rdump query validate|explain` exit 2 for them (was
    1); `rdump query explain bogus:x` exits 2.
  - A content predicate that skips a file over the 10 MiB limit makes the search
    `partial_success` with a too-large diagnostic (it reported `full_success` and silently
    matched nothing).
  - The 512-byte bound on MCP continuation tokens is checked before parsing, and the token is
    not echoed back.
  - Stats: an unreadable directory is reported once, with its path (was twice, without);
    `semaphore_wait_millis` is the wait for a search slot (it was the whole request, so any
    search over 200 ms carried a false `queue_overload` warning).
  - A missing root reads "… is not accessible: No such file …" (was "accessible.: No").
  - Error messages start lowercase and drop a trailing period (Rust API guideline C-GOOD-ERR),
    e.g. `invalid query syntax: …`, `unknown predicate: 'x'`, `failed to read …`; CLI stderr
    changes accordingly (`Error: invalid query syntax: …`). Exit codes and error codes are
    unchanged.
  - MCP `validate_query` reports a query that does not parse as `query_validation` (was
    `query_syntax`), the code `search` already used; `query_syntax` is no longer produced.
  - Docs: the runtime guide no longer claims `RDUMP_LOG_DIAGNOSTICS` and
    `RDUMP_SEARCH_CHANNEL_CAPACITY` apply to `rdump-mcp` (it reads neither).
- **CLI (sixth pass).**
  - searched files are opened without following a symlink as the last path component, and a
    candidate whose re-resolved identity is outside the root is skipped with a root-boundary
    diagnostic (a file swapped for a symlink mid-search could print a file outside the root);
  - `--root` naming a file exits 2 (`is not a directory`; was exit 1 with a config error);
  - `query explain` rejects what `search` rejects (exit 2); `lang describe` and `preset remove`
    with an unknown name exit 2 (were 1);
  - `query dialect` refuses a file that is not a regular file (a FIFO blocked forever);
  - an empty `RDUMP_MAX_SEARCH_MILLIS` means unset, as the library already read it;
  - `rdump --help` lists the exit statuses;
  - the global `ignore` file is resolved next to the global config (`RDUMP_TEST_CONFIG_DIR`
    in debug builds), not always from the platform config directory.
- **Library (sixth pass).** `search_paths` follows `error_mode` like `search` (one unreadable
  file failed the whole call under `skip_errors`). `execution_budget_ms: 0` takes the profile
  budget, as documented. A stream task that panics is classified `AsyncJoin`. `size_hint`
  upper bounds count the budget error a discovery cut yields. `RDUMP_MAX_CONCURRENT_SEARCHES`
  and `RDUMP_SEARCH_CHANNEL_CAPACITY` are capped at 1,048,576 (`usize::MAX` panicked every async
  search). `RealFsSearchBackend::read_bytes` no longer follows a leaf symlink, so library
  callers passing a symlink path to `formatter::raw::print_output` get an error.
- **Contracts (sixth pass).** `StabilityTier` and `LanguageSupportTier` are `#[non_exhaustive]`
  with a deserialize-only `Unknown`; `CapabilityMetadata.supported_outputs` and
  `execution_profiles` drop values this version does not know, so metadata from a newer server
  parses. Requests stay strict.
- **MCP (sixth pass).**
  - every request in a burst and every request queued at shutdown is answered (565 of 1,000
    pipelined requests used to get no reply): stdin reading pauses while the reply backlog is
    full and resumes after 5 s with no output, then replies are dropped and counted as
    `replies_dropped` in `rdump://docs/session-cache`;
  - numeric settings are applied exactly as startup validates them (`" 3"` passed validation
    and then meant the default).
- **MCP (fifth pass).**
  - stdin is always read, so stdin EOF and `notifications/cancelled` work at any load; up to 64
    requests run and up to 256 more (32 MiB) wait; further requests get `server_overloaded`;
    `ping` is answered immediately;
  - requests other than `initialize` and `ping` are rejected until `initialize`; request methods
    sent without an id are never executed;
  - ids must be strings or 64-bit integers; batches, a missing or wrong `jsonrpc`, and
    non-object `params` get standard JSON-RPC errors; a cancelled id can be reused at once;
  - replies larger than the 10 MiB message limit are replaced by an error;
  - `progressToken` is echoed unchanged and `progress` increases with every notification
    (`total` on the last);
  - invalid continuation tokens are `isError` tool results; panic replies carry no panic text;
  - numeric `RDUMP_MCP_*` settings that do not parse, or are `0` where zero has no meaning, fail
    startup.
- **MCP (fourth pass).**
  - a request whose id is already in flight is rejected with `invalid_request`; ids compare by
    JSON value (`1` ≠ `"1"`);
  - `notifications/cancelled` also cancels a search still waiting for a search slot and drops
    the continuation session it created;
  - after stdin EOF the drain plus 5 s grace bound holds even when the client stops reading
    stdout; unread output is abandoned;
  - `execution_budget_ms: 0` means the server default; client budgets are capped at 600000 ms
    (`RDUMP_MCP_MAX_EXECUTION_BUDGET_MS`);
  - the session cache is also bounded by `RDUMP_MCP_MAX_CACHED_SESSION_BYTES` (256 MiB); a
    larger paged search gets no `continuation_token` (rerun it with `offset`);
  - a panicking handler is answered with an internal error;
  - under `RDUMP_MCP_ALLOWED_ROOTS`, missing and disallowed roots share one error message.
- Async API: time spent waiting on a slow stream consumer no longer counts against the budget.

### Engineering baseline (Rust-OE adoption; see docs/rust-oe-decisions.md)

- Edition 2024, resolver 3, MSRV and pinned toolchain Rust 1.98.1; strict workspace lints; `cargo xtask ci`.
- cargo-deny policy; security updates for anyhow, crossbeam-epoch, and tokio; syntect no longer pulls yaml-rust/quick-xml.
- RQL parser rejects queries over 64 KiB, nested deeper than 64, or with more than 1,024 predicates (exit 2) instead of overflowing the stack.
- RQL quoted values: a backslash escapes the next character (`\"`, `\\`); consecutive operators are a syntax error instead of an internal panic.
- CLI: a closed stdout pipe exits 0 quietly; `--output` and config saves write a uniquely named
  temporary file created exclusively (never through an existing file or symlink), then rename it
  over the destination.
- Config files larger than 1 MiB are rejected before parsing.
- MCP stdio: bounded line reads, at most 64 in-flight requests, bounded progress queue, responses drained on stdin EOF.
- New cargo-fuzz target `fuzz/rql_parse`.

### Contract surface

- `#[non_exhaustive]` on `rdump_contracts::{SearchStatus, ErrorCode, SemanticSkipReason,
  ProgressEvent}` and `rdump::{SemanticSkipReason, SearchMaterializationFailureKind}`:
  downstream matches need a wildcard arm. The response enums also gain a deserialize-only
  `Unknown`, so adding a variant to them is a minor change for typed clients too.
  `ResultKind`, `PathResolution` and `SearchItem` are `#[non_exhaustive]` as well.
  `rdump::{DiagnosticKind, ContentSkipReason, ContentState}` (also `content::`) are
  `#[non_exhaustive]` too, as is `rdump::parser::PredicateKey`, so new diagnostics, skip
  reasons and predicates are minor changes.
  `SearchStatus::Failed` added.
- `rdump::evaluator` and `rdump::predicates` are `#[doc(hidden)]`: they expose tree-sitter
  types and are not covered by semver.

- Added stable search statuses, coordinate semantics, result kinds, file identity metadata, and semantic skip reasons across SDK and MCP payloads.
- Added machine-readable predicate and language-capability resources plus generated docs under `docs/generated/`.
- Added structured path metadata for machine-readable `find`/path outputs.
- Added MCP continuation tokens backed by cached server-side pages instead of client reruns.

### CLI

- Added `query reference --json`, `query why-no-results`, `query why-file`, `query dialect`, `lang matrix --json`, and `config doctor`.
- Added stable CLI invalid-query exit code `2`.
- Added JSON envelopes with explicit schema version, status, and truncation fields.

### Testing and operations

- Added generated-doc drift checks, shared support-matrix generation, and additional MCP soak coverage.
- Added release regeneration and smoke-check guidance for generated docs and binary UX.
- Sixth Rust-OE pass (CI and tests): the weekly `fuzz-smoke` lane fetches the workspace graph it
  builds offline (it could never pass); `cargo xtask toolchain-pins` checks every tool version
  the workflow installs; `cargo xtask cargo-aliases` also reads `fuzz/.cargo`; the weekly
  advisory scan covers the fuzz graph; `cargo xtask features` builds `rdump-mcp` alone; release
  binaries run `--help` before packaging (`x86_64-apple-darwin` under Rosetta). In-process tests
  no longer read the developer's global config (`[env]` in `.cargo/config.toml`, so a debug
  `cargo run` uses an empty config directory too). New tests: ignore-precedence differential
  (400 seeded trees), exact stderr text, identity re-check, MCP queue bounds, perf-budget wiring.
