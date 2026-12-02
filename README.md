# `rdump` &mdash; The Definitive Developer's Guide to Code-Aware Search

**`rdump` is a next-generation, command-line tool for developers. It finds and processes files by combining filesystem metadata, content matching, and deep structural code analysis.**

[![Build Status](https://img.shields.io/github/actions/workflow/status/almaclaine/rdump/rdump-mcp.yml?branch=main)](https://github.com/almaclaine/rdump/actions/workflows/rdump-mcp.yml)
[![Crates.io](https://img.shields.io/crates/v/rdump.svg)](https://crates.io/crates/rdump)
[![License](https://img.shields.io/crates/l/rdump.svg)](https://crates.io/crates/rdump)

It's a developer's swiss-army knife for code discovery. It goes beyond the text-based search of tools like `grep` and `ripgrep` by using **tree-sitter** to parse your code into a syntax tree. This allows you to ask questions that are impossible for other tools to answer efficiently:

- *"Find the 'User' struct definition, but only in non-test Rust files."*
- *"Show me every call to 'console.log' in my JavaScript files with 3 lines of context."*
- *"List all React components that use the `useState` hook but are not wrapped in `React.memo`."*
- *"List all Python files larger than 10KB that import 'requests' and were modified in the last week."*

`rdump` is written in Rust for blazing-fast performance, ensuring that even complex structural queries on large codebases are executed in moments.

---

## Current CLI Quick Reference

```sh
rdump search "ext:rs & func:main" --format summary --skip-errors
rdump query explain "ext:rs & func:main"
rdump query effective --preset rust
rdump config path
rdump config show
```

- Use `--skip-errors` or `--fail-fast` to choose partial-failure behavior explicitly.
- Use `--execution-budget-ms` and `--semantic-budget-ms` to make time limits part of the supported contract.
- Use `--token-budget N` to stop output at about `N` estimated tokens (bytes ÷ 4; the first file is always shown). The cut is reported on stderr; add `--fail-over-budget` to exit 3 instead of 0. Builds with the `tokenizer` feature (`cargo install rdump --features tokenizer`) take `--token-estimator o200k` for exact `o200k_base` counts.
- Use `--time-format iso` or `--time-format utc` with `--format find` for deterministic scripting output.
- Use `--color never` as the no-highlight profile for scripting or plain-text logs.

---

## Table of Contents

1.  [**Why `rdump`?**](#1-why-rdump-a-comparative-look)
    - [The Problem with Text-Based Search](#the-problem-with-text-based-search)
    - [The `rdump` Solution: Structural Awareness](#the-rdump-solution-structural-awareness)
    - [Comparison with Other Tools](#comparison-with-other-tools)
2.  [**Architecture, Frameworks, and Libraries: A Technical Deep Dive**](#2-architecture-frameworks-and-libraries-a-technical-deep-dive)
    - [The Core Philosophy](#the-core-philosophy)
    - [Data Flow & Component Breakdown](#data-flow--component-breakdown)
3.  [**Installation**](#3-installation)
    - [With Cargo (Recommended)](#with-cargo-recommended)
    - [From Pre-compiled Binaries](#from-pre-compiled-binaries)
    - [From Source](#from-source)
4.  [**Practical Recipes for Real-World Use**](#4-practical-recipes-for-real-world-use)
    - [Code Auditing & Security](#code-auditing--security)
    - [Refactoring & Maintenance](#refactoring--maintenance)
    - [React Component Analysis](#react-component-analysis)
    - [DevOps & Automation](#devops--automation)
5.  [**The `rdump` Query Language (RQL) &mdash; A Deep Dive**](#5-the-rdump-query-language-rql--a-deep-dive)
    - [Core Concepts & Syntax](#core-concepts--syntax)
    - [Important: Always Quote Your Query!](#important-always-quote-your-query)
    - [Evaluation Order & Performance Tips](#evaluation-order--performance-tips)
    - [Predicate Reference: Metadata](#predicate-reference-metadata)
    - [Predicate Reference: Content](#predicate-reference-content)
    - [Predicate Reference: Code-Aware (Semantic)](#predicate-reference-code-aware-semantic)
    - [Predicate Reference: React-Specific](#predicate-reference-react-specific)
    - [Advanced Querying Techniques](#advanced-querying-techniques)
6.  [**Command Reference**](#6-command-reference)
    - [`rdump search`](#rdump-search)
    - [`rdump lang`](#rdump-lang)
    - [`rdump preset`](#rdump-preset)
7.  [**Output Formats: A Visual Guide**](#7-output-formats-a-visual-guide)
8.  [**Configuration**](#8-configuration)
    - [The `config.toml` File](#the-configtoml-file)
    - [The `.rdumpignore` System](#the-rdumpignore-system)
9.  [**Library Usage**](#9-library-usage)
10. [**Extending `rdump`: Adding a New Language**](#10-extending-rdump-adding-a-new-language)
11. [**Troubleshooting & FAQ**](#11-troubleshooting--faq)
12. [**Performance Benchmarks**](#12-performance-benchmarks)
13. [**Appendices**](#13-appendices)
    - [Appendix A: RQL Grammar (EBNF)](#appendix-a-rql-grammar-ebnf)
    - [Appendix B: Supported File Extensions](#appendix-b-supported-file-extensions)
    - [Appendix C: Default Ignore Patterns](#appendix-c-default-ignore-patterns)
    - [Appendix D: Performance Benchmarks](#appendix-d-performance-benchmarks)
    - [Appendix E: Comparison with Similar Tools](#appendix-e-comparison-with-similar-tools)
    - [Appendix F: Query Cookbook](#appendix-f-query-cookbook)
    - [Appendix G: Integration Examples](#appendix-g-integration-examples)
    - [Appendix H: Troubleshooting Guide](#appendix-h-troubleshooting-guide)
    - [Appendix I: Migration Guide](#appendix-i-migration-guide)
14. [**Contributing**](#14-contributing)
15. [**License**](#15-license)

---

## 1. Why `rdump`? A Comparative Look

### The Problem with Text-Based Search

For decades, developers have relied on text-based search tools like `grep`, `ack`, and `ripgrep`. These tools are phenomenal for finding literal strings and regex patterns. However, they share a fundamental limitation: **they don't understand code.** They see a file as a flat sequence of characters.

This leads to noisy and inaccurate results for code-related questions. A `grep` for `User` will find:
- The `struct User` definition.
- A variable named `NewUser`.
- A function parameter `user_permission`.
- Comments mentioning `User`.
- String literals like `"Failed to create User"`.

### The `rdump` Solution: Structural Awareness

`rdump` sees code the way a compiler does: as a structured tree of nodes. It uses the powerful `tree-sitter` library to parse source code into a Concrete Syntax Tree (CST).

This means you can ask for `struct:User`, and `rdump` will navigate the syntax tree to find **only the node representing the definition of the `User` struct**. This is a paradigm shift in code search.

### Comparison with Other Tools

| Feature | `ripgrep` / `grep` | `semgrep` | `repomix` | **`rdump`** |
| :--- | :--- | :--- | :--- | :--- |
| **Search Paradigm** | Regex / Literal Text | Abstract Semantic Patterns | Whole-repo packing selected by globs | **Metadata + Content + Code Structure** |
| **Primary Use Case**| Finding specific lines of text | Enforcing static analysis rules | Putting a whole repository into one prompt | **Selecting the code that matters, for people and agents**|
| **Speed** | Unmatched for text search | Fast for patterns | Bounded by repository size | **Very fast; optimizes by layer** |
| **Query `func:foo`** | `grep "func foo"` (noisy) | `pattern: function foo(...)` | No (globs only) | `func:foo` (precise) |
| **Query `size:>10kb`** | No | No | No (a fixed maximum file size) | `size:>10kb` (built-in) |
| **Query `hook:useState`** | `grep "useState"` (noisy) | `pattern: useState(...)` | No | `hook:useState` (precise) |
| **Combine Filters** | Possible via shell pipes | Limited | Include/ignore globs | **Natively via RQL (`&`, `|`, `!`)** |
| **Token budget** | No | No | `--token-budget` fails when over (real `o200k_base` tokenizer) | `--token-budget` cuts the output; the library and MCP page the rest (estimate by default, exact `o200k_base` with the `tokenizer` feature) |
| **Prompt-ready output** | No | No | XML, Markdown, JSON, plain; `--compress` signatures | `--format pack`, `xml`, `outline` (signatures of what matched) |
| **Changed files** | No | No | Diffs and logs as extra sections | `changed:`, `changed:staged`, `changed:<rev>` as predicates |

The tools also compose: `rdump search "ext:rs & !path:tests" --format paths | repomix --stdin` packs exactly the files an rdump query selects.

---

## 2. Architecture, Frameworks, and Libraries: A Technical Deep Dive

`rdump`'s power and simplicity are not accidental; they are the result of deliberate architectural choices and the leveraging of best-in-class libraries from the Rust ecosystem. This section details how these pieces fit together to create a performant, modular, and extensible tool.

### The Core Philosophy: A Pipeline of Composable Filters

At its heart, `rdump` is a highly optimized pipeline. It starts with a massive set of potential files and, at each stage, applies progressively more powerful (and expensive) filters to narrow down the set.

1.  **Declarative Interface:** The user experience is paramount. We define *what* we want, not *how* to get it.
2.  **Composition over Inheritance:** Functionality is built from small, single-purpose, reusable units (predicates, formatters). This avoids complex class hierarchies and makes the system easy to reason about.
3.  **Extensibility by Design:** The architecture anticipates change. Adding a new language or predicate requires adding new data/modules, not rewriting the core evaluation logic.
4.  **Performance Through Layering:** Cheap checks (metadata) are performed first to minimize the work for expensive checks (code parsing).

### Data Flow & Component Breakdown

```
[Query String] -> [1. CLI Parser (clap)] -> [2. RQL Parser (pest)] -> [AST] -> [3. Evaluator Engine] -> [Matched Files] -> [7. Formatter (syntect)] -> [Final Output]
                                                                                    |
                                                                                    V
                                                                    [4. Predicate Trait System]
                                                                                    |
                                                                                    +------> [Metadata Predicates (ignore, glob)]
                                                                                    |
                                                                                    +------> [Content Predicates (regex)]
                                                                                    |
                                                                                    +------> [6. Semantic Engine (tree-sitter)]
                                                                                    |
                                                                    [5. File Walker (ignore)]
```

#### 1. CLI Parsing: `clap`

-   **Library:** `clap` (Command Line Argument Parser)
-   **Role:** `clap` is the face of `rdump`. It provides a declarative macro-based API to define the entire CLI structure: subcommands (`search`, `lang`, `preset`), flags (`--format`, `-C`), and arguments (`<QUERY_PARTS>`). It handles automatic help generation, type-safe parsing, and validation, providing a robust entry point.

#### 2. RQL Parser: `pest`

-   **Library:** `pest` (Parser-Expressive Syntax Trees)
-   **Role:** `pest` transforms the human-readable RQL query string (e.g., `"ext:rs & (struct:User | !path:tests)"`) into a machine-readable Abstract Syntax Tree (AST). The entire grammar is defined in `src/rql.pest`, decoupling the language syntax from the Rust code that processes it. `pest` provides excellent error reporting for invalid queries.

#### 3. The Evaluator Engine

-   **Library:** Standard Rust
-   **Role:** The evaluator is the brain. It recursively walks the `AstNode` tree generated by `pest`. If it sees a `LogicalOp`, it calls itself on its children. If it sees a `Predicate`, it dispatches to the predicate system. Crucially, it performs short-circuiting (e.g., in `A & B`, if `A` is false, `B` is never evaluated), which is a key performance optimization.

#### 4. The Predicate System: Rust's Trait System

-   **Library:** Standard Rust (specifically, `trait` objects)
-   **Role:** This is the heart of `rdump`'s modularity. Each predicate (`ext`, `size`, `func`, etc.) is an independent module that implements a common `PredicateEvaluator` trait. The evaluator holds a `HashMap` registry to dynamically dispatch to the correct predicate's `evaluate()` method at runtime. This design makes adding new predicates trivial without altering the core engine.

#### 5. File Walker: `ignore`

-   **Library:** `ignore` (the file walk)
-   **Role:** A search is evaluated sequentially: one thread walks the tree with the `ignore` crate's `WalkBuilder` (which respects `.gitignore`, `.rdumpignore` and the other ignore files) and evaluates each candidate file in turn, cheapest predicates first, so expensive parsing only runs on files that survived the metadata checks.
-   **Concurrency:** Separate searches can run at the same time. The async API and the MCP server run each search on its own blocking thread, bounded by `RDUMP_MAX_CONCURRENT_SEARCHES` (MCP: `RDUMP_MCP_MAX_CONCURRENT_SEARCHES`); a single search does not use more than one core.

#### 6. The Semantic Engine: `tree-sitter`

-   **Library:** `tree-sitter` and its Rust binding.
-   **Role:** `tree-sitter` is the universal parser that powers all code-aware predicates. It takes source code text and produces a concrete syntax tree. The core semantic logic executes `tree-sitter` queries (defined in `.scm` files) against this tree, making the engine language-agnostic. A language is "supported" by providing data (a grammar and query files), not by writing new Rust code.

#### 7. The Formatter & Syntax Highlighting: `syntect`

-   **Library:** `syntect`
-   **Role:** The formatter takes the final list of matched files and hunks and presents them to the user. `syntect` uses the same syntax and theme definitions as Sublime Text, providing robust and beautiful highlighting. The `Format` enum allows `rdump` to cleanly dispatch to different printing functions based on the user's choice (e.g., `hunks`, `json`, `markdown`).

---

## 3. Installation

### With Cargo (Recommended)
If you have the Rust toolchain (`rustup`), you can install directly from Crates.io. This command will download the source, compile it, and place the binary in your Cargo home directory.
```sh
cargo install rdump
```

### With cargo-binstall
[`cargo binstall`](https://github.com/cargo-bins/cargo-binstall) downloads the release archive for your platform instead of compiling (Linux x86_64, macOS, Windows x86_64; other targets fall back to building):
```sh
cargo binstall rdump rdump-mcp
```

### From Pre-compiled Binaries
Pre-compiled binaries for Linux, macOS, and Windows are available on the [**GitHub Releases**](https://github.com/almaclaine/rdump/releases) page. Download the appropriate archive, extract the `rdump` executable, and place it in a directory on your system's `PATH`.

### From Source
To build `rdump` from source, you'll need `git` and the Rust toolchain.

```sh
git clone https://github.com/almaclaine/rdump.git
cd rdump
cargo build --release
# The executable will be at ./target/release/rdump
./target/release/rdump --help
```

### As an MCP server (Claude Code and other agents)
`rdump-mcp` exposes `search`, `pack` (one prompt-ready document per call, paged with a continuation token), `validate_query`, `explain_query` and the language and predicate catalogs over MCP (stdio).

```sh
cargo install rdump-mcp
claude mcp add rdump -e RDUMP_MCP_ALLOWED_ROOTS="$PWD" -- rdump-mcp
```

Other hosts take `{ "mcpServers": { "rdump": { "command": "rdump-mcp" } } }`. `RDUMP_MCP_ALLOWED_ROOTS` limits which directories a client may search; without it, a client can read anything the server process can (see `crates/rdump-mcp/README.md`).
---

## 4. Practical Recipes for Real-World Use

### Code Auditing & Security

-   **Find potential hardcoded secrets, ignoring test data:**
    ```sh
    rdump search "str:/[A-Za-z0-9_\\-]{20,}/ & !path:test"
    ```
-   **Locate all disabled or skipped tests:**
    ```sh
    rdump search "(comment:ignore | comment:skip) & name:*test*"
    ```
-   **Find all raw SQL queries that are not in a `db` or `repository` package:**
    ```sh
    rdump search "str:/SELECT.*FROM/ & !(path:/db/ | path:/repository/)"
    ```

### Refactoring & Maintenance

-   **Find all call sites of a function to analyze its usage before changing its signature:**
    ```sh
    rdump search "call:process_payment" --format hunks -C 3
    ```
-   **Identify "god files" that might need to be broken up:**
    List Go files over 50KB.
    ```sh
    rdump search "ext:go & size:>50kb" --format find
    ```
-   **Clean up dead code:** Find functions that have no corresponding calls within the project.
    ```sh
    # This is a two-step process, but rdump helps find the candidates
    rdump search "ext:py & func:." --format json > funcs.json
    # Then, a script could check which function names from funcs.json are never found with a `call:` query.
    ```

### React Component Analysis

-   **Find all React components using `useState` but not `useCallback`, which could indicate performance issues:**
    ```sh
    rdump search "ext:tsx & hook:useState & !hook:useCallback"
    ```
-   **List all custom hooks defined in the project:**
    ```sh
    rdump search "customhook:." --format hunks
    ```
-   **Find all usages of a specific component, e.g., `<Button>`, that are missing a `disabled` prop:**
    ```sh
    rdump search "element:Button & !prop:disabled"
    ```

### DevOps & Automation

-   **Find all Dockerfiles that don't pin to a specific image digest:**
    ```sh
    rdump search "name:Dockerfile & !contains:/@sha256:/"
    ```
-   **List all TOML configuration files larger than 1KB that have been changed in the last 2 days:**
    ```sh
    rdump search "ext:toml & size:>1kb & modified:>2d" --format find
    ```
-   **Pipe files to another command:** Delete all `.tmp` files older than a week.
    ```sh
    rdump search "ext:tmp & modified:<7d" --format paths | xargs rm -v
    ```
-   **Review only what a branch changed:** Rust files that differ from `main`, including uncommitted and untracked work.
    ```sh
    rdump search "changed:main & ext:rs" --format paths
    ```

---

## 5. The `rdump` Query Language (RQL) &mdash; A Deep Dive

### Core Concepts & Syntax

-   **Predicates:** The building block of RQL is the `key:value` pair (e.g., `ext:rs`).
-   **Operators:** Combine predicates with `&` (or `and`), `|` (or `or`).
-   **Negation:** `!` (or `not`) negates a predicate or group (e.g., `!ext:md`).
-   **Grouping:** `()` controls the order of operations (e.g., `ext:rs & (contains:foo | contains:bar)`).
-   **Quoting:** Use `'` or `"` for values with spaces or special characters (e.g., `contains:'fn main()'`).

### Important: Always Quote Your Query!

Your shell (Bash, Zsh, etc.) interprets characters like `&` and `|` before `rdump` does. To prevent errors, **always wrap your entire query in double quotes**.

-   **INCORRECT:** `rdump ext:rs & contains:foo`
    -   The shell tries to run `rdump ext:rs` in the background. This is not what you want.
-   **INCORRECT:** `rdump ext:rs && contains:foo`
    -   `rdump` doesn't understand the `&&` operator. Its operator is a single `&`.
-   **CORRECT:** `rdump search "ext:rs & contains:foo"`
    -   The shell passes the entire string `"ext:rs & contains:foo"` as a single argument to `rdump`, which can then parse it correctly.

### Evaluation Order & Performance Tips

`rdump` is fast, but you can make it even faster by writing efficient queries. The key is to **eliminate the most files with the cheapest predicates first.**

-   **GOOD:** `ext:rs & struct:User`
    -   *Fast.* `rdump` first finds all `.rs` files (very cheap), then runs the expensive `struct` parser only on that small subset.
-   **BAD:** `struct:User & ext:rs`
    -   *Slow.* While `rdump`'s engine is smart enough to likely re-order this during pre-filtering, writing it this way is logically less efficient. It implies parsing every file to look for a struct, then checking its extension.
-   **BEST:** `path:models/ & ext:rs & struct:User`
    -   *Blazing fast.* The search space is narrowed by path, then extension, before any files are even opened.

**Golden Rule:** Always lead with `path:`, `in:`, `name:`, or `ext:` if you can.

### Predicate Reference: Metadata

| Key | Example | Description |
| :--- | :--- | :--- |
| `ext` | `ext:ts` | Matches file extension. Case-insensitive. |
| `name`| `name:"*_test.go"` | Matches filename (basename) against a case-insensitive glob pattern. |
| `path`| `path:src/api` | Matches if the substring appears anywhere in the full path. Supports glob patterns. |
| `in` | `in:"src/api"` | Matches if a file is in the *exact* directory `src/api`. Not recursive. |
| `in` | `in:"src/**"` | With a glob, matches files recursively under `src`. |
| `size`| `size:>=10kb` | Filters by size. Operators: `>`, `<`, `=`. Units: `b`, `kb`, `mb`, `gb`. |
| `modified`| `modified:>2d` | Filters by modification time. `>2d`: changed within the last 2 days (newer than now − 2d); `<2d`: older than that; `=` matches a date. Units: `s`, `m`, `h`, `d`, `w`, `y`. Absolute values (`2024-03-15`, `"2024-03-15 12:00:00"`) are local times in the system time zone (`TZ`, else the system setting; an unknown `TZ` means UTC); a time that falls in a DST gap or repeats in a fold is rejected. |
| `changed`| `changed:main` | Files git reports as changed. `changed:worktree` (or `changed:""`): differs from `HEAD` in the index or working tree, plus untracked files that are not ignored (in a repository with no commits, every tracked and untracked file). `changed:staged`: the index against `HEAD`. Any other value is a revision (`HEAD~3`, `main`, a commit id): the working tree against that commit, plus untracked files. Deleted files are not listed, since there is nothing to read. A branch named `staged` or `worktree` is written `refs/heads/staged`. Needs `git` on `PATH` and a search root inside a git work tree; otherwise the query is rejected (`query_validation`, exit 2). Only queries that use `changed:` run git. |

### Predicate Reference: Content

| Key | Example | Description |
| :--- | :--- | :--- |
| `contains` | `contains:"// HACK"` | Case-insensitive literal substring search. |
| `matches` | `matches:"\\w+_SECRET"` | Case-sensitive regex search on file content. |

### Predicate Reference: Code-Aware (Semantic)

This is a general list. Use `rdump lang list` and `rdump lang describe <language>` to see what's available for a specific language.

| Key | Example | Description | Supported In |
| :--- | :--- | :--- | :--- |
| `def` | `def:User` | Finds where a name is defined, whatever the kind: every function, class, struct, enum, trait, interface, protocol, object, type, module and macro the language's other predicates find (not `impl` blocks). HTML (any tag), CSS (selectors, `@keyframes` names and custom properties) and SQL (created objects) keep their own meaning. | All |
| `func`| `func:get_user` | Finds a function or method definition. | All except CSS, HTML |
| `import`| `import:serde` | Finds an import/use/require/include statement (SQL: any reference to the object). | All |
| `call`| `call:println` | Finds a call site by the callee's name. | All except HTML |
| `struct`| `struct:Point` | Finds a `struct` definition. | Rust, Go, C, C++, C#, Swift, Zig |
| `class`| `class:ApiHandler`| Finds a `class` definition. | Python, JS, TS, React, Java, C#, C++, PHP, Ruby, Scala, Swift, Haskell, OCaml |
| `enum`| `enum:Status` | Finds an `enum` definition. | Rust, TS, React, Java, C, C++, C#, PHP, Scala, Swift, Zig |
| `trait` | `trait:Runnable` | Finds a `trait` definition. | Rust, PHP, Scala |
| `impl` | `impl:User` | Finds an `impl` block (Elixir: `defimpl`). | Rust, Elixir |
| `type` | `type:UserID` | Finds a type alias or type definition. | Rust, Python, TS, React, Go, C, C++, C#, Scala, Swift, Haskell, OCaml, SQL, Zig |
| `interface`| `interface:Serializable`| Finds an `interface` definition. | TS, React, Go, Java, C#, PHP |
| `module` | `module:Auth` | Finds a module, namespace or package declaration. | Rust, C++, C#, Java, Elixir, Haskell, OCaml, PHP, Ruby, TypeScript, React |
| `protocol` | `protocol:Codable` | Finds a protocol definition. | Swift, Elixir |
| `object` | `object:Config` | Finds an `object` definition. | Scala |
| `macro` | `macro:println` | Finds a macro definition. | Rust, C, C++, Elixir |
| `comment`| `comment:TODO` | Finds text within any comment node. | All |
| `str` | `str:"api_key"` | Finds text within any string literal node. | All |

### Predicate Reference: React-Specific

For files with `.jsx` and `.tsx` extensions. These files also support every TypeScript predicate (`def`, `func`, `class`, `interface`, `type`, `enum`, `import`, `call`, `comment`, `str`).

| Key | Example | Description |
| :--- | :--- | :--- |
| `component` | `component:App` | Finds a React component definition: a function or function value with a capitalized name, a `memo`/`forwardRef`-wrapped component, or a class extending `Component`/`PureComponent`. |
| `element` | `element:div` | Finds a JSX element tag (e.g., `div`, `MyComponent`). |
| `hook` | `hook:useState` | Finds a hook call: `use(...)` or `useX(...)`, also through a member (`React.useState`); `users()` is not a hook, and neither is a `.use(...)` method other than `React.use` (`app.use(middleware)`). |
| `customhook`| `customhook:useAuth`| Finds the *definition* of a custom hook. |
| `prop` | `prop:onClick` | Finds a prop being passed to a JSX element. |

### Advanced Querying Techniques

-   **The "Match Any" Wildcard:** Using a single dot `.` as a value for a semantic predicate means "match any value".
    -   `rdump search "ext:rs & struct:."` &mdash; Find all Rust files that contain **any** struct definition.
    -   `rdump search "ext:py & !import:."` &mdash; Find all Python files that have **no** import statements.

-   **Searching for Absence:** The `!` operator is very powerful when combined with the wildcard.
    -   `rdump search "ext:js & !func:."` &mdash; Find JavaScript files that contain no functions (e.g., pure data/config files).

-   **Negating Groups:** Find Rust files that are *not* in the `tests` or `benches` directory.
    ```sh
    rdump search "ext:rs & !(path:tests/ | path:benches/)"
    ```

---

## 6. Command Reference

### `rdump search`
The primary command. Always name it: `rdump search "ext:rs"` (there is no default subcommand).

**Usage:** `rdump search [OPTIONS] <QUERY_PARTS>...`

**Options:**

| Flag | Alias | Description |
| :--- | :--- | :--- |
| `--format <FORMAT>` | | Sets the output format. See [Output Formats](#7-output-formats-a-visual-guide). |
| `--context <LINES>` | `-C` | Includes `<LINES>` of context around matches in `hunks` format. |
| `--preset <NAME>` | `-p` | Uses a saved query preset. Can be specified multiple times. |
| `--no-ignore` | | Disables all ignore logic (.gitignore, etc.). Searches everything. |
| `--hidden` | | Includes hidden files and directories (those starting with `.`). |
| `--root <PATH>` | `-r` | The directory to start searching from. Defaults to the current directory. |
| `--output <PATH>` | `-o` | Writes output to a file instead of the console. |
| `--find` | | Shorthand for `--format=find`. |
| `--line-numbers` | | Shows line numbers. |
| `--token-budget <TOKENS>` | | Stops output once about `TOKENS` tokens are written (counted with `--token-estimator`, bytes ÷ 4 by default, on the rendered output; `--format json` counts the results' text). The first file is always shown; a cut is reported on stderr. |
| `--fail-over-budget` | | Exits with status 3 when `--token-budget` cut the results. Requires `--token-budget`. |
| `--token-estimator <bytes\|o200k>` | | How token counts and `--token-budget` are measured: `bytes` (default, UTF-8 bytes ÷ 4) or `o200k` (exact `o200k_base` BPE counts; needs a build with the `tokenizer` feature, exit 2 otherwise). |
| `--outline-all` | | With `--format outline` (or `--format pack --pack-content outline`), lists every definition in each matched file, not only those containing a match. |
| `--pack-style <STYLE>` | | With `--format pack`: `xml` (default) or `markdown`. |
| `--pack-content <CONTENT>` | | With `--format pack`: what each document holds, `full` (default), `snippets` (`-C` sets context lines) or `outline`. |
| `--pack-tree <TREE>` | | With `--format pack`: `matched` (default, a tree of the matched files) or `none`. |
| `--pack-instructions <FILE>` | | With `--format pack`: appends `FILE`'s text as instructions. Must be a UTF-8 regular file of at most 1 MiB (a symlink to one is followed); anything else exits 2 before searching. |
| `--pack-diff` | | With `--format pack`: each changed file's document carries its `git diff` (`<diff base truncated tokens>` in XML, a `diff` fence in Markdown) and a `status` (`modified`, `untracked`: no diff, the content is the change; `added`: a repository with no commits). One file's diff is capped at 256 KiB and all diffs at 16 MiB (cut diffs are marked `truncated`); `--token-budget` counts diff text. Needs a git work tree (exit 2 otherwise). |
| `--remove-comments` | | With `--format xml`, `markdown`, or `pack` (full content): removes comments using each file's tree-sitter grammar. Strings are untouched, line breaks are kept (line numbers stay true), and a leading `#!` line stays. A file whose language has no grammar, whose parse runs out of `--semantic-budget-ms`, or fails, keeps its text: XML marks it `comments="kept"` (`"removed"` otherwise), pack Markdown says `comments: kept`, and stderr sums them up. `--token-budget` counts the shaped text. Other formats exit 2. |
| `--remove-empty-lines` | | With the same formats: drops empty and whitespace-only lines. Not with `--line-numbers` (exit 2), whose numbers would no longer be the file's. |
| `--pack-diff-base <BASE>` | | With `--pack-diff`: `worktree` (index and working tree against `HEAD`), `staged` (index against `HEAD`), or a revision (working tree against it). Default: the scope of the query's `changed:` value when it has exactly one, else `worktree`. Validated like `changed:` values. |
| `--color <WHEN>` | | When to use syntax highlighting. `always`, `never`, or `auto`. |
| `--help` | `-h` | Displays help information. |
| `--version` | `-V` | Displays version information. |

### `rdump lang`
Inspects supported languages and their available predicates.

**Usage:** `rdump lang [COMMAND]`

**Commands:**

-   `list` (Default): Lists all supported languages and their file extensions.
-   `describe <LANGUAGE>`: Shows all available metadata, content, and semantic predicates for a given language.

### `rdump preset`
Manages saved query shortcuts in your global config file.

**Usage:** `rdump preset [COMMAND]`

**Commands:**

-   `list`: Shows all saved presets.
-   `add <NAME> <QUERY>`: Creates or updates a preset.
-   `remove <NAME>`: Deletes a preset.

---

## 7. Output Formats: A Visual Guide

| Format | Description |
| :--- | :--- |
| `hunks` | **(Default)** Shows only the matching code blocks, with optional context. Highlights matches. |
| `markdown`| Wraps results in Markdown with file headers and fenced code blocks. |
| `json` | Machine-readable JSON output with file paths and content. |
| `xml` | `<documents>` with one `<document>` per file (path, language, match count, estimated tokens) and the text in CDATA, laid out for LLM prompts. Always well-formed: a file cannot close its own `<content>`, and characters XML 1.0 forbids become U+FFFD (counted in `replaced_chars`). |
| `outline` | Definition signatures without bodies, one `L<start>-<end>  <kind>  <signature>` line per definition under a `File:` header: the definitions that contain a match (a `func:` match lists that function and the class or `impl` around it), or every definition for a whole-file match or with `--outline-all`. Support per language is shown by `rdump lang describe` (`signatures`, `partial`, or `none`). |
| `pack` | One prompt-ready document: a summary (query, root, file count, bytes, estimated tokens of the whole pack, status and truncation), a tree of the matched files, one document per result, notes, and `--pack-instructions` text, as XML (`<pack>`, default; documents as in `xml`) or Markdown (`--pack-style markdown`; fences are longer than any backtick run in the text). `--pack-content full|snippets|outline` picks what each document holds; `--pack-tree none` drops the tree. `--pack-diff` adds each changed file's git diff. `--token-budget` covers the whole pack. |
| `paths` | A simple, newline-separated list of matching file paths. Perfect for piping. |
| `cat` | Concatenated content of all matching files, with optional highlighting. |
| `find` | `ls -l`-style output with permissions, size, modified date, and path. |

---

## 8. Configuration

### The `config.toml` File
`rdump` merges settings from a global and a local config file. Local settings override global ones.

- **Global config:** `rdump/config.toml` in the platform config directory (`~/.config/rdump/` on Linux, `~/Library/Application Support/rdump/` on macOS, `%APPDATA%\rdump\` on Windows; `rdump config path` prints it).
- **Local config:** `.rdump.toml` at the search root only (parent directories are not searched). Config files must be regular files owned by you.

The primary use is for `presets`:
```toml
# In the global config (`rdump config path`)
[presets]
rust-src = "ext:rs & !path:tests/"
js-check = "ext:js | ext:jsx"

# In ./my-project/.rdump.toml
[presets]
# Overrides the global preset for this project only
rust-src = "ext:rs & path:src/ & !path:tests/"
```

### The `.rdumpignore` System
`rdump` respects directory ignore files to provide fast, relevant results. The ignore rules are applied with the following precedence, from lowest to highest:

1.  **`rdump`'s built-in default ignores** (e.g., `target/`, `node_modules/`, `.git/`).
2.  **Global gitignore:** Your user-level git ignore file.
3.  **Project `.gitignore` files:** Found in the repository.
4.  **Project `.rdumpignore` files:** These have the highest precedence. You can use a `.rdumpignore` file to *un-ignore* a file that was excluded by a `.gitignore` file (e.g., by adding `!/path/to/file.log`).

---

### The `.rdumpignore` System
`rdump` respects directory ignore files to provide fast, relevant results. The ignore rules are applied with the following precedence, from lowest to highest:

1.  **`rdump`'s built-in default ignores** (e.g., `target/`, `node_modules/`, `.git/`).
2.  **Global gitignore:** Your user-level git ignore file.
3.  **Project `.gitignore` files:** Found in the repository.
4.  **Project `.rdumpignore` files:** These have the highest precedence. You can use a `.rdumpignore` file to *un-ignore* a file that was excluded by a `.gitignore` file (e.g., by adding `!/path/to/file.log`).

---

## 9. Library Usage

`rdump` can be embedded as a Rust library. These examples are self-contained and use a temp directory for isolation.

### Installation

```toml
[dependencies]
rdump = "0.2"
tempfile = "3" # for the examples below
```

### Quick Start

```rust
use rdump::{search, SearchOptions};
use tempfile::tempdir;

fn main() -> anyhow::Result<()> {
    let dir = tempdir()?;
    std::fs::write(dir.path().join("main.rs"), "fn main() {}")?;

    let results = search(
        "ext:rs & func:main",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )?;

    println!("Found {} files", results.len());
    Ok(())
}
```

### Streaming API (memory-efficient)

```rust
use rdump::{search_iter, SearchOptions};
use tempfile::tempdir;

fn main() -> anyhow::Result<()> {
    let dir = tempdir()?;
    std::fs::write(dir.path().join("lib.rs"), "fn helper() {}")?;

    let iter = search_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )?;

    for result in iter.take(2) {
        let result = result?;
        println!("{} ({} bytes)", result.path.display(), result.content.len());
    }
    Ok(())
}
```

### Search Options

```rust
use rdump::{search, SearchOptions};
use std::path::PathBuf;
use tempfile::tempdir;

fn main() -> anyhow::Result<()> {
    let dir = tempdir()?;
    std::fs::write(dir.path().join("main.rs"), "fn main() {}")?;

    let options = SearchOptions {
        root: dir.path().to_path_buf(),
        hidden: true,
        no_ignore: false,
        max_depth: Some(5),
        sql_dialect: None,
        // Every other field keeps its default; presets come from your config files.
        ..Default::default()
    };

    let results = search("func:main", options)?;
    println!("Matches: {}", results.len());
    Ok(())
}
```

### Custom Backends and Virtual Workspaces

`rdump` can also run against a caller-supplied backend instead of the default host filesystem runtime:

```rust
use rdump::{SearchOptions, SearchRuntime};
use std::sync::Arc;

fn build_runtime() -> SearchRuntime {
    SearchRuntime::with_backend(Arc::new(rdump::RealFsSearchBackend))
}

fn run_search() -> anyhow::Result<usize> {
    let runtime = build_runtime();
    let report = runtime.search_with_stats(
        "ext:rs",
        &SearchOptions {
            root: ".".into(),
            ..Default::default()
        },
    )?;
    Ok(report.results.len())
}
```

External adapters can implement `SearchBackend` and pass the resulting runtime through `search_*_with_runtime(...)`, `execute_search_request_with_runtime(...)`, or MCP server constructors.

### Working with Results

```rust
use rdump::{search, SearchOptions};
use tempfile::tempdir;

fn main() -> anyhow::Result<()> {
    let dir = tempdir()?;
    std::fs::write(dir.path().join("main.rs"), "fn main() {}")?;

    let results = search(
        "func:main",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )?;

    for result in &results {
        if result.is_whole_file_match() {
            println!("{}: whole file match", result.path.display());
            continue;
        }
        for m in &result.matches {
            println!(
                "{}:{}:{}",
                result.path.display(),
                m.start_line,
                m.first_line()
            );
        }
    }
    Ok(())
}
```

### Custom Renderers

`rdump::render::Renderer` turns a contract `SearchResponse` (from `execute_search_request`) into
bytes, so a format of your own does not depend on the CLI's formatter internals. Two are built in:
`JsonRenderer` (the response as `--format json` prints it) and `XmlRenderer` (one `<document>` per
result, always well-formed). The trait is object safe (`Box<dyn Renderer>`) and meant to be
implemented; the module docs have a complete example that prints `path<TAB>tokens`.

### Error Handling Patterns

```rust
use rdump::{search_iter, SearchOptions};
use tempfile::tempdir;

fn main() -> anyhow::Result<()> {
    let dir = tempdir()?;
    std::fs::write(dir.path().join("main.rs"), "fn main() {}")?;

    let iter = search_iter(
        "ext:rs",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )?;

    let mut ok = Vec::new();
    let mut errs = Vec::new();
    for item in iter {
        match item {
            Ok(r) => ok.push(r),
            Err(e) => errs.push(e),
        }
    }
    println!("ok: {}, errors: {}", ok.len(), errs.len());
    Ok(())
}
```

### Async Support

Enable the `async` feature for a Tokio-based API: `search_async` streams results with
backpressure and `search_all_async` collects them (it follows `error_mode` exactly like
`search`). Both must run inside a Tokio runtime.

```toml
[dependencies]
rdump = { version = "0.2", features = ["async"] }
```

```rust
use rdump::{search_all_async, SearchOptions};
use tempfile::tempdir;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let dir = tempdir()?;
    std::fs::write(dir.path().join("main.rs"), "fn main() {}")?;

    let results = search_all_async(
        "func:main",
        SearchOptions {
            root: dir.path().to_path_buf(),
            ..Default::default()
        },
    )
    .await?;

    println!("Found {}", results.len());
    Ok(())
}
```

Without the feature, call the synchronous API from `tokio::task::spawn_blocking`.

### Query Language Reference (Core Predicates)

| Predicate | Description | Example |
|-----------|-------------|---------|
| `ext:` | File extension | `ext:rs` |
| `name:` | File name glob | `name:*test*.rs` |
| `path:` | Substring in path | `path:src/lib` |
| `size:` | File size | `size:>10kb` |
| `modified:` | Modified time | `modified:<2d` |
| `changed:` | Changed in git (`worktree`, `staged`, or a revision) | `changed:main` |
| `contains:` | Literal content | `contains:"TODO"` |
| `matches:` | Regex content | `matches:"fn [a-z_]+"` |
| `func:` | Function or method | `func:main` |
| `class:`/`struct:` | Type definitions | `struct:User` |
| `call:` | Function/method call | `call:process` |
| `import:` | Imports/uses | `import:serde` |
| `hook:` | React hook | `hook:useState` |
| `customhook:` | Custom React hook | `customhook:useAuth` |

Combine with `&`, `|`, `!`, and parentheses: `ext:rs & (func:new | func:default)`.

### Links
- Rustdoc: run `cargo doc --open` locally; docs.rs after publish
- Examples: `examples/basic_search.rs`, `examples/streaming_search.rs`

---

## 10. Extending `rdump`: Adding a New Language

Adding support for a new language is possible if there is a tree-sitter grammar available for it. This involves:
1.  Adding the `tree-sitter-` grammar crate as a dependency in `Cargo.toml`.
2.  Creating a new module in `src/predicates/code_aware/profiles/` (e.g., `lua.rs`).
3.  In that file, defining a `create_lua_profile` function that returns a `LanguageProfile`. This involves writing tree-sitter queries as strings to capture semantic nodes (e.g., `(function_declaration) @match`).
4.  Registering the new profile in `src/predicates/code_aware/profiles/mod.rs`.
5.  Recompiling.

---

## 11. Troubleshooting & FAQ
- **Q: My query is slow! Why?**
    - A: You are likely starting with an expensive predicate like `contains` or a semantic one. Always try to filter by `ext:`, `path:`, or `name:` first to reduce the number of files that need to be read and parsed.
- **Q: `rdump` isn't finding a file I know is there.**
    - A: It's probably being ignored by a `.gitignore` or default pattern. Run your query with `--no-ignore` to confirm. If it appears, add a rule like `!path/to/your/file` to a `.rdumpignore` file.
- **Q: I'm getting a `command not found` error in my shell.**
    - A: You forgot to wrap your query in quotes. See [Important: Always Quote Your Query!](#important-always-quote-your-query).

---

## 12. Performance Benchmarks
(Illustrative) `rdump` is designed for accuracy and expressiveness, but it's still fast. On a large codebase (e.g., the Linux kernel):
- `ripgrep "some_string"`: ~0.1s
- `rdump search "contains:some_string"`: ~0.5s
- `rdump search "ext:c & func:some_func"`: ~2.0s

`rdump` will never beat `ripgrep` on raw text search, but `ripgrep` can't do structural search at all. The power of `rdump` is combining these search paradigms.

---

## 13. Appendices

### Appendix A: RQL Grammar (EBNF)

```ebnf
query     = expr ;
expr      = term { ('|' | 'or') term } ;
term      = factor { ('&' | 'and') factor } ;
factor    = '!' factor | '(' expr ')' | predicate ;
predicate = key ':' value ;
key       = identifier ;
value     = quoted_string | identifier | pattern ;
```

### Appendix B: Supported File Extensions

| Language | Extensions |
|----------|------------|
| Rust | `.rs` |
| Python | `.py`, `.pyi`, `.pyw` |
| Ruby | `.rb`, `.rake`, `.gemspec`, `.ru` |
| JavaScript | `.js`, `.mjs`, `.cjs`, `.jsx` |
| TypeScript | `.ts`, `.tsx`, `.mts`, `.cts` |
| Go | `.go` |
| Java | `.java` |

### Appendix C: Default Ignore Patterns

```gitignore
# Version control
.git/
.svn/
.hg/

# Dependencies
node_modules/
vendor/
target/

# Build outputs
build/
dist/
out/

# IDE
.idea/
.vscode/
*.swp
*~

# OS
.DS_Store
Thumbs.db
```

### Appendix D: Performance Benchmarks

Benchmarked on: MacBook Pro M1, 16GB RAM, SSD

**Linux Kernel (75K files, 1.2GB):**
| Query | Time |
|-------|------|
| `ext:c` | 0.3s |
| `ext:c & size:>10kb` | 0.4s |
| `ext:c & contains:printk` | 2.1s |
| `ext:c & func:init` | 4.8s |

**Medium Project (5K files, 50MB):**
| Query | Time |
|-------|------|
| `ext:rs` | 0.1s |
| `ext:rs & struct:Config` | 0.8s |
| `ext:rs & (impl:. | trait:.)` | 1.2s |

### Appendix E: Comparison with Similar Tools

**vs ripgrep:**
- rdump adds metadata filtering (size, modified)
- rdump adds semantic code search
- rdump provides structured output (JSON, Markdown)
- ripgrep is faster for pure text search

**vs semgrep:**
- rdump focuses on search, semgrep on linting
- rdump has simpler query language
- rdump includes metadata filtering
- semgrep has deeper semantic analysis

**vs grep + find:**
- rdump combines both in single tool
- rdump has simpler, more expressive syntax
- rdump provides parallel execution
- rdump understands code structure

### Appendix F: Query Cookbook

#### Finding Code Patterns

```bash
# Find all singleton implementations
rdump search "ext:rs & (contains:static & contains:Mutex) | contains:lazy_static"

# Find all error handling
rdump search "ext:rs & (contains:Result | contains:Option | contains:anyhow)"

# Find async functions
rdump search "ext:rs & contains:async fn"

# Find all pub functions
rdump search "ext:rs & matches:'pub\\s+(async\\s+)?fn'"

# Find functions with too many parameters
rdump search "ext:rs & matches:'fn\\s+\\w+\\s*\\([^)]{100,}\\)'"
```

#### Code Quality Checks

```bash
# Find TODOs with assignees
rdump search "matches:'TODO\\([^)]+\\)' & comment:TODO"

# Find magic numbers
rdump search "ext:rs & matches:'[^0-9][0-9]{4,}[^0-9]' & !path:test"

# Find long lines (>120 chars)
rdump search "matches:'^.{120,}$'" --format=hunks

# Find duplicated string literals
rdump search "str:'error' & !path:test" --format=hunks

# Find files with no documentation
rdump search "ext:rs & !contains://! & !contains:///  & func:pub"
```

#### Security Audits

```bash
# Find potential SQL injection
rdump search "contains:format! & contains:SELECT"

# Find hardcoded credentials
rdump search "str:password | str:secret | str:api_key"

# Find uses of unsafe
rdump search "ext:rs & contains:unsafe"

# Find panic points
rdump search "ext:rs & (contains:panic! | contains:unwrap() | contains:expect()"

# Find external command execution
rdump search "ext:py & (import:subprocess | import:os & contains:system)"
```

#### Refactoring Helpers

```bash
# Find all implementations of a trait
rdump search "ext:rs & impl:Serialize"

# Find all callers of a function
rdump search "call:deprecated_function"

# Find unused imports (candidates)
rdump search "ext:rs & import:regex" --format=paths | while read f; do
  if ! grep -q 'Regex\|regex::' "$f"; then echo "$f"; fi
done

# Find large functions (by line count in hunk)
rdump search "ext:rs & func:." --format=hunks | awk '/^---/{if(c>50)print f;f=$2;c=0}{c++}'
```

#### Documentation Generation

```bash
# Extract all public API
rdump search "ext:rs & (contains:pub fn | contains:pub struct | contains:pub enum)"

# Find all examples in documentation
rdump search "ext:rs & contains:/// # Example"

# List all modules
rdump search "name:mod.rs | name:lib.rs" --format=paths

# Find all feature flags
rdump search "ext:rs & contains:#[cfg(feature"
```

#### Performance Analysis

```bash
# Find potential N+1 queries
rdump search "ext:rs & (contains:for & contains:.await)"

# Find blocking calls in async context
rdump search "ext:rs & contains:async & (contains:std::fs | contains:std::net)"

# Find clone() usage (potential optimization)
rdump search "ext:rs & contains:.clone()" --format=hunks -C 2

# Find allocations in hot paths
rdump search "path:src/core & (contains:Vec::new | contains:String::new | contains:Box::new)"
```

### Appendix G: Integration Examples

#### Shell Scripts

**Batch processing with xargs:**
```bash
# Format all Rust files that contain TODO
rdump search "ext:rs & comment:TODO" --format=paths | xargs rustfmt

# Delete all generated files
rdump search "name:*.generated.*" --format=paths | xargs rm -v

# Count lines in matching files
rdump search "ext:py & path:src/" --format=paths | xargs wc -l
```

**Using with git:**
```bash
# Find TODOs in staged files
git diff --cached --name-only | xargs -I {} rdump search "path:{}" --format=hunks

# Search only tracked files
git ls-files | xargs -I {} rdump search "path:{} & contains:FIXME"

# Find changes in specific functions
rdump search "func:handle_request" --format=paths | xargs git log --oneline --
```

**Combining with other tools:**
```bash
# Syntax check all matching files
rdump search "ext:py & modified:>1d" --format=paths | xargs python -m py_compile

# Run tests for modified modules
rdump search "ext:rs & modified:>1h & path:src/" --format=paths | \
  sed 's|src/|tests/|;s|\\.rs|_test.rs|' | xargs cargo test

# Generate documentation index
rdump search "ext:md & path:docs/" --format=json | \
  jq -r '.[].path' | sort | sed 's|^|* |'
```

#### CI/CD Integration

**GitHub Actions:**
```yaml
name: Code Quality
on: [push, pull_request]
jobs:
  quality:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: Install rdump
        run: cargo install rdump

      - name: Check for TODOs in production code
        run: |
          count=$(rdump search "!path:test & comment:TODO" --format=paths | wc -l)
          if [ "$count" -gt "10" ]; then
            echo "Too many TODOs: $count"
            exit 1
          fi

      - name: Check for console.log
        run: |
          if rdump search "ext:ts & !path:test & call:console.log" --format=paths | grep -q .; then
            echo "Found console.log in production code"
            rdump search "ext:ts & call:console.log & !path:test" --format=hunks
            exit 1
          fi

      - name: Audit large files
        run: |
          rdump search "(ext:ts | ext:js) & size:>100kb" --format=find
```

**GitLab CI:**
```yaml
code-quality:
  script:
    - cargo install rdump
    - |
      # Check architectural boundaries
      violations=$(rdump search "path:ui/ & import:database" --format=paths | wc -l)
      if [ "$violations" != "0" ]; then
        echo "UI layer should not import database directly"
        exit 1
      fi
```

#### Editor Integration

**VS Code tasks.json:**
```json
{
  "version": "2.0.0",
  "tasks": [
    {
      "label": "Find TODOs",
      "type": "shell",
      "command": "rdump",
      "args": ["comment:TODO | comment:FIXME", "--format=hunks", "-C", "2"],
      "problemMatcher": []
    },
    {
      "label": "Find function definition",
      "type": "shell",
      "command": "rdump",
      "args": ["func:${input:funcName}", "--format=hunks", "-C", "5"],
      "problemMatcher": []
    }
  ],
  "inputs": [
    {
      "id": "funcName",
      "type": "promptString",
      "description": "Function name to find"
    }
  ]
}
```

**Vim/Neovim:**
```vim
" Add to .vimrc or init.vim
command! -nargs=1 Rdump cexpr system('rdump search ' . shellescape(<q-args>) . ' --format=hunks')
nnoremap <leader>rf :Rdump func:<C-r><C-w><CR>
nnoremap <leader>rd :Rdump def:<C-r><C-w><CR>
```

### Appendix H: Troubleshooting Guide

#### Common Issues and Solutions

**Issue: Query returns no results when files exist**

Possible causes:
1. Files are in `.gitignore`
   - Solution: Use `--no-ignore` flag
2. Query syntax error (silent failure)
   - Solution: Use `rdump query explain "<query>"` to see the parsed query
3. Wrong predicate for file type
   - Solution: Check with `rdump lang describe <language>`

```bash
# Debug query
rdump query explain "your query here"

# Check if files are ignored
rdump search --no-ignore "ext:rs" --format=paths | wc -l
```

**Issue: Query is very slow**

Possible causes:
1. Expensive predicates first
   - Solution: Reorder to put metadata predicates first
2. Too many files to scan
   - Solution: Add path filter
3. Complex regex
   - Solution: Simplify or use literal `contains:`

```bash
# Slow (content predicate evaluated for ALL files)
rdump search "contains:fn main & ext:rs"

# Fast (ext: filters first, then content only on .rs files)
rdump search "ext:rs & contains:fn main"

# Even faster
rdump search "ext:rs & path:src/ & contains:fn main"
```

**Issue: Shell interprets query operators**

Symptoms:
- Command runs in background (`&`)
- Pipeline created (`|`)
- Error about command not found

Solution: Always quote the entire query
```bash
# Wrong
rdump ext:rs & contains:fn

# Correct
rdump search "ext:rs & contains:fn"
```

**Issue: Different results on different platforms**

Possible causes:
1. Case sensitivity (macOS vs Linux)
   - Solution: Use explicit case in predicates
2. Path separators
   - Solution: Use forward slashes in queries
3. Line endings
   - Solution: Normalize line endings

**Issue: Tree-sitter predicate not matching**

Possible causes:
1. Language not detected
   - Solution: Check file extension
2. Syntax error in source file
   - Solution: Tree-sitter still works but may miss some matches
3. Predicate not available for language
   - Solution: Check `rdump lang describe <language>`

```bash
# Check what predicates are available
rdump lang describe rust

# See how the query is parsed
rdump query explain "ext:rs & struct:User"
```

#### Error Messages

| Error | Meaning | Solution |
|-------|---------|----------|
| `invalid query syntax: …` | Parser couldn't understand query | Check syntax at indicated position |
| `unknown predicate: 'xyz'` | Predicate not recognized | Check spelling, use `rdump lang list` |
| `Predicate not available for language` | Semantic predicate not supported | Use content predicate instead |
| `Permission denied` | Can't read file/directory | Check permissions, use `--no-ignore` |
| `Path is not a directory` | `--root` points to file | Provide directory path |
| `Invalid regex` | Regex syntax error | Check regex syntax |

#### Performance Tuning

```bash
# Check timing breakdown
time rdump search "your query" --format=summary

# Reduce scope
rdump search "path:src/ & ext:rs & func:main"  # Instead of just "func:main"

# Use appropriate format
rdump search "ext:rs" --format=paths | wc -l   # Fastest: paths only, no content
rdump search "ext:rs" --format=paths    # Fast, just paths
rdump search "ext:rs" --format=hunks    # Medium, relevant parts
rdump search "ext:rs" --format=markdown # Slower, full content
```

### Appendix I: Migration Guide

#### From grep/ripgrep

| grep/ripgrep | rdump |
|--------------|-------|
| `grep -r "pattern" .` | `rdump search "contains:pattern"` |
| `rg -t rust "pattern"` | `rdump search "ext:rs & contains:pattern"` |
| `rg -l "pattern"` | `rdump search "contains:pattern" --format=paths` |
| `rg -c "pattern"` | `rdump search "contains:pattern" --format=summary` |
| `rg -C 3 "pattern"` | `rdump search "contains:pattern" --format=hunks -C 3` |
| `rg --glob "*.rs" "pattern"` | `rdump search "ext:rs & contains:pattern"` |

**Advantages of rdump over grep:**
- Add metadata filters: `& size:>10kb & modified:>7d` (changed in the last week)
- Semantic search: `& func:main` instead of text matching
- Structured output: `--format=json`

#### From find

| find | rdump |
|------|-------|
| `find . -name "*.rs"` | `rdump search "ext:rs" --format=paths` |
| `find . -size +100k` | `rdump search "size:>100kb" --format=paths` |
| `find . -mtime -7` | `rdump search "modified:>7d" --format=paths` |
| `find . -name "*.rs" -exec grep -l "fn main" {} \;` | `rdump search "ext:rs & contains:fn main" --format=paths` |

**Advantages of rdump over find:**
- Content search built-in
- Parallel execution by default
- Respects gitignore
- More readable syntax

#### From ast-grep/semgrep

| semgrep | rdump |
|---------|-------|
| `semgrep -e 'function $NAME() { ... }'` | `rdump search "func:."` |
| `semgrep --config=ruleset.yaml` | `rdump -p preset-name "query"` |

**When to use rdump vs semgrep:**
- rdump: Interactive exploration, context gathering, simple patterns
- semgrep: Complex patterns, static analysis rules, CI enforcement

---

## 14. Contributing
Contributions are welcome! Please check the [GitHub Issues](https://github.com/almaclaine/rdump/issues).

---

## 15. License
This project is licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this project by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
