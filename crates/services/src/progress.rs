// SPDX-License-Identifier: Apache-2.0
//! A short view of this run, not another source of instructions or answers.
use protocol::{auth::Principal, model::*, time::Timestamp};
use pulldown_cmark::{Event, Parser, Tag};

pub(crate) fn visible(principal: Principal, agent: bool) -> bool {
    !agent && !matches!(principal, Principal::Channel { .. })
}

pub(crate) fn current(task: &Task, run: &Run) -> bool {
    task.current_run == Some(run.run_id)
        && run.ended_at.is_none()
        && !run.state.is_terminal()
        && run.state != RunState::ReconciliationRequired
        && task.checking.is_none()
}

pub(crate) fn update(
    task: &mut Task,
    run: &Run,
    now: Timestamp,
    change: impl FnOnce(&mut TaskProgress),
) {
    if !current(task, run) {
        return;
    }
    let mut next = task
        .progress
        .as_deref()
        .filter(|p| p.run_id == run.run_id)
        .cloned()
        .unwrap_or(TaskProgress {
            run_id: run.run_id,
            at: now,
            saying: None,
            doing: None,
            steps: Vec::new(),
        });
    change(&mut next);
    if task.progress.as_deref() != Some(&next) {
        next.at = now;
        task.progress = Some(Box::new(next));
    }
}

/// Keep the words that a person reads, not link destinations, code blocks
/// or a partial outcome. Stop at a sentence when the whole reply won't fit.
pub(crate) fn excerpt(
    message: &str,
    max: usize,
    sentences: usize,
    scrub: &impl Fn(&str) -> String,
) -> Option<String> {
    // Never parse a whole novel under the store lock. This prefix also fits
    // inside the timeline's budget, even when every byte needs escaping.
    let message = &message[..message.floor_char_boundary(16 * 1024)];
    let (body, _) = crate::reported::take(message);
    let mut words = String::new();
    let mut code = false;
    for event in Parser::new(&body) {
        match event {
            Event::Start(Tag::CodeBlock(_)) => code = true,
            Event::End(pulldown_cmark::TagEnd::CodeBlock) => code = false,
            Event::Text(text) | Event::Code(text) if !code => words.push_str(&text),
            Event::HardBreak | Event::SoftBreak | Event::Rule => words.push(' '),
            Event::End(tag)
                if !matches!(
                    tag,
                    pulldown_cmark::TagEnd::Link
                        | pulldown_cmark::TagEnd::Image
                        | pulldown_cmark::TagEnd::Emphasis
                        | pulldown_cmark::TagEnd::Strong
                ) =>
            {
                words.push(' ')
            }
            _ => {}
        }
    }
    // Markup or entities can split a secret in the original message. Mask
    // the words again after joining them, before any cut can break it up.
    let line = scrub(&crate::reported::plain(&words, 16 * 1024));
    if line.is_empty() {
        return None;
    }
    let mut end = None;
    let mut count = 0;
    for (i, c) in line.char_indices().take(max) {
        let after = i + c.len_utf8();
        if matches!(c, '.' | '?' | '!' | '。' | '！' | '？')
            && (line[after..].is_empty() || line[after..].starts_with(char::is_whitespace))
        {
            end = Some(after);
            count += 1;
            if count == sentences {
                return Some(line[..after].to_owned());
            }
        }
    }
    let Some((cut, _)) = line.char_indices().nth(max) else {
        return Some(line);
    };
    if let Some(end) = end {
        return Some(line[..end].to_owned());
    }
    let prefix = line[..cut].trim_end();
    let at = prefix
        .rfind(' ')
        .filter(|i| *i >= prefix.len() / 2)
        .unwrap_or_else(|| prefix.char_indices().next_back().unwrap().0);
    Some(format!("{}…", prefix[..at].trim_end()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_visible_words_up_to_a_sentence_or_character_boundary() {
        let say = |text: &str| excerpt(text, 280, usize::MAX, &str::to_owned);
        assert_eq!(
            say(
                "## **Ready**.\n\nI’m [checking](https://example.test) `task_id` now.\n```ophio-outcome\n{\"status\":"
            ),
            Some("Ready. I’m checking task_id now.".into())
        );
        assert_eq!(say("```ophio-outcome\n{}\n```"), None);
        assert_eq!(say("```rust\nlet a = 3;\n```"), None);
        assert_eq!(
            say(&format!("It passed. {}", "ü".repeat(290))),
            Some("It passed.".into())
        );
        assert_eq!(say(&"é".repeat(300)).unwrap().chars().count(), 280);
    }
}
