//! Predicate evaluators and the registries that map [`PredicateKey`]s to them.

pub(crate) mod changed;
pub mod code_aware;
pub mod contains;
pub mod ext;
pub(crate) mod helpers;
pub mod in_path;
pub mod matches;
pub mod modified;
pub mod name;
pub mod path;
pub mod size;

use self::contains::ContainsEvaluator;
use self::ext::ExtEvaluator;
use self::in_path::InPathEvaluator;
use self::matches::MatchesEvaluator;
use self::modified::ModifiedEvaluator;
use self::name::NameEvaluator;
use self::path::PathEvaluator;
use self::size::SizeEvaluator;
use crate::evaluator::{FileContext, MatchResult};
use crate::parser::PredicateKey;
use anyhow::Result;
use glob::Pattern;
use globset::Glob;
use regex::RegexBuilder;
use std::collections::HashMap;

use self::code_aware::{CodeAwareEvaluator, CodeAwareSettings};

/// Maps each predicate key to the evaluator that handles it.
///
/// Keys absent from a registry evaluate as matches, which lets the metadata-only
/// prefilter pass defer content and semantic predicates to the full pass.
pub type PredicateRegistry = HashMap<PredicateKey, Box<dyn PredicateEvaluator + Send + Sync>>;

/// The core trait that all predicate evaluators implement.
pub trait PredicateEvaluator {
    /// Evaluate the predicate `key:value` against one file.
    ///
    /// The key is passed so one evaluator can serve several predicate kinds.
    ///
    /// # Errors
    ///
    /// Returns an error when the value is invalid for the predicate or the file's
    /// metadata/content cannot be read.
    fn evaluate(
        &self,
        context: &mut FileContext,
        key: &PredicateKey,
        value: &str,
    ) -> Result<MatchResult>;
}

/// Predicates answered from path and filesystem metadata alone.
pub fn metadata_predicate_keys() -> Vec<PredicateKey> {
    vec![
        PredicateKey::Ext,
        PredicateKey::Name,
        PredicateKey::Path,
        PredicateKey::PathExact,
        PredicateKey::In,
        PredicateKey::Size,
        PredicateKey::Modified,
        PredicateKey::Changed,
    ]
}

/// Predicates that read file content as text.
pub fn content_predicate_keys() -> Vec<PredicateKey> {
    vec![PredicateKey::Contains, PredicateKey::Matches]
}

/// Language-aware predicates evaluated with tree-sitter queries.
pub fn semantic_predicate_keys() -> Vec<PredicateKey> {
    vec![
        PredicateKey::Def,
        PredicateKey::Func,
        PredicateKey::Import,
        PredicateKey::Class,
        PredicateKey::Struct,
        PredicateKey::Enum,
        PredicateKey::Interface,
        PredicateKey::Trait,
        PredicateKey::Type,
        PredicateKey::Impl,
        PredicateKey::Macro,
        PredicateKey::Module,
        PredicateKey::Object,
        PredicateKey::Protocol,
        PredicateKey::Comment,
        PredicateKey::Str,
        PredicateKey::Call,
    ]
}

/// React/JSX-specific semantic predicates.
pub fn react_predicate_keys() -> Vec<PredicateKey> {
    vec![
        PredicateKey::Component,
        PredicateKey::Element,
        PredicateKey::Hook,
        PredicateKey::CustomHook,
        PredicateKey::Prop,
    ]
}

/// Compiled-program size limit for user-supplied regular expressions (10 MiB).
pub(crate) const REGEX_SIZE_LIMIT: usize = 10 * 1024 * 1024;

/// Lazy-DFA cache limit for user-supplied regular expressions (2 MiB).
pub(crate) const REGEX_DFA_SIZE_LIMIT: usize = 2 * 1024 * 1024;

/// Compile an untrusted regular expression with explicit program and DFA size limits.
///
/// # Errors
///
/// Returns the regex error for an invalid pattern or one that exceeds the limits.
pub(crate) fn build_bounded_regex(pattern: &str) -> Result<regex::Regex> {
    Ok(RegexBuilder::new(pattern)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_DFA_SIZE_LIMIT)
        .build()?)
}

/// Check that `value` is well-formed for `key` before any file is evaluated.
///
/// Validates globs (`name:`, glob-shaped `path:`/`in:`), regexes (`matches:`, compiled
/// with a 10 MiB size limit), and size/time comparisons. Other keys accept any value.
///
/// # Errors
///
/// Returns the parse error for an invalid glob, regex, size, or time value.
pub fn validate_predicate_value(key: &PredicateKey, value: &str) -> Result<()> {
    match key {
        PredicateKey::Name => {
            if value.is_empty() {
                anyhow::bail!("invalid glob pattern: cannot be empty");
            }
            let _pattern = Pattern::new(value)?;
            Ok(())
        },
        PredicateKey::Path | PredicateKey::In => {
            if value.contains('*')
                || value.contains('?')
                || value.contains('[')
                || value.contains('{')
            {
                let _glob = Glob::new(value)?;
            }
            Ok(())
        },
        PredicateKey::Matches => {
            let _regex = build_bounded_regex(value)?;
            Ok(())
        },
        PredicateKey::Size => {
            let _matches = helpers::parse_and_compare_size(0, value)?;
            Ok(())
        },
        PredicateKey::Modified => {
            let _matches = helpers::parse_and_compare_time(std::time::SystemTime::now(), value)?;
            Ok(())
        },
        PredicateKey::Changed => changed::validate_changed_value(value),
        PredicateKey::Ext
        | PredicateKey::PathExact
        | PredicateKey::Contains
        | PredicateKey::Def
        | PredicateKey::Func
        | PredicateKey::Import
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
        | PredicateKey::Comment
        | PredicateKey::Str
        | PredicateKey::Call
        | PredicateKey::Component
        | PredicateKey::Element
        | PredicateKey::Hook
        | PredicateKey::CustomHook
        | PredicateKey::Prop
        | PredicateKey::Other(_) => Ok(()),
    }
}

/// Insert `evaluator` for `key`; registries are built once, so a replaced entry is a bug.
fn register(
    registry: &mut PredicateRegistry,
    key: PredicateKey,
    evaluator: Box<dyn PredicateEvaluator + Send + Sync>,
) {
    let previous = registry.insert(key, evaluator);
    debug_assert!(previous.is_none(), "predicate key registered twice");
}

/// Creates a predicate registry with only the fast, metadata-based predicates.
/// This is used for the pre-filtering pass.
pub fn create_metadata_predicate_registry() -> PredicateRegistry {
    let mut registry: PredicateRegistry = HashMap::new();

    register(&mut registry, PredicateKey::Ext, Box::new(ExtEvaluator));
    register(&mut registry, PredicateKey::Name, Box::new(NameEvaluator));
    register(&mut registry, PredicateKey::Path, Box::new(PathEvaluator));
    register(
        &mut registry,
        PredicateKey::PathExact,
        Box::new(PathEvaluator),
    );
    register(&mut registry, PredicateKey::In, Box::new(InPathEvaluator));
    register(&mut registry, PredicateKey::Size, Box::new(SizeEvaluator));
    register(
        &mut registry,
        PredicateKey::Modified,
        Box::new(ModifiedEvaluator),
    );
    // Answers only after `changed::install_changed_sets` has run git for this search.
    register(
        &mut registry,
        PredicateKey::Changed,
        Box::new(changed::ChangedEvaluator::default()),
    );

    registry
}

/// Creates and populates the complete predicate registry.
pub fn create_predicate_registry() -> PredicateRegistry {
    create_predicate_registry_with_settings(CodeAwareSettings::default())
}

/// Creates and populates the complete predicate registry with custom settings.
pub fn create_predicate_registry_with_settings(settings: CodeAwareSettings) -> PredicateRegistry {
    // Start with the metadata predicates
    let mut registry = create_metadata_predicate_registry();

    // Add content-based predicates
    register(
        &mut registry,
        PredicateKey::Contains,
        Box::new(ContainsEvaluator),
    );
    register(
        &mut registry,
        PredicateKey::Matches,
        Box::new(MatchesEvaluator),
    );

    // Register the single CodeAwareEvaluator for all semantic predicate keys.
    let code_evaluator = Box::new(CodeAwareEvaluator::new(settings));
    register(&mut registry, PredicateKey::Def, code_evaluator.clone());
    register(&mut registry, PredicateKey::Func, code_evaluator.clone());
    register(&mut registry, PredicateKey::Import, code_evaluator.clone());
    register(&mut registry, PredicateKey::Class, code_evaluator.clone());
    register(&mut registry, PredicateKey::Struct, code_evaluator.clone());
    register(&mut registry, PredicateKey::Enum, code_evaluator.clone());
    register(
        &mut registry,
        PredicateKey::Interface,
        code_evaluator.clone(),
    );
    register(&mut registry, PredicateKey::Trait, code_evaluator.clone());
    register(&mut registry, PredicateKey::Type, code_evaluator.clone());
    register(&mut registry, PredicateKey::Impl, code_evaluator.clone());
    register(&mut registry, PredicateKey::Macro, code_evaluator.clone());
    register(&mut registry, PredicateKey::Module, code_evaluator.clone());
    register(&mut registry, PredicateKey::Object, code_evaluator.clone());
    register(
        &mut registry,
        PredicateKey::Protocol,
        code_evaluator.clone(),
    );
    register(&mut registry, PredicateKey::Comment, code_evaluator.clone());
    register(&mut registry, PredicateKey::Str, code_evaluator.clone());
    register(&mut registry, PredicateKey::Call, code_evaluator.clone());
    // Add React predicates
    register(
        &mut registry,
        PredicateKey::Component,
        code_evaluator.clone(),
    );
    register(&mut registry, PredicateKey::Element, code_evaluator.clone());
    register(&mut registry, PredicateKey::Hook, code_evaluator.clone());
    register(
        &mut registry,
        PredicateKey::CustomHook,
        code_evaluator.clone(),
    );
    register(&mut registry, PredicateKey::Prop, code_evaluator);

    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    // The `code_aware` suite remains here as it tests the interaction
    // of multiple profiles, which is a responsibility of this parent module.
    #[test]
    fn test_code_aware_evaluator_full_rust_suite() {
        let rust_code = r#"
            // TODO: refactor this module
            use std::collections::HashMap;

            type ConfigMap = HashMap<String, String>;

            pub struct AppConfig {}
            pub trait Runnable {
                fn run(&self);
            }
            fn launch_app() {
                let msg = "Launching...";
                println!("{}", msg);
            }
        "#;

        let temp_dir = tempfile::tempdir().unwrap();
        let file_path = temp_dir.path().join("complex.rs");
        let mut file = std::fs::File::create(&file_path).unwrap();
        file.write_all(rust_code.as_bytes()).unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());

        // --- Granular Defs ---
        let mut ctx =
            FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Struct, "AppConfig")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Trait, "Runnable")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Type, "ConfigMap")
                .unwrap()
                .is_match()
        );

        // --- Functions ---
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Func, "run")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Func, "launch_app")
                .unwrap()
                .is_match()
        );

        // --- Calls ---
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Call, "println")
                .unwrap()
                .is_match(),
            "Should find function call"
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            !evaluator
                .evaluate(&mut ctx, &PredicateKey::Call, "launch_app")
                .unwrap()
                .is_match(),
            "Should not find the definition as a call"
        );

        // --- Syntactic Content ---
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Comment, "TODO")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Str, "Launching...")
                .unwrap()
                .is_match()
        );
    }

    #[test]
    fn test_code_aware_evaluator_not_found() {
        let rust_code = r#"
            // This file has some content
            pub struct AppConfig {}
            fn launch_app() {}
        "#;

        let temp_dir = tempfile::tempdir().unwrap();
        let file_path = temp_dir.path().join("some_file.rs");
        let mut file = std::fs::File::create(&file_path).unwrap();
        file.write_all(rust_code.as_bytes()).unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut ctx =
            FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());

        // Search for a struct that does not exist.
        let result = evaluator
            .evaluate(&mut ctx, &PredicateKey::Struct, "NonExistentStruct")
            .unwrap();

        assert!(
            !result.is_match(),
            "Should not find a struct that doesn't exist"
        );
    }

    #[test]
    fn test_code_aware_evaluator_python_suite() {
        let python_code = r#"
# FIXME: use a real database
import os

class DataProcessor:
    def __init__(self):
        self.api_key = "secret_key"
        self.connect()

    def connect(self):
        print("Connecting...")

def process_data():
    proc = DataProcessor()
    print("Processing")
        "#;

        let temp_dir = tempfile::tempdir().unwrap();
        let file_path = temp_dir.path().join("script.py");
        let mut file = std::fs::File::create(&file_path).unwrap();
        file.write_all(python_code.as_bytes()).unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());

        // --- Granular Defs ---
        let mut ctx =
            FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Class, "DataProcessor")
                .unwrap()
                .is_match()
        );

        // --- Functions ---
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Func, "process_data")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Func, "connect")
                .unwrap()
                .is_match()
        );

        // --- Calls ---
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Call, "print")
                .unwrap()
                .is_match(),
            "Should find multiple calls to print"
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Call, "DataProcessor")
                .unwrap()
                .is_match(),
            "Should find constructor call"
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Call, "connect")
                .unwrap()
                .is_match(),
            "Should find method call"
        );

        // --- Syntactic Content ---
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Comment, "FIXME")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Str, "secret_key")
                .unwrap()
                .is_match()
        );
    }

    #[test]
    fn test_code_aware_evaluator_javascript_suite() {
        let js_code = r#"
            import { open } from 'fs/promises';

            class Logger {
                log(message) { console.log(message); }
            }

            function a() {
                const l = new Logger();
                l.log("hello");
            }
        "#;

        let temp_dir = tempfile::tempdir().unwrap();
        let file_path = temp_dir.path().join("script.js");
        let mut file = std::fs::File::create(&file_path).unwrap();
        file.write_all(js_code.as_bytes()).unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());

        let mut ctx =
            FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Def, "Logger")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Func, "log")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Import, "fs/promises")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Call, "Logger")
                .unwrap()
                .is_match(),
            "Should find constructor call"
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Call, "log")
                .unwrap()
                .is_match(),
            "Should find method call"
        );
    }

    #[test]
    fn test_code_aware_evaluator_typescript_suite() {
        let ts_code = r#"
            import React from 'react';

            interface User { id: number; }
            type ID = string | number;

            class ApiClient {
                // The URL for the API
                private url = "https://api.example.com";
                fetchUser(): User | null { return null; }
            }

            const client = new ApiClient();
            client.fetchUser();
        "#;

        let temp_dir = tempfile::tempdir().unwrap();
        let file_path = temp_dir.path().join("api.ts");
        let mut file = std::fs::File::create(&file_path).unwrap();
        file.write_all(ts_code.as_bytes()).unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());

        // --- Granular Defs ---
        let mut ctx =
            FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Def, "ApiClient")
                .unwrap()
                .is_match(),
            "Should find class"
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Func, "fetchUser")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Import, "React")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Call, "ApiClient")
                .unwrap()
                .is_match(),
            "Should find TS constructor call"
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Call, "fetchUser")
                .unwrap()
                .is_match(),
            "Should find TS method call"
        );

        // --- Syntactic Content ---
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Comment, "The URL")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Str, "https://api.example.com")
                .unwrap()
                .is_match()
        );
    }

    #[test]
    fn test_code_aware_evaluator_go_suite() {
        let go_code = r#"
           package main

           import "fmt"

           // User represents a user
           type User struct {
               ID int
           }

           func (u *User) Greet() {
               fmt.Println("Hello")
           }

           func main() {
               user := User{ID: 1}
               user.Greet()
           }
       "#;

        let temp_dir = tempfile::tempdir().unwrap();
        let file_path = temp_dir.path().join("main.go");
        let mut file = std::fs::File::create(&file_path).unwrap();
        file.write_all(go_code.as_bytes()).unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());

        let mut ctx =
            FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Struct, "User")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Func, "Greet")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Call, "Println")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Import, "fmt")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Comment, "represents a user")
                .unwrap()
                .is_match()
        );
    }

    #[test]
    fn test_code_aware_evaluator_java_suite() {
        let java_code = r#"
           package com.example;

           import java.util.List;

           // Represents a user
           public class User {
               public User() {
                   System.out.println("User created");
               }

               public void greet() {}
           }
       "#;

        let temp_dir = tempfile::tempdir().unwrap();
        let file_path = temp_dir.path().join("User.java");
        let mut file = std::fs::File::create(&file_path).unwrap();
        file.write_all(java_code.as_bytes()).unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());

        let mut ctx =
            FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Class, "User")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Func, "greet")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Call, "println")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Import, "java.util.List")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Comment, "Represents a user")
                .unwrap()
                .is_match()
        );
        ctx = FileContext::new(file_path.clone(), file_path.parent().unwrap().to_path_buf());
        assert!(
            evaluator
                .evaluate(&mut ctx, &PredicateKey::Str, "User created")
                .unwrap()
                .is_match()
        );
    }
}
