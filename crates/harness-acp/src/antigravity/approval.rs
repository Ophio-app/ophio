// SPDX-License-Identifier: Apache-2.0
//! agy's `session/request_permission` requests, shown as Ophio approvals and
//! answered with exactly one of the options agy offered.
//!
//! Allow is only ever agy's "allow once" option: an "always" option would
//! let later requests through without the person, which Ophio's one-effect
//! approval never grants. A question agy asks the person comes through the
//! same request, with a tool call id starting `interaction_` and the
//! answers as its options. An effectful tool is still a permission request
//! even if its id looks like a question.
use ports::{
    HarnessError, NativeApproval,
    request_facts::{FileChange, Subject},
    tool_approval::{Preview, kept, native_detail, previewed, raw_request, text_change, visible},
};
use protocol::{
    command::ApprovalDecision,
    model::{
        ApprovalDetailLine, ApprovalKind, ApprovalLineChange, ApprovalQuestion,
        ApprovalQuestionOption,
    },
};
use serde_json::{Value, json};

const QUESTION_PREFIX: &str = "interaction_";
const MAX_OPTIONS: usize = 8;

fn bounded(text: &str, limit: usize, shortened: &mut bool) -> String {
    if text.chars().count() <= limit {
        text.into()
    } else {
        *shortened = true;
        text.chars().take(limit - 1).chain(['…']).collect()
    }
}

/// The command a tool call runs, under any of the names agy has used.
pub(crate) fn command_of(raw: &Value) -> Option<&str> {
    ["CommandLine", "commandLine", "command_line", "command"]
        .iter()
        .find_map(|key| raw.get(*key).and_then(Value::as_str))
        .filter(|c| !c.trim().is_empty())
}

/// Where it runs it.
pub(crate) fn cwd_of(raw: &Value) -> Option<&str> {
    [
        "Cwd",
        "WorkingDirectory",
        "working_dir",
        "workingDir",
        "cwd",
    ]
    .iter()
    .find_map(|key| raw.get(*key).and_then(Value::as_str))
    .filter(|c| !c.trim().is_empty())
}

/// A URL a fetch would open.
fn url_of(raw: &Value) -> Option<&str> {
    ["Url", "url", "URL"]
        .iter()
        .find_map(|key| raw.get(*key).and_then(Value::as_str))
        .filter(|c| !c.trim().is_empty())
}

/// The paths a tool call names: its locations, then its diffs.
pub(crate) fn paths_of(call: &Value) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let mut add = |path: Option<&str>| {
        if let Some(path) = path.filter(|p| !p.is_empty())
            && !paths.iter().any(|p| p == path)
        {
            paths.push(path.into());
        }
    };
    for location in call
        .get("locations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        add(location.get("path").and_then(Value::as_str));
    }
    for item in call
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if item.get("type").and_then(Value::as_str) == Some("diff") {
            add(item.get("path").and_then(Value::as_str));
        }
    }
    paths
}

#[derive(Debug, Clone)]
pub(crate) struct Offered {
    pub id: String,
    pub name: String,
    pub kind: String,
}

/// One request waiting for the person.
#[derive(Debug)]
pub(crate) struct PendingApproval {
    /// The JSON-RPC id agy is waiting on.
    pub id: Value,
    pub params: Value,
}

impl PendingApproval {
    pub fn call(&self) -> &Value {
        &self.params["toolCall"]
    }
    pub fn call_id(&self) -> Option<&str> {
        self.call().get("toolCallId").and_then(Value::as_str)
    }
    /// A question agy asks the person, rather than a permission.
    pub fn is_question(&self) -> bool {
        !matches!(
            self.tool_kind(),
            "execute" | "edit" | "delete" | "move" | "fetch"
        ) && self
            .call_id()
            .is_some_and(|id| id.starts_with(QUESTION_PREFIX))
    }
    pub fn key(&self) -> String {
        match &self.id {
            Value::String(text) => format!("s:{text}"),
            other => format!("n:{other}"),
        }
    }
    pub fn options(&self) -> Vec<Offered> {
        self.params
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|o| {
                Some(Offered {
                    id: o.get("optionId")?.as_str()?.to_owned(),
                    name: o
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    kind: o
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                })
            })
            .collect()
    }
    /// Whether agy offers to be told no just this once. Without it a deny
    /// is answered as cancelled, which agy isn't known to take as a no.
    pub(crate) fn declines_once(&self) -> bool {
        self.option_of("reject_once").is_some()
    }
    fn option_of(&self, kind: &str) -> Option<String> {
        self.one_time_options()
            .into_iter()
            .find(|option| option.kind == kind)
            .map(|option| option.id)
    }
    fn tool_kind(&self) -> &str {
        self.call()
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
    }
    fn raw(&self) -> &Value {
        &self.call()["rawInput"]
    }
    /// Whether a read-only run can give this answer: only Deny, and an
    /// answer to a question.
    pub fn read_only_decision(&self, decision: &ApprovalDecision) -> bool {
        matches!(decision, ApprovalDecision::Deny { .. })
            || (self.is_question() && matches!(decision, ApprovalDecision::Answer { .. }))
    }
    /// What a request is, for remembering that the person declined it:
    /// what it would do, never agy's ids for it.
    pub fn declined_key(&self) -> String {
        let call = self.call();
        format!(
            "{}\n{}\n{}\n{}",
            self.tool_kind(),
            call.get("title")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            self.raw(),
            paths_of(call).join("\n"),
        )
    }
    /// The reply identifies an option by id alone. Never send an id shared
    /// with another option: it may let Antigravity do more than Ophio meant.
    fn one_time_options(&self) -> Vec<Offered> {
        let mut options = self.options();
        let mut seen = std::collections::HashSet::new();
        let mut ambiguous = std::collections::HashSet::new();
        for option in &options {
            if !seen.insert(&option.id) {
                ambiguous.insert(option.id.clone());
            }
        }
        options.retain(|o| {
            matches!(o.kind.as_str(), "allow_once" | "reject_once") && !ambiguous.contains(&o.id)
        });
        options
    }
    /// The question agy asks, with the options as its answers.
    fn question(&self) -> Option<ApprovalQuestion> {
        if !self.is_question() {
            return None;
        }
        let options = self.one_time_options();
        if options.is_empty() || options.len() > MAX_OPTIONS {
            return None;
        }
        let mut labels = std::collections::HashSet::new();
        let options = options
            .iter()
            .map(|o| {
                let label = if o.name.trim().is_empty() {
                    o.id.clone()
                } else {
                    o.name.clone()
                };
                (label.chars().count() <= 200 && labels.insert(label.clone())).then_some(
                    ApprovalQuestionOption {
                        label,
                        description: None,
                    },
                )
            })
            .collect::<Option<Vec<_>>>()?;
        let question = self
            .call()
            .get("title")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty() && t.chars().count() <= 1000)
            .unwrap_or("Choose an option.")
            .to_owned();
        Some(ApprovalQuestion {
            id: Some("ophio-question-0".into()),
            header: None,
            question,
            options,
            multi_select: false,
            secret: false,
        })
    }
    pub fn event(&self) -> NativeApproval {
        let call = self.call();
        let raw = self.raw();
        let mut shortened = false;
        let line = |label: Option<&str>, text: &str, code: bool| {
            Preview::Line(ApprovalDetailLine {
                label: label.map(Into::into),
                text: text.into(),
                code,
                change: None,
            })
        };
        let title_text = call
            .get("title")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty());
        let question = self.question();
        let mut lines = Vec::new();
        let (kind, title, scope, subject) = if let Some(question) = &question {
            lines.push(line(None, &question.question, false));
            for option in &question.options {
                lines.push(line(None, &option.label, false));
            }
            (
                ApprovalKind::Question,
                visible(&bounded(&question.question, 200, &mut shortened)),
                "this question",
                Subject::None,
            )
        } else {
            match self.tool_kind() {
                "execute" => {
                    let command = command_of(raw);
                    if let Some(command) = command {
                        lines.push(line(None, command, true));
                    }
                    if let Some(cwd) = cwd_of(raw) {
                        lines.push(line(Some("In"), cwd, true));
                    }
                    (
                        ApprovalKind::Command,
                        "Approve a command".into(),
                        "this command once",
                        command.map_or(Subject::None, |command| Subject::Command {
                            command: command.into(),
                            cwd: cwd_of(raw).map(Into::into),
                        }),
                    )
                }
                "edit" | "delete" | "move" => {
                    let paths = paths_of(call);
                    for item in call
                        .get("content")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter(|i| i.get("type").and_then(Value::as_str) == Some("diff"))
                    {
                        let path = item.get("path").and_then(Value::as_str).unwrap_or_default();
                        lines.push(line(Some("File"), path, true));
                        let new = item
                            .get("newText")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        match item.get("oldText").and_then(Value::as_str) {
                            Some(old) => lines.push(Preview::Change(kept(text_change(old, new)))),
                            None => lines.push(Preview::Change(kept(
                                ports::tool_approval::whole_change(new, ApprovalLineChange::Added),
                            ))),
                        }
                    }
                    if !lines.iter().any(|l| matches!(l, Preview::Change(_))) {
                        for path in &paths {
                            lines.push(line(Some("File"), path, true));
                        }
                    }
                    let changes = paths
                        .iter()
                        .map(|p| {
                            if self.tool_kind() == "delete" {
                                FileChange::Delete(p.clone())
                            } else {
                                FileChange::Change(p.clone())
                            }
                        })
                        .collect();
                    (
                        ApprovalKind::FileEdit,
                        "Approve file changes".into(),
                        "these file changes once",
                        Subject::Files {
                            changes,
                            grant_root: None,
                        },
                    )
                }
                "fetch" => {
                    let url = url_of(raw);
                    if let Some(url) = url {
                        lines.push(line(Some("Address"), url, true));
                    }
                    (
                        ApprovalKind::Network,
                        "Approve a web request".into(),
                        "this request once",
                        url.map_or(Subject::None, |u| Subject::Url(u.into())),
                    )
                }
                "read" | "search" => {
                    let paths = paths_of(call);
                    for path in &paths {
                        lines.push(line(Some("Reads"), path, true));
                    }
                    (
                        ApprovalKind::Tool,
                        "Approve reading files".into(),
                        "this read once",
                        paths
                            .first()
                            .map_or(Subject::None, |p| Subject::Reads(p.clone())),
                    )
                }
                _ => {
                    if !raw.is_null() {
                        lines.push(line(Some("Input"), &raw.to_string(), true));
                    }
                    (
                        ApprovalKind::Tool,
                        "Approve a tool".into(),
                        "this tool call once",
                        Subject::None,
                    )
                }
            }
        };
        // agy's own words for what it asks, when they say more than the kind.
        let headline = (question.is_none())
            .then_some(title_text)
            .flatten()
            .and_then(|t| ports::tool_approval::headline(t, &mut shortened));
        // agy's own warning about an option, as it would show it.
        for option in self
            .params
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(warning) = option
                .pointer("/_meta/agy.security.warning/message")
                .and_then(Value::as_str)
            {
                lines.push(line(Some("Antigravity warns"), warning, false));
                break;
            }
        }
        let lines = previewed(lines, &mut shortened);
        let (detail, detail_lines) = native_detail(lines, &mut shortened);
        NativeApproval {
            native_request_id: self.key(),
            kind,
            title,
            headline,
            subject,
            detail,
            detail_lines,
            questions: question.into_iter().collect(),
            raw_request: Some(raw_request(&self.params)),
            scope: scope.into(),
            shortened,
            tool_call: self.call_id().map(Into::into),
        }
    }
    /// agy's answer for a decision: an option it offered, or cancelled.
    pub fn response(&self, decision: &ApprovalDecision) -> Result<Value, HarnessError> {
        let invalid = || {
            HarnessError::Unsupported(
                "Antigravity can’t take that answer for this request. It’s still waiting; answer it another way or deny it.".into(),
            )
        };
        let selected = |id: String| json!({"outcome": {"outcome": "selected", "optionId": id}});
        if self.is_question() {
            return match decision {
                ApprovalDecision::Deny { .. } => Ok(cancelled()),
                ApprovalDecision::Answer { text, answers } => {
                    let options = self.one_time_options();
                    let label = |o: &Offered| {
                        if o.name.trim().is_empty() {
                            o.id.clone()
                        } else {
                            o.name.clone()
                        }
                    };
                    let chosen = match answers.as_slice() {
                        [one] if one.choices.len() == 1 => one.choices[0].as_str(),
                        [] => text.trim(),
                        _ => return Err(invalid()),
                    };
                    options
                        .iter()
                        .find(|o| label(o) == chosen || o.id == chosen)
                        .map(|o| selected(o.id.clone()))
                        .ok_or_else(|| {
                            HarnessError::Unsupported(
                                "Antigravity only takes one of the answers it offered. Choose one of them.".into(),
                            )
                        })
                }
                ApprovalDecision::Allow => Err(invalid()),
            };
        }
        match decision {
            // Never an "always" option: that would let later requests by.
            ApprovalDecision::Allow => self
                .option_of("allow_once")
                .map(selected)
                .ok_or_else(|| {
                    HarnessError::Unsupported(
                        "Antigravity offered no way to allow just this once, so it can’t be allowed from Ophio. Deny it, or stop the task.".into(),
                    )
                }),
            // Never "always reject" either: it would change agy's own settings.
            ApprovalDecision::Deny { .. } => Ok(self
                .option_of("reject_once")
                .map_or_else(cancelled, selected)),
            ApprovalDecision::Answer { .. } => Err(invalid()),
        }
    }
}

/// The answer that grants nothing.
pub(crate) fn cancelled() -> Value {
    json!({"outcome": {"outcome": "cancelled"}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::command::QuestionAnswer;

    fn command() -> PendingApproval {
        PendingApproval {
            id: json!(7),
            params: json!({
                "sessionId": "s",
                "toolCall": {"toolCallId": "call-1", "title": "Run cargo test", "kind": "execute",
                             "rawInput": {"CommandLine": "cargo test", "Cwd": "/work"}},
                "options": [
                    {"optionId": "always", "name": "Always allow", "kind": "allow_always",
                     "_meta": {"agy.security.warning": {"title": "Careful", "message": "This allows every command."}}},
                    {"optionId": "once", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "no", "name": "Reject", "kind": "reject_once"}
                ]
            }),
        }
    }

    #[test]
    fn allow_is_only_ever_once() {
        let request = command();
        assert_eq!(
            request.response(&ApprovalDecision::Allow).unwrap(),
            json!({"outcome": {"outcome": "selected", "optionId": "once"}})
        );
        assert_eq!(
            request
                .response(&ApprovalDecision::Deny { reason: None })
                .unwrap(),
            json!({"outcome": {"outcome": "selected", "optionId": "no"}})
        );
        let mut only_always = command();
        only_always.params["options"] =
            json!([{"optionId": "always", "name": "Always", "kind": "allow_always"}]);
        assert!(only_always.response(&ApprovalDecision::Allow).is_err());
        assert_eq!(
            only_always
                .response(&ApprovalDecision::Deny { reason: None })
                .unwrap(),
            cancelled()
        );
    }

    #[test]
    fn a_command_card_shows_the_command_and_agy_warning() {
        let event = command().event();
        assert_eq!(event.kind, ApprovalKind::Command);
        assert_eq!(
            event.subject,
            Subject::Command {
                command: "cargo test".into(),
                cwd: Some("/work".into())
            }
        );
        let detail = event.detail.unwrap();
        assert!(detail.contains("cargo test") && detail.contains("every command"));
        assert_eq!(event.tool_call.as_deref(), Some("call-1"));
        assert_eq!(event.native_request_id, "n:7");
    }

    #[test]
    fn a_question_is_answered_with_one_of_its_options() {
        let request = PendingApproval {
            id: json!("q"),
            params: json!({
                "sessionId": "s",
                "toolCall": {"toolCallId": "interaction_1", "title": "Which colour?"},
                "options": [{"optionId": "a", "name": "Red", "kind": "allow_once"},
                            {"optionId": "b", "name": "Blue", "kind": "allow_once"}]
            }),
        };
        let event = request.event();
        assert_eq!(event.kind, ApprovalKind::Question);
        assert_eq!(event.questions[0].question, "Which colour?");
        let answer = ApprovalDecision::Answer {
            text: "Blue".into(),
            answers: vec![QuestionAnswer {
                id: Some("ophio-question-0".into()),
                question: "Which colour?".into(),
                choices: vec!["Blue".into()],
            }],
        };
        assert_eq!(
            request.response(&answer).unwrap(),
            json!({"outcome": {"outcome": "selected", "optionId": "b"}})
        );
        assert!(
            request
                .response(&ApprovalDecision::Answer {
                    text: "Green".into(),
                    answers: vec![]
                })
                .is_err()
        );
        assert_eq!(
            request
                .response(&ApprovalDecision::Deny { reason: None })
                .unwrap(),
            cancelled()
        );
        assert!(request.read_only_decision(&answer));
        assert!(!command().read_only_decision(&ApprovalDecision::Allow));
    }

    #[test]
    fn effectful_tools_are_not_questions_even_with_a_question_id_and_title() {
        let answer = ApprovalDecision::Answer {
            text: "Allow".into(),
            answers: vec![],
        };
        for (kind, expected) in [
            ("execute", ApprovalKind::Command),
            ("edit", ApprovalKind::FileEdit),
            ("delete", ApprovalKind::FileEdit),
            ("move", ApprovalKind::FileEdit),
            ("fetch", ApprovalKind::Network),
        ] {
            let mut request = command();
            request.params["toolCall"]["kind"] = json!(kind);
            request.params["toolCall"]["toolCallId"] = json!("interaction_1");
            request.params["toolCall"]["title"] = json!("Which option would you like?");

            assert!(!request.is_question(), "{kind}");
            let event = request.event();
            assert_eq!(event.kind, expected, "{kind}");
            assert!(event.questions.is_empty(), "{kind}");
            assert!(!request.read_only_decision(&answer), "{kind}");
            assert!(request.response(&answer).is_err(), "{kind}");
            assert_eq!(
                request.response(&ApprovalDecision::Allow).unwrap(),
                json!({"outcome": {"outcome": "selected", "optionId": "once"}}),
                "{kind}"
            );
        }
    }

    #[test]
    fn question_answers_only_select_unambiguous_one_time_options() {
        let request = PendingApproval {
            id: json!(1),
            params: json!({
                "toolCall": {"toolCallId": "interaction_1", "title": "Which option?"},
                "options": [
                    {"optionId": "a", "name": "Yes", "kind": "allow_once"},
                    {"optionId": "r", "name": "No", "kind": "reject_once"},
                    {"optionId": "aa", "name": "Always yes", "kind": "allow_always"},
                    {"optionId": "ra", "name": "Always no", "kind": "reject_always"},
                    {"optionId": "uk", "name": "Unknown", "kind": "unexpected"},
                    {"optionId": "nk", "name": "No kind"},
                    {"optionId": "dup", "name": "Ambiguous once", "kind": "allow_once"},
                    {"optionId": "dup", "name": "Ambiguous always", "kind": "allow_always"}
                ]
            }),
        };
        let event = request.event();
        assert_eq!(event.kind, ApprovalKind::Question);
        let labels: Vec<_> = event.questions[0]
            .options
            .iter()
            .map(|o| o.label.as_str())
            .collect();
        assert_eq!(labels, ["Yes", "No"]);

        let answer = |choice: &str| ApprovalDecision::Answer {
            text: choice.into(),
            answers: vec![],
        };
        for (choice, id) in [("Yes", "a"), ("a", "a"), ("No", "r"), ("r", "r")] {
            assert_eq!(
                request.response(&answer(choice)).unwrap(),
                json!({"outcome": {"outcome": "selected", "optionId": id}})
            );
        }
        for choice in [
            "aa",
            "Always yes",
            "ra",
            "Always no",
            "uk",
            "Unknown",
            "nk",
            "No kind",
            "dup",
            "Ambiguous once",
            "Ambiguous always",
        ] {
            assert!(request.response(&answer(choice)).is_err(), "{choice}");
        }
    }

    #[test]
    fn ambiguous_permission_choices_cannot_give_more_access() {
        let mut request = command();
        request.params["options"].as_array_mut().unwrap().extend([
            json!({"optionId": "once", "kind": "allow_always"}),
            json!({"optionId": "no", "kind": "allow_always"}),
        ]);
        assert!(request.response(&ApprovalDecision::Allow).is_err());
        assert_eq!(
            request
                .response(&ApprovalDecision::Deny { reason: None })
                .unwrap(),
            cancelled()
        );
    }

    #[test]
    fn an_edit_card_lists_its_files() {
        let request = PendingApproval {
            id: json!(1),
            params: json!({
                "toolCall": {"toolCallId": "e", "title": "Edit a.rs", "kind": "edit",
                    "content": [{"type": "diff", "path": "/w/a.rs", "oldText": "a\n", "newText": "b\n"}]},
                "options": [{"optionId": "once", "kind": "allow_once"}]
            }),
        };
        let event = request.event();
        assert_eq!(event.kind, ApprovalKind::FileEdit);
        assert_eq!(
            event.subject,
            Subject::Files {
                changes: vec![FileChange::Change("/w/a.rs".into())],
                grant_root: None
            }
        );
    }
}
