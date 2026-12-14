# Output Parity

This document defines the intended audience and safety behavior of each `rdump` surface.

## CLI

`summary`
- Audience: humans, shell pipelines, quick triage
- Truncation: file count only
- Content policy: no full file contents

`matches`
- Audience: humans, editor integrations
- Truncation: per-file match count may truncate
- Content policy: match text only

`snippets`
- Audience: humans, LLM snippet retrieval
- Truncation: per-file match count and snippet byte caps may truncate
- Content policy: line-ending preserving contextual snippets

`full`
- Audience: request/MCP consumers that explicitly ask for whole-file payloads
- Truncation: explicit response-level and per-item truncation fields
- Content policy: full content when allowed, with typed content-state and truncation markers

`hunks`
- Audience: humans reading merged match regions
- Truncation: formatter-level only
- Content policy: suppressed content can be shown as placeholders

`cat`
- Audience: humans, pipes
- Truncation: none beyond content-safety policy
- Content policy: full content when allowed, placeholder notice when suppressed

`find`
- Audience: humans
- Truncation: file count only
- Content policy: metadata only

`json`
- Audience: automation
- Truncation: explicit `status`, `truncated`, `truncation_reason`, and per-item truncation fields
- Content policy: full response envelope with typed diagnostics and content-state metadata

`xml`
- Audience: LLM prompts (one `<document>` per file under `<documents>`)
- Truncation: none beyond content-safety policy and `--token-budget`; footer notes become `<note>` elements inside the root
- Tokens: each loaded document carries `tokens`, the `bytes_div_4` estimate of its text
- Content policy: full content in CDATA when allowed; withheld files are empty `<document/>` elements with `content_state`; the output is always well-formed, so file text cannot close its own `<content>`, and characters XML 1.0 forbids become U+FFFD, counted in `replaced_chars`

`outline`
- Audience: humans and agents skimming a file's shape (one `L<start>-<end>  <kind>  <signature>` line per definition)
- Truncation: signatures are cut at 512 bytes (marked `…`); `--token-budget` cuts by rendered size; a file whose outline stopped at the semantic budget says `[outline truncated]`
- Content policy: signatures only, never bodies; withheld files and languages without outline support say why (`[no outline: …]`); terminal controls in signatures are escaped
- Scope: definitions containing a match; every definition for whole-file matches or with `--outline-all` (MCP `outline_all`)

`pack`
- Audience: LLM prompts (one document holding everything: summary, tree, documents, notes, instructions)
- Truncation: `--token-budget` covers the whole pack, summary, tree and diffs included; a cut keeps a prefix of the documents, states `truncation_reason` and `files_omitted` in the summary, and is reported on stderr (exit 3 with `--fail-over-budget`)
- Diffs (`--pack-diff`): the summary states `diff_base`; a changed file's document has `status="modified"` and a `<diff base [truncated] tokens>` element (a `diff` fence in Markdown), an untracked one `status="untracked"` and no diff, and a tracked file in a repository with no commits `status="added"`. Each diff is capped at 256 KiB at a line break and all diffs at 16 MiB of `git diff` output; cut diffs are `truncated="true"` (an empty one means the total limit was reached first). The base is `--pack-diff-base`, else the query's only `changed:` value, else `worktree`
- Content policy: `--pack-content full` (file text), `snippets` (as `--format snippets`), or `outline` (as `--format outline`); withheld files are empty documents with their content state; XML packs are always well-formed (file text, file names in the tree, the query and the instructions are in CDATA or escaped); Markdown fences are longer than any backtick run in the text
- Scope: CLI `--format pack`; the library's `rdump::pack::render_pack` (the same bytes for the same inputs, plus `max_documents`, `max_body_bytes`, `max_total_bytes` and `offset`); and the MCP `pack` tool, which applies `limits` (`max_results`, `max_bytes_per_file`, `max_total_bytes` capped at 4 MiB, `max_total_tokens`) and pages with a stateless `continuation_token`. A body cut to `max_bytes_per_file` ends at a line break and its document is `truncated="true"` (`truncated` in Markdown). Library callers of `print_report_output` get the default XML pack without query, root or instructions

`--remove-comments` / `--remove-empty-lines` (xml, markdown, pack with full content)
- Comments: removed with the file's tree-sitter grammar (node kinds `comment`, `line_comment`, `block_comment`, `multiline_comment`, `html_comment`, `js_comment`, `marginalia`); comment-like text inside strings and attribute values is kept; line breaks are kept, so line numbers stay true; an inline comment between two tokens becomes a space and trailing whitespace it leaves is trimmed; a leading `#!` line stays
- Never silent: a file whose comments could not be removed (no grammar, semantic budget, parse failure) keeps its whole text, is marked `comments="kept"` in XML (`comments: kept` in pack Markdown) and is counted on stderr; removed files are `comments="removed"`
- Empty lines: empty and whitespace-only lines are dropped after comment removal; rejected with `--line-numbers`
- Budgets: tokens and `--token-budget` see the shaped text; `cat` and `json` stay byte-exact, and snippets, hunks and outlines (which point into the original text) reject both flags (exit 2)
- Library: `rdump::content::strip_comments(text, language, budget)` and `rdump::content::remove_empty_lines(text)`

## MCP

`search`
- Audience: agents and host integrations
- Truncation: explicit response status, `next_offset`, `continuation_token`, and per-item truncation flags
- Content policy: structured output follows the same safety decisions as the SDK

`predicate_catalog`, `language_matrix`, `capability_metadata`
- Audience: agents building UIs, planners, adapters
- Truncation: none expected
- Content policy: metadata only

## SDK

`search`, `search_iter`, `search_path_iter`
- Audience: library consumers
- Truncation: exposed through `SearchReport`, `SearchResponse`, or host-selected limits
- Content policy: `content_state`, diagnostics, semantic skip reasons, and snapshot metadata are first-class
