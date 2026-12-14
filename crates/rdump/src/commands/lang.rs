use crate::LangAction;
use crate::SearchOptions;
use crate::planner::repo_language_inventory;
use crate::predicates::code_aware::profiles::{
    find_canonical_language_profile, list_canonical_language_profiles,
    outline_support_for_language, support_tier_for_id,
};
use crate::request::language_capability_matrix;
use anyhow::{Result, anyhow};
use std::io::{self, Write};

/// Runs an `rdump lang` subcommand, writing language/profile information to stdout.
///
/// # Errors
/// Returns an error for an unknown language, a serialization failure, or a failed
/// stdout write (Rust-OE CLI-1: write errors propagate to `main`).
pub fn run_lang(action: LangAction) -> Result<()> {
    let mut out = io::stdout();
    match action {
        LangAction::List => list(&mut out),
        LangAction::Describe { language } => describe(&mut out, &language),
        LangAction::Inventory { root, json } => inventory(&mut out, root, json),
        LangAction::Matrix { json } => matrix(&mut out, json),
    }
}

/// `rdump lang list`: one row per canonical language profile.
fn list(out: &mut impl Write) -> Result<()> {
    let profiles = list_canonical_language_profiles();
    writeln!(out, "{:<14} {:<12} {:<14} EXTENSIONS", "ID", "NAME", "TIER")?;
    writeln!(
        out,
        "────────────────────────────────────────────────────────────"
    )?;
    for profile in profiles {
        writeln!(
            out,
            "{:<14} {:<12} {:<14} {}",
            profile.id,
            profile.profile.name,
            format!("{:?}", support_tier_for_id(profile.id)).to_lowercase(),
            profile.profile.extensions.join(", ")
        )?;
    }
    Ok(())
}

/// `rdump lang describe`: predicates, tier, and aliases for one language.
fn describe(out: &mut impl Write, language: &str) -> Result<()> {
    // An unknown name is invalid input (exit 2), as for `search --language-override`.
    let profile = find_canonical_language_profile(language).ok_or_else(|| {
        crate::request::classify_as(
            rdump_contracts::ErrorCode::InvalidRequest,
            anyhow!(
                "language '{language}' not supported. Run `rdump lang list` to see available languages"
            ),
        )
    })?;

    writeln!(
        out,
        "Predicates for {} ({})",
        profile.profile.name,
        profile.profile.extensions.join(", ")
    )?;
    writeln!(out, "Id: {}", profile.id)?;
    writeln!(
        out,
        "Support tier: {}",
        format!("{:?}", support_tier_for_id(profile.id)).to_lowercase()
    )?;
    writeln!(
        out,
        "Outline: {}",
        outline_support_for_language(profile.profile.name).as_str()
    )?;

    let metadata_preds = ["ext", "name", "path", "in", "size", "modified", "changed"];
    let content_preds = ["contains", "matches"];

    writeln!(out, "\nMETADATA")?;
    writeln!(out, "  {}", metadata_preds.join(", "))?;

    writeln!(out, "\nCONTENT")?;
    writeln!(out, "  {}", content_preds.join(", "))?;

    let mut semantic_preds: Vec<&str> =
        profile.profile.queries.keys().map(|k| k.as_ref()).collect();
    semantic_preds.sort_unstable();
    if !semantic_preds.is_empty() {
        writeln!(out, "\nSEMANTIC")?;
        writeln!(out, "  {}", semantic_preds.join(", "))?;
    }

    writeln!(out, "\nALIASES")?;
    writeln!(out, "  {}", profile.aliases.join(", "))?;
    Ok(())
}

/// `rdump lang inventory`: file counts by extension under `root` (text or JSON).
fn inventory(out: &mut impl Write, root: std::path::PathBuf, json: bool) -> Result<()> {
    let options = SearchOptions {
        root,
        ..Default::default()
    };
    let inventory = repo_language_inventory(&options);
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&inventory)?)?;
    } else {
        writeln!(out, "{:<12} {:<8} PROFILE", "EXT", "FILES")?;
        writeln!(out, "────────────────────────────────────────────")?;
        for entry in inventory {
            writeln!(
                out,
                "{:<12} {:<8} {}",
                if entry.extension.is_empty() {
                    "<none>"
                } else {
                    &entry.extension
                },
                entry.files,
                entry.semantic_profile.as_deref().unwrap_or("-")
            )?;
        }
    }
    Ok(())
}

/// `rdump lang matrix`: the language capability matrix (text or JSON).
fn matrix(out: &mut impl Write, json: bool) -> Result<()> {
    let matrix = language_capability_matrix();
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&matrix)?)?;
    } else {
        writeln!(out, "Capture convention: {}", matrix.capture_convention)?;
        for language in matrix.languages {
            writeln!(
                out,
                "- {} [{}] metadata={} content={} semantic={} outline={}",
                language.name,
                format!("{:?}", language.support_tier).to_lowercase(),
                language.predicates.metadata.len(),
                language.predicates.content.len(),
                language.predicates.semantic.len(),
                language.outline,
            )?;
        }
    }
    Ok(())
}
