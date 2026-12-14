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
/// maps to `failed`, because an error envelope means no results were returned.
///
/// # Errors
/// Returns a serialization error if the envelope cannot be converted to JSON.
pub fn tool_error_result(error: &ContractError, text: String) -> McpResult<ToolResult> {
    let envelope = ErrorEnvelope {
        schema_version: crate::types::SCHEMA_VERSION.to_string(),
        status: envelope_status(error.code),
        error: error.clone(),
    };
    let structured =
        serde_json::to_value(envelope).map_err(|err| McpError::serialization(err.to_string()))?;
    let mut result = ToolResult::text(text);
    result.is_error = Some(true);
    result.structured_content = Some(structured);
    Ok(result)
}

/// Status carried by an error envelope for `code`.
const fn envelope_status(code: crate::types::ErrorCode) -> rdump::contracts::SearchStatus {
    use crate::types::ErrorCode;
    match code {
        ErrorCode::InvalidRequest | ErrorCode::QuerySyntax | ErrorCode::QueryValidation => {
            rdump::contracts::SearchStatus::InvalidQuery
        },
        // `ErrorCode` is non-exhaustive: codes added later also mean no search ran.
        ErrorCode::Config
        | ErrorCode::SearchExecution
        | ErrorCode::SearchBudgetExceeded
        | ErrorCode::SearchCancelled
        | ErrorCode::AsyncJoin
        | ErrorCode::UnsupportedLanguage
        | ErrorCode::Internal
        | _ => rdump::contracts::SearchStatus::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::envelope_status;
    use crate::types::ErrorCode;
    use rdump::contracts::SearchStatus;

    #[test]
    fn error_envelopes_never_claim_success() {
        for code in [
            ErrorCode::Config,
            ErrorCode::SearchExecution,
            ErrorCode::SearchBudgetExceeded,
            ErrorCode::SearchCancelled,
            ErrorCode::AsyncJoin,
            ErrorCode::UnsupportedLanguage,
            ErrorCode::Internal,
        ] {
            assert_eq!(envelope_status(code), SearchStatus::Failed, "{code:?}");
        }
        for code in [
            ErrorCode::InvalidRequest,
            ErrorCode::QuerySyntax,
            ErrorCode::QueryValidation,
        ] {
            assert_eq!(
                envelope_status(code),
                SearchStatus::InvalidQuery,
                "{code:?}"
            );
        }
    }
}
