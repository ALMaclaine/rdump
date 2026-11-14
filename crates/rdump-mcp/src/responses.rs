//! Conversion of rdump contract values into MCP tool results.

use serde::Serialize;
use turbomcp::prelude::{McpError, McpResult, ToolResult};

use crate::types::{ContractError, ErrorEnvelope};

/// Builds a successful tool result with `value` as structured content and `text`
/// as the human-readable content.
///
/// # Errors
/// Returns a serialization error if `value` cannot be converted to JSON.
pub fn tool_result<T: Serialize>(value: &T, text: String) -> McpResult<ToolResult> {
    let structured =
        serde_json::to_value(value).map_err(|err| McpError::serialization(err.to_string()))?;
    let mut result = ToolResult::text(text);
    result.is_error = Some(false);
    result.structured_content = Some(structured);
    Ok(result)
}

/// Builds an error tool result (`is_error = true`) whose structured content is
/// an [`ErrorEnvelope`] for `error`.
///
/// Request/query errors map to status `invalid_query`; every other error code
/// maps to `partial_success`.
///
/// # Errors
/// Returns a serialization error if the envelope cannot be converted to JSON.
pub fn tool_error_result(error: &ContractError, text: String) -> McpResult<ToolResult> {
    let envelope = ErrorEnvelope {
        schema_version: crate::types::SCHEMA_VERSION.to_string(),
        status: match error.code {
            crate::types::ErrorCode::InvalidRequest
            | crate::types::ErrorCode::QuerySyntax
            | crate::types::ErrorCode::QueryValidation => {
                rdump::contracts::SearchStatus::InvalidQuery
            },
            crate::types::ErrorCode::Config
            | crate::types::ErrorCode::SearchExecution
            | crate::types::ErrorCode::SearchBudgetExceeded
            | crate::types::ErrorCode::SearchCancelled
            | crate::types::ErrorCode::AsyncJoin
            | crate::types::ErrorCode::UnsupportedLanguage
            | crate::types::ErrorCode::Internal => rdump::contracts::SearchStatus::PartialSuccess,
        },
        error: error.clone(),
    };
    let structured =
        serde_json::to_value(envelope).map_err(|err| McpError::serialization(err.to_string()))?;
    let mut result = ToolResult::text(text);
    result.is_error = Some(true);
    result.structured_content = Some(structured);
    Ok(result)
}
