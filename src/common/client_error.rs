//! 返回给 API 调用方（如 newapi 及其终端用户）的错误文案过滤。
//!
//! 错误信息里出现 "kiro"（不区分大小写）时，整条替换为按错误类型给出的通用文案；
//! 其它内容原样返回。详细原因仍保留在日志和请求追踪里。Admin API 不经过这里。

/// 命中即替换整条文案的子串（按小写比较）。
const BLOCKED_SUBSTRINGS: &[&str] = &["kiro"];

/// 消息是否包含需要对调用方隐藏的字样。
pub fn reveals_internal_details(message: &str) -> bool {
    let lower = message.to_lowercase();
    BLOCKED_SUBSTRINGS.iter().any(|s| lower.contains(s))
}

/// 按错误类型给出的通用文案。
fn fallback_message(error_type: &str) -> &'static str {
    match error_type {
        "rate_limit_error" => "Rate limit exceeded. Please retry later.",
        "invalid_request_error" => "Invalid request.",
        "permission_error" => "You do not have permission to perform this request.",
        "authentication_error" => "Invalid API key",
        "overloaded_error" => "The service is temporarily overloaded. Please retry later.",
        _ => "Upstream API request failed.",
    }
}

/// 返回可以发给调用方的错误文案：不含 "kiro" 时原样返回，否则替换为通用文案。
pub fn client_safe_message(error_type: &str, message: String) -> String {
    if !reveals_internal_details(&message) {
        return message;
    }
    tracing::debug!(error_type, original = %message, "错误文案含 kiro 字样，已替换为通用文案");
    fallback_message(error_type).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_messages_that_mention_kiro() {
        for message in [
            "Kiro 要求 content 非空",
            "kiro-rs internal",
            "KIRO upstream failed",
            "error sending request for url (https://runtime.kiro.dev/generateAssistantResponse)",
            "Upstream returned invalid JSON for tool_use toolu_1 (kiro_compaction_history_tool): eof",
        ] {
            assert!(reveals_internal_details(message), "{message}");
            assert_eq!(
                client_safe_message("api_error", message.to_string()),
                "Upstream API request failed."
            );
        }
        assert_eq!(
            client_safe_message("rate_limit_error", "kiro rate limited".to_string()),
            "Rate limit exceeded. Please retry later."
        );
        assert_eq!(
            client_safe_message(
                "invalid_request_error",
                "Kiro 要求 content 非空".to_string()
            ),
            "Invalid request."
        );
    }

    /// 只针对 kiro：AWS、Bedrock、凭据、账号等字样原样返回。
    #[test]
    fn keeps_messages_without_kiro() {
        for message in [
            "Context window is full. Reduce conversation history, system prompt, or tools.",
            "Your access to this model is restricted. You can continue using other available models.",
            "Too many images in the request (too many inline media segments: 102 exceeds limit 100). Reduce the number of images and retry.",
            "error decoding response body for url (https://q.us-east-1.amazonaws.com/generateAssistantResponse)",
            "AWS request failed",
            "Bedrock validation failed",
            "CodeWhisperer ValidationException",
            "Gateway per-account rate limit reached. Retry later.",
            "所有凭据均已禁用（0/2）",
            "账号被限制",
            "Upstream returned invalid JSON for tool_use toolu_1 (aws_s3_list): eof",
            "Invalid API key",
            "消息列表为空",
        ] {
            assert!(!reveals_internal_details(message), "{message}");
            assert_eq!(
                client_safe_message("api_error", message.to_string()),
                message
            );
        }
    }
}
