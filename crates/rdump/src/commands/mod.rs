//! Implementations of the `rdump` CLI subcommands.
//!
//! Each subcommand writes its report to stdout through an explicit writer and
//! propagates write failures to `main`, which classifies them (Rust-OE CLI-1, CLI-5).

/// `rdump config`: show, validate, and diagnose layered configuration.
pub mod config;
/// `rdump lang`: list, describe, and inventory supported languages.
pub mod lang;
/// `rdump preset`: list, add, and remove named query presets.
pub mod preset;
/// `rdump query`: explain, validate, normalize, and debug RQL queries.
pub mod query;
/// `rdump search`: run a query and render results in the selected format.
pub mod search;
