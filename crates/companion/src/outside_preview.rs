// SPDX-License-Identifier: Apache-2.0
//! Read-only text previews of already-open native conversation files.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};

use protocol::{
    capability::HarnessKind,
    outside::{OutsideMessage, OutsideRole},
    time::Timestamp,
};
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const MAX_SCAN: u64 = 2 * 1024 * 1024;
const MAX_LINE: usize = 256 * 1024;
const MAX_MESSAGES: usize = 30;
const MAX_TEXT: usize = 4 * 1024;
const MAX_PREVIEW: usize = 64 * 1024;
const CUT: &str = "… (too long to show in full)";

/// Return the newest eligible messages in file order (oldest first). `before`
/// is exclusive; an undated record cannot be included with a cutoff. The flag
/// means that the scan or output budget may have left out eligible records.
/// The caller is responsible for securely opening the matching regular file.
pub(crate) fn messages(
    harness: HarnessKind,
    file: &mut File,
    before: Option<Timestamp>,
) -> io::Result<(Vec<OutsideMessage>, bool)> {
    let extract = match harness {
        HarnessKind::ClaudeCode => claude_text,
        HarnessKind::Codex => codex_text,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "No native preview for this agent",
            ));
        }
    };
    // Snapshot the length so appends cannot extend the scan. Read one extra
    // byte before the tail to tell an intact first line from a line fragment.
    let end = file.seek(SeekFrom::End(0))?;
    let start = end.saturating_sub(MAX_SCAN);
    let read_at = start.saturating_sub(1);
    let size = end - read_at;
    file.seek(SeekFrom::Start(read_at))?;
    let mut tail = Vec::with_capacity(size as usize);
    file.take(size).read_to_end(&mut tail)?;
    let mut truncated = start != 0 || tail.len() as u64 != size;
    let data = if start == 0 {
        &tail[..]
    } else if let Some(newline) = tail.iter().position(|&byte| byte == b'\n') {
        &tail[newline + 1..]
    } else {
        return Ok((Vec::new(), truncated));
    };

    let mut messages = Vec::new();
    let mut encoded_size = 2; // The array's square brackets.
    for line in data.rsplit(|&byte| byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        if line.len() > MAX_LINE {
            truncated = true;
            continue;
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue; // A live file can end in the middle of a write.
        };
        let at = timestamp(&record);
        if before.is_some_and(|limit| at.is_none_or(|at| at >= limit)) {
            continue;
        }
        let Some((role, text)) = extract(&record) else {
            continue;
        };
        let message = OutsideMessage {
            role,
            text: fit_text(text),
            at,
        };
        let size = serde_json::to_vec(&message)
            .map_err(io::Error::other)?
            .len()
            + usize::from(!messages.is_empty());
        if messages.len() == MAX_MESSAGES || encoded_size + size > MAX_PREVIEW {
            truncated = true;
            break;
        }
        encoded_size += size;
        messages.push(message);
    }
    messages.reverse();
    Ok((messages, truncated))
}

fn timestamp(record: &Value) -> Option<Timestamp> {
    let at = OffsetDateTime::parse(record["timestamp"].as_str()?, &Rfc3339).ok()?;
    i64::try_from(at.unix_timestamp_nanos().div_euclid(1_000_000))
        .ok()
        .map(Timestamp)
}

fn claude_text(record: &Value) -> Option<(OutsideRole, String)> {
    if [
        "isSidechain",
        "isMeta",
        "isCompactSummary",
        "isVisibleInTranscriptOnly",
        "isApiErrorMessage",
    ]
    .iter()
    .any(|&flag| record[flag].as_bool() == Some(true))
    {
        return None;
    }
    let message = &record["message"];
    let role = match (record["type"].as_str()?, message["role"].as_str()?) {
        ("user", "user") => OutsideRole::Person,
        ("assistant", "assistant") if message["model"].as_str() != Some("<synthetic>") => {
            OutsideRole::Agent
        }
        _ => return None,
    };
    let content = &message["content"];
    let text = if let Some(text) = content.as_str() {
        plain_text(text)?
    } else {
        let blocks = content.as_array()?;
        // User-shaped tool responses can also contain text placed there by a hook.
        if role == OutsideRole::Person && blocks.iter().any(|block| block["type"] == "tool_result")
        {
            return None;
        }
        text_blocks(blocks, "text")?
    };
    Some((role, text))
}

fn codex_text(record: &Value) -> Option<(OutsideRole, String)> {
    // Durable response items contain the messages. Ignore legacy user_message
    // and agent_message events (and newer item_completed events): they mirror
    // the same prose, and may not be recorded at all depending on history mode.
    let payload = &record["payload"];
    if record["type"] != "response_item"
        || payload["type"] != "message"
        || record["metadata"]["realtime_session_end_input"].as_bool() == Some(true)
    {
        return None;
    }
    let (role, block_type) = match payload["role"].as_str()? {
        "user" => (OutsideRole::Person, "input_text"),
        "assistant" => (OutsideRole::Agent, "output_text"),
        _ => return None,
    };
    Some((
        role,
        text_blocks(payload["content"].as_array()?, block_type)?,
    ))
}

fn text_blocks(blocks: &[Value], kind: &str) -> Option<String> {
    let mut text = String::new();
    for block in blocks.iter().filter(|block| block["type"] == kind) {
        if let Some(part) = block["text"].as_str().and_then(plain_text) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&part);
        }
    }
    (!text.is_empty()).then_some(text)
}

fn plain_text(text: &str) -> Option<String> {
    let mut rest = text.trim_start();
    if rest.starts_with("Another language model started to solve this problem and produced a summary of its thinking process.")
        || rest.starts_with("This session is being continued from a previous conversation that ran out of context.")
    {
        return None;
    }
    // Older Codex prompts may put the real request after a prefixed IDE or
    // AGENTS.md context section, rather than writing them in separate records.
    const REQUEST: &str = "## My request for Codex:";
    if rest.starts_with("# Context from my IDE setup:") {
        rest = rest.split_once(REQUEST)?.1;
    } else if rest.starts_with("# AGENTS.md instructions") {
        rest = rest.split_once("</INSTRUCTIONS>")?.1;
    }
    let mut output = String::new();
    while let Some((prefix, after_open)) = rest.split_once('<') {
        output.push_str(prefix);
        if let Some((tag, body)) = wrapper(after_open) {
            // An unmatched opening marker is still injected material. Do not
            // let its contents appear in the preview.
            rest = after_wrapper(tag, body).unwrap_or_default();
        } else {
            output.push('<');
            rest = after_open;
        }
    }
    output.push_str(rest);
    let output = output.trim();
    let output = output.strip_prefix(REQUEST).unwrap_or(output).trim();
    (!output.is_empty()).then(|| output.to_owned())
}

/// Match native context markers, not arbitrary XML or HTML in real prose.
fn wrapper(after_open: &str) -> Option<(&'static str, &str)> {
    const TAGS: &[&str] = &[
        // Claude Code reminders, local commands, hook and helper output.
        "system-reminder",
        "local-command-caveat",
        "local-command-stdout",
        "local-command-stderr",
        "command-name",
        "command-message",
        "command-args",
        "task-notification",
        "teammate-message",
        "user-prompt-submit-hook",
        "memory-context",
        "ide_opened_file",
        "ide_selection",
        // Codex model context, shell output and helper messages.
        "INSTRUCTIONS",
        "user_instructions",
        "environment_context",
        "environments_context",
        "environments_instructions",
        "permissions instructions",
        "skills_instructions",
        "plugins_instructions",
        "apps_instructions",
        "catalog_apps_instructions",
        "collaboration_mode",
        "multi_agent_mode",
        "realtime_conversation",
        "context_window",
        "context_window_guidance",
        "user_shell_command",
        "turn_aborted",
        "subagent_notification",
        "agent_message_board_notification",
        "codex_internal_context",
        "goal_context",
        "additional_context",
        "hook_prompt",
        "skill",
    ];
    TAGS.iter()
        .find_map(|&tag| opening(after_open, tag).map(|body| (tag, body)))
}

fn opening<'a>(after_open: &'a str, tag: &str) -> Option<&'a str> {
    let suffix = after_open.strip_prefix(tag)?;
    if let Some(body) = suffix.strip_prefix('>') {
        Some(body)
    } else if suffix.starts_with([' ', '\t', '\n', '\r']) {
        // Don't search past a second marker when parsing malformed attributes.
        let end = suffix.find(['<', '>']);
        Some(
            end.filter(|&n| suffix.as_bytes()[n] == b'>')
                .map_or("", |n| &suffix[n + 1..]),
        )
    } else {
        None
    }
}

fn after_wrapper<'a>(tag: &str, mut body: &'a str) -> Option<&'a str> {
    let close = format!("/{tag}>");
    let mut depth = 1;
    while let Some((_, after_open)) = body.split_once('<') {
        if let Some(rest) = after_open.strip_prefix(&close) {
            depth -= 1;
            if depth == 0 {
                return Some(rest);
            }
            body = rest;
        } else if let Some(nested) = opening(after_open, tag) {
            depth += 1;
            body = nested;
        } else {
            body = after_open;
        }
    }
    None
}

/// Bound JSON string bytes as well as UTF-8 bytes, using the same escape costs
/// as the native text shown elsewhere on the phone. Cut only at a character
/// boundary and mark a shortened message separately from the history flag.
fn fit_text(mut text: String) -> String {
    let mut used = 0;
    let mut keep = 0;
    for (index, c) in text.char_indices() {
        used += match c {
            '"' | '\\' | '\u{8}' | '\u{c}' | '\n' | '\r' | '\t' => 2,
            '\0'..='\u{1f}' => 6,
            _ => c.len_utf8(),
        };
        if used > MAX_TEXT {
            text.truncate(keep);
            text.push_str(CUT);
            break;
        }
        if used <= MAX_TEXT - CUT.len() {
            keep = index + c.len_utf8();
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    const DATE: &str = "2026-11-20T17:10:04.123Z";

    fn claude(role: &str, content: Value) -> Value {
        json!({"timestamp":DATE, "type":role, "isSidechain":false,
            "message":{"role":role, "content":content}})
    }

    fn codex(role: &str, content: Value) -> Value {
        json!({"timestamp":DATE, "type":"response_item",
            "payload":{"type":"message", "role":role, "content":content}})
    }

    fn preview(
        harness: HarnessKind,
        records: impl IntoIterator<Item = Value>,
        before: Option<Timestamp>,
    ) -> (Vec<OutsideMessage>, bool) {
        let mut file = tempfile::tempfile().unwrap();
        for record in records {
            writeln!(file, "{record}").unwrap();
        }
        messages(harness, &mut file, before).unwrap()
    }

    fn roles_and_text(messages: &[OutsideMessage]) -> Vec<(OutsideRole, &str)> {
        messages
            .iter()
            .map(|msg| (msg.role, msg.text.as_str()))
            .collect()
    }

    #[test]
    fn claude_keeps_prompts_and_prose_but_not_tools_or_synthetic_messages() {
        let mut sidechain = claude("assistant", json!("private helper text"));
        sidechain["isSidechain"] = json!(true);
        let mut meta = claude("user", json!("injected outside a wrapper"));
        meta["isMeta"] = json!(true);
        let mut summary = claude("user", json!("old internal context"));
        summary["isCompactSummary"] = json!(true);
        let mut error = claude("assistant", json!("native service error"));
        error["message"]["model"] = json!("<synthetic>");

        let (found, truncated) = preview(
            HarnessKind::ClaudeCode,
            [
                claude("user", json!("Check the label.")),
                sidechain,
                meta,
                summary,
                error,
                claude(
                    "user",
                    json!([
                        {"type":"text", "text":"<system-reminder>private instructions</system-reminder>\nTry the long label."},
                        {"type":"image", "source":{"data":"not text"}},
                        {"type":"text", "text":"Leave the short one alone."},
                    ]),
                ),
                claude(
                    "user",
                    json!([
                        {"type":"tool_result", "content":"tool data"},
                        {"type":"text", "text":"hook data beside the tool response"},
                    ]),
                ),
                claude(
                    "user",
                    json!(
                        "<local-command-caveat>note</local-command-caveat><command-name>/test</command-name><command-args>local arguments</command-args>"
                    ),
                ),
                claude(
                    "user",
                    json!(
                        "<teammate-message teammate_id=\"helper\">private note</teammate-message>"
                    ),
                ),
                json!({"type":"system","subtype":"compact_boundary","summary":"hidden"}),
                claude(
                    "assistant",
                    json!([
                        {"type":"thinking", "thinking":"hidden reasoning"},
                        {"type":"tool_use", "name":"Read", "input":{"path":"private"}},
                        {"type":"text", "text":"It fits. Try `<button>` next."},
                    ]),
                ),
            ],
            None,
        );
        assert!(!truncated);
        assert_eq!(
            roles_and_text(&found),
            [
                (OutsideRole::Person, "Check the label."),
                (
                    OutsideRole::Person,
                    "Try the long label.\nLeave the short one alone."
                ),
                (OutsideRole::Agent, "It fits. Try `<button>` next."),
            ]
        );
    }

    #[test]
    fn codex_uses_durable_prose_not_its_event_mirrors_or_model_context() {
        let (found, truncated) = preview(
            HarnessKind::Codex,
            [
                json!({"type":"session_meta", "payload":{"instructions":"hidden"}}),
                codex(
                    "user",
                    json!([
                        {"type":"input_text","text":"# AGENTS.md instructions for /example\n\n<INSTRUCTIONS>do not show</INSTRUCTIONS>"},
                        {"type":"input_text","text":"<environment_context><cwd>/example</cwd></environment_context>"},
                        {"type":"input_text","text":"<user_instructions>hidden</user_instructions>\n## My request for Codex:\nCheck the label."},
                        {"type":"input_image","image_url":"data:image/png;base64,not-text"},
                    ]),
                ),
                json!({"type":"event_msg","payload":{"type":"user_message","message":"Check the label."}}),
                codex(
                    "developer",
                    json!([{"type":"input_text","text":"private developer prompt"}]),
                ),
                codex(
                    "user",
                    json!([{"type":"input_text","text":"<user_shell_command>private shell result</user_shell_command>"}]),
                ),
                codex(
                    "user",
                    json!([{"type":"input_text","text":"Another language model started to solve this problem and produced a summary of its thinking process.\nprivate summary"}]),
                ),
                json!({"type":"compacted","payload":{"message":"hidden"}}),
                json!({"type":"response_item","payload":{"type":"function_call_output","output":"tool output"}}),
                json!({"type":"event_msg","payload":{"type":"agent_message","message":"It fits."}}),
                codex(
                    "assistant",
                    json!([
                        {"type":"output_text","text":"It fits."},
                        {"type":"input_text","text":"not assistant output"},
                        {"type":"output_text","text":"There is room for a larger font."},
                    ]),
                ),
            ],
            None,
        );
        assert!(!truncated);
        assert_eq!(
            roles_and_text(&found),
            [
                (OutsideRole::Person, "Check the label."),
                (
                    OutsideRole::Agent,
                    "It fits.\nThere is room for a larger font."
                ),
            ]
        );
    }

    #[test]
    fn before_is_exclusive_and_undated_records_are_not_assumed_old() {
        let mut older = claude("user", json!("Before"));
        older["timestamp"] = json!("2026-11-20T12:10:04.122900-05:00");
        let at = Timestamp(1_795_194_604_123);
        let equal = claude("assistant", json!("Exactly at cutoff"));
        let mut newer = claude("assistant", json!("After"));
        newer["timestamp"] = json!("2026-11-20T17:10:04.124Z");
        let mut undated = claude("assistant", json!("Unknown date"));
        undated["timestamp"] = json!("unparseable");
        let records = [older, equal, newer, undated];
        let (found, truncated) = preview(HarnessKind::ClaudeCode, records.clone(), Some(at));
        assert!(!truncated);
        assert_eq!(roles_and_text(&found), [(OutsideRole::Person, "Before")]);
        assert_eq!(found[0].at, Some(Timestamp(at.0 - 1)));
        let (all, _) = preview(HarnessKind::ClaudeCode, records, None);
        assert_eq!(all[1].at, Some(at));
        assert_eq!(all[3].at, None);
    }

    #[test]
    fn tail_never_accepts_a_line_fragment_that_looks_like_a_complete_record() {
        let boundary = claude("user", json!("At the tail boundary"));
        let newest = claude("assistant", json!("Newest intact record"));
        let mut tail = format!("{boundary}\n").into_bytes();
        let newest = format!("\n{newest}\n");
        tail.resize(MAX_SCAN as usize - newest.len(), b'x');
        tail.extend(newest.bytes());
        for intact in [false, true] {
            let mut file = tempfile::tempfile().unwrap();
            writeln!(file, "{}", claude("user", json!("Outside the tail"))).unwrap();
            file.write_all(if intact {
                b"end of older line\n"
            } else {
                b"partial line "
            })
            .unwrap();
            file.write_all(&tail).unwrap();
            let (found, truncated) = messages(HarnessKind::ClaudeCode, &mut file, None).unwrap();
            assert!(truncated);
            assert_eq!(found.len(), if intact { 2 } else { 1 });
            assert_eq!(found.last().unwrap().text, "Newest intact record");
            if intact {
                assert_eq!(found[0].text, "At the tail boundary");
            }
        }
    }

    #[test]
    fn oversized_and_malformed_lines_do_not_hide_neighboring_messages() {
        let mut file = tempfile::tempfile().unwrap();
        writeln!(
            file,
            "{}\r",
            claude("user", json!("Before the broken rows"))
        )
        .unwrap();
        writeln!(file, "{}", claude("user", json!("x".repeat(MAX_LINE)))).unwrap();
        file.write_all(b"unparseable\n\xff\n").unwrap();
        write!(file, "{}", claude("assistant", json!("Complete at EOF"))).unwrap();
        let (found, truncated) = messages(HarnessKind::ClaudeCode, &mut file, None).unwrap();
        assert!(truncated);
        assert_eq!(
            roles_and_text(&found),
            [
                (OutsideRole::Person, "Before the broken rows"),
                (OutsideRole::Agent, "Complete at EOF"),
            ]
        );
        file.write_all(b"\n{\"type\":\"assistant\"").unwrap();
        assert_eq!(
            messages(HarnessKind::ClaudeCode, &mut file, None).unwrap(),
            (found, truncated)
        );
    }

    #[test]
    fn count_limit_retains_the_newest_messages_in_file_order() {
        let (found, truncated) = preview(
            HarnessKind::ClaudeCode,
            (0..32).map(|i| claude("user", json!(format!("message {i}")))),
            None,
        );
        assert!(truncated);
        assert_eq!(found.len(), MAX_MESSAGES);
        for (i, message) in found.iter().enumerate() {
            assert_eq!(message.text, format!("message {}", i + 2));
        }
        let (_, truncated) = preview(
            HarnessKind::ClaudeCode,
            (0..30).map(|i| claude("user", json!(format!("message {i}")))),
            None,
        );
        assert!(!truncated);
    }

    #[test]
    fn byte_limits_include_json_escaping_and_mark_utf8_safe_cuts() {
        let text = "\"\\🦀\n\u{1}".repeat(MAX_TEXT / 2);
        let clipped = fit_text(text.clone());
        assert!(text.starts_with(clipped.strip_suffix(CUT).unwrap()));
        assert!(serde_json::to_vec(&clipped).unwrap().len() - 2 <= MAX_TEXT);
        let exact = "x".repeat(MAX_TEXT);
        assert_eq!(fit_text(exact.clone()), exact);

        let (found, truncated) = preview(
            HarnessKind::ClaudeCode,
            (0..30).map(|i| claude("user", json!(format!("{i}: {text}")))),
            None,
        );
        assert!(truncated);
        assert!(found.len() < MAX_MESSAGES);
        assert!(found.last().unwrap().text.starts_with("29: "));
        assert!(serde_json::to_vec(&found).unwrap().len() <= MAX_PREVIEW);
        assert!(serde_json::to_vec(&found).unwrap().len() > MAX_PREVIEW - MAX_TEXT - 100);
    }

    #[test]
    fn nested_or_unclosed_wrappers_do_not_leak_their_bodies() {
        assert_eq!(plain_text("A <system-reminder>outer<system-reminder>inner</system-reminder>outer</system-reminder> B").as_deref(), Some("A  B"));
        assert_eq!(
            plain_text("A\n<system-reminder>unfinished").as_deref(),
            Some("A")
        );
        assert_eq!(plain_text("<system-reminder attribute=\"unfinished"), None);
        assert_eq!(
            plain_text("<some-other-tag>literal</some-other-tag>").as_deref(),
            Some("<some-other-tag>literal</some-other-tag>")
        );
    }
}
