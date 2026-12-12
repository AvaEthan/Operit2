use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use operit_util::ChatMarkupRegex::{attr_value, tag_body, tag_ranges, ChatMarkupRegex};

const NATIVE_HISTORY_PREFIX: &str = "anthropic:native_history:";
const BLOCK_MARKER_START: &str = "\u{e000}anthropic_native_history:";
const BLOCK_MARKER_END: &str = "\u{e001}";

/// One exact native content block held behind a marker in one assistant turn.
#[derive(Clone)]
pub(crate) struct AnthropicHistoryBlock {
    pub(crate) blocks: Vec<Value>,
}

/// Encodes provider-native continuation blocks in hidden, verifiable metadata.
pub(crate) struct AnthropicThinkingCodec;

impl AnthropicThinkingCodec {
    fn identity(provider: &str, model: &str, endpoint: &str) -> String {
        hex(&Sha256::digest(
            format!(
                "{}\0{}\0{}",
                provider.to_ascii_uppercase(),
                model,
                endpoint.trim()
            )
            .as_bytes(),
        ))
    }

    /// Stores an opaque response block alongside its visible transcript projection.
    pub(crate) fn appendHistoryMeta(
        output: &mut String,
        provider: &str,
        model: &str,
        endpoint: &str,
        visible_text: &str,
        block: &Value,
    ) {
        let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "thinking" | "redacted_thinking") {
            return;
        }
        let envelope = json!({
            "identity": Self::identity(provider, model, endpoint),
            "visible_sha256": hex(&Sha256::digest(visible_text.as_bytes())),
            "content": [block],
        });
        output.push_str("<meta provider=\"");
        output.push_str(NATIVE_HISTORY_PREFIX);
        output.push_str(&STANDARD.encode(envelope.to_string()));
        output.push_str("\"></meta>");
    }

    /// Retains the provider's original tool_use id in one canonical tool-call tag.
    pub(crate) fn attachToolId(markup: &str, id: &str) -> String {
        if id.trim().is_empty() {
            return markup.to_string();
        }
        let Some(call) = ChatMarkupRegex::tool_call_matches(markup)
            .into_iter()
            .next()
        else {
            return markup.to_string();
        };
        let raw = &markup[call.start..call.end];
        let Some(open_end) = raw.find('>') else {
            return markup.to_string();
        };
        let mut opening = raw[..open_end].to_string();
        if attr_value(&opening, "call_id").is_none() {
            opening.push_str(" call_id=\"");
            opening.push_str(&escape_attr(id));
            opening.push('"');
        }
        format!(
            "{}{}{}{}",
            &markup[..call.start],
            opening,
            &raw[open_end..],
            &markup[call.end..]
        )
    }

    /// Validates native metadata, hides it from model-readable prose, and returns ordered blocks.
    pub(crate) fn recover(
        content: &str,
        provider: &str,
        model: &str,
        endpoint: &str,
        replay_native: bool,
    ) -> (String, Vec<AnthropicHistoryBlock>) {
        let identity = Self::identity(provider, model, endpoint);
        let meta_ranges = tag_ranges(content, "meta");
        let mut edits = Vec::<(usize, usize, String)>::new();
        let mut native = Vec::new();
        for (meta_start, meta_end) in &meta_ranges {
            let tag = &content[*meta_start..*meta_end];
            let Some(value) = attr_value(tag, "provider") else {
                continue;
            };
            let Some(encoded) = value.strip_prefix(NATIVE_HISTORY_PREFIX) else {
                continue;
            };
            let Some(envelope) = STANDARD
                .decode(encoded)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            else {
                edits.push((*meta_start, *meta_end, String::new()));
                continue;
            };
            let Some(block) = envelope
                .get("content")
                .and_then(Value::as_array)
                .and_then(|blocks| blocks.first())
            else {
                edits.push((*meta_start, *meta_end, String::new()));
                continue;
            };
            let block_type = block.get("type").and_then(Value::as_str).unwrap_or("");
            let hash = envelope
                .get("visible_sha256")
                .and_then(Value::as_str)
                .unwrap_or("");
            let validated = replay_native
                && envelope.get("identity").and_then(Value::as_str) == Some(identity.as_str())
                && match block_type {
                    "thinking" => Self::precedingThinking(content, *meta_start)
                        .is_some_and(|(text, _, _)| hex(&Sha256::digest(text.as_bytes())) == hash),
                    "redacted_thinking" => hash == hex(&Sha256::digest(b"")),
                    _ => false,
                };
            if validated {
                let index = native.len();
                native.push(AnthropicHistoryBlock {
                    blocks: vec![block.clone()],
                });
                let range = if block_type == "thinking" {
                    Self::precedingThinking(content, *meta_start)
                        .map(|(_, start, _)| (start, *meta_end))
                        .unwrap_or((*meta_start, *meta_end))
                } else {
                    (*meta_start, *meta_end)
                };
                edits.push((
                    range.0,
                    range.1,
                    format!("{BLOCK_MARKER_START}{index}{BLOCK_MARKER_END}"),
                ));
            } else {
                edits.push((*meta_start, *meta_end, String::new()));
            }
        }
        edits.sort_by_key(|edit| edit.0);
        let mut recovered = String::with_capacity(content.len());
        let mut cursor = 0;
        for (start, end, replacement) in edits {
            if start < cursor {
                continue;
            }
            recovered.push_str(&content[cursor..start]);
            recovered.push_str(&replacement);
            cursor = end;
        }
        recovered.push_str(&content[cursor..]);
        (recovered, native)
    }

    fn precedingThinking(content: &str, metadata_start: usize) -> Option<(String, usize, usize)> {
        let prefix = &content[..metadata_start];
        let (start, end) = *tag_ranges(prefix, "think").last()?;
        if !content[end..metadata_start].trim().is_empty() {
            return None;
        }
        Some((
            tag_body(&content[start..end], "think")?.to_string(),
            start,
            end,
        ))
    }

    pub(crate) fn marker(index: usize) -> String {
        format!("{BLOCK_MARKER_START}{index}{BLOCK_MARKER_END}")
    }
}

fn escape_attr(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        if character == char::from(34) {
            escaped.push('&');
            escaped.push('q');
            escaped.push('u');
            escaped.push('o');
            escaped.push('t');
            escaped.push(';');
        } else {
            match character {
                '&' => escaped.push_str("&amp;"),
                '<' => escaped.push_str("&lt;"),
                '>' => escaped.push_str("&gt;"),
                _ => escaped.push(character),
            }
        }
    }
    escaped
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        result.push(DIGITS[(byte >> 4) as usize] as char);
        result.push(DIGITS[(byte & 15) as usize] as char);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_thinking_replays_only_for_same_model_endpoint_and_unedited_text() {
        let block = json!({"type":"thinking", "thinking":"private", "signature":"sig"});
        let mut source = "<think>private</think>".to_string();
        AnthropicThinkingCodec::appendHistoryMeta(
            &mut source,
            "ANTHROPIC",
            "model-a",
            "https://api.test",
            "private",
            &block,
        );
        let (recovered, native) = AnthropicThinkingCodec::recover(
            &source,
            "ANTHROPIC",
            "model-a",
            "https://api.test",
            true,
        );
        assert!(recovered.contains(&format!("{BLOCK_MARKER_START}0{BLOCK_MARKER_END}")));
        assert_eq!(native[0].blocks[0], block);
        let edited = source.replace("private", "changed");
        let (recovered, native) = AnthropicThinkingCodec::recover(
            &edited,
            "ANTHROPIC",
            "model-a",
            "https://api.test",
            true,
        );
        assert!(recovered.contains("changed"));
        assert!(native.is_empty());
        let (recovered, native) = AnthropicThinkingCodec::recover(
            &source,
            "ANTHROPIC",
            "model-b",
            "https://api.test",
            true,
        );
        assert!(recovered.contains("private"));
        assert!(native.is_empty());
    }

    #[test]
    fn redacted_block_is_hidden_and_replayable_for_matching_identity() {
        let block = json!({"type":"redacted_thinking", "data":"opaque"});
        let mut source = String::new();
        AnthropicThinkingCodec::appendHistoryMeta(
            &mut source,
            "ANTHROPIC",
            "model",
            "https://api.test",
            "",
            &block,
        );
        let (recovered, native) = AnthropicThinkingCodec::recover(
            &source,
            "ANTHROPIC",
            "model",
            "https://api.test",
            true,
        );
        assert!(recovered.contains(&format!("{BLOCK_MARKER_START}0{BLOCK_MARKER_END}")));
        assert_eq!(native[0].blocks[0], block);
    }

    #[test]
    fn tool_id_is_escaped_and_attached_to_the_first_call() {
        let markup = r#"<tool name="read_file"><param name="path">a</param></tool>"#;
        let attached = AnthropicThinkingCodec::attachToolId(markup, "id\"&");
        let expected = format!(
            "call_id={quote}id{amp}quot;{amp}amp;{quote}",
            quote = char::from(34),
            amp = char::from(38)
        );
        assert!(attached.contains(&expected), "{attached}");
    }
}
