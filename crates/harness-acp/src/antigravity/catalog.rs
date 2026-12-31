// SPDX-License-Identifier: Apache-2.0
//! The models, thinking levels and modes agy lists in a session's
//! `configOptions` and `modes`. Every model it lists is offered as listed;
//! which of them a person sees is decided elsewhere.
use protocol::capability::{EffortOption, ModelDetails, ModelOption};
use serde_json::Value;

/// The config option agy names its models by.
pub(crate) const MODEL: &str = "model";
/// The config option agy names its thinking levels by.
pub(crate) const THOUGHT: &str = "thought_level";
const MAX_CHOICES: usize = 64;

/// One value a config option can take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Choice {
    pub id: String,
    pub name: String,
}

/// The config option with this id, or else this category, in a
/// `configOptions` list.
pub(crate) fn option<'a>(config_options: Option<&'a Value>, id: &str) -> Option<&'a Value> {
    let options = config_options?.as_array()?;
    options
        .iter()
        .find(|o| o.get("id").and_then(Value::as_str) == Some(id))
        .or_else(|| {
            options
                .iter()
                .find(|o| o.get("category").and_then(Value::as_str) == Some(id))
        })
}

/// The option's id, as `session/set_config_option` names it.
pub(crate) fn option_id(option: &Value) -> Option<&str> {
    option.get("id").and_then(Value::as_str)
}

/// The option's current value.
pub(crate) fn current(option: &Value) -> Option<&str> {
    option.get("currentValue").and_then(Value::as_str)
}

/// Every value a select option lists, flat or in groups, in its order.
pub(crate) fn values(option: &Value) -> Vec<Choice> {
    let mut found = Vec::new();
    let mut add = |item: &Value| {
        let Some(id) = item
            .get("value")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 128)
        else {
            return;
        };
        if found.len() >= MAX_CHOICES || found.iter().any(|c: &Choice| c.id == id) {
            return;
        }
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty() && name.len() <= 256)
            .unwrap_or(id);
        found.push(Choice {
            id: id.into(),
            name: name.into(),
        });
    };
    for item in option
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match item.get("options").and_then(Value::as_array) {
            // A group: its name heads the values within it.
            Some(group) => group.iter().for_each(&mut add),
            None => add(item),
        }
    }
    found
}

/// The session modes agy lists, by id.
pub(crate) fn modes(session: &Value) -> Vec<String> {
    let listed = session
        .pointer("/modes/availableModes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("id").and_then(Value::as_str))
        .map(str::to_owned);
    let in_options = option(session.get("configOptions"), "mode")
        .map(values)
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.id);
    let mut all: Vec<String> = Vec::new();
    for id in listed.chain(in_options) {
        if !all.contains(&id) {
            all.push(id);
        }
    }
    all
}

pub(crate) fn effort_label(id: &str) -> String {
    match id {
        "minimal" => "Minimal".into(),
        "low" => "Low".into(),
        "medium" => "Medium".into(),
        "high" => "High".into(),
        _ => id.replace(['_', '-'], " "),
    }
}

/// What agy accepts in a message beside text, as its `initialize` says. ACP
/// says it for the connection, not per model, and has nothing for video.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Takes {
    pub image: bool,
    pub audio: bool,
}

impl Takes {
    /// From agy's `agentCapabilities`.
    pub(crate) fn of(capabilities: &Value) -> Self {
        let takes = |kind: &str| {
            (capabilities.get("promptCapabilities"))
                .and_then(|prompt| prompt.get(kind))
                .and_then(Value::as_bool)
                == Some(true)
        };
        Self {
            image: takes("image"),
            audio: takes("audio"),
        }
    }

    /// As a model's `input_modalities`.
    fn modalities(self) -> Vec<String> {
        [(true, "text"), (self.image, "image"), (self.audio, "audio")]
            .into_iter()
            .filter(|(takes, _)| *takes)
            .map(|(_, kind)| kind.to_owned())
            .collect()
    }
}

/// What a session lists: its models, each with the thinking levels agy
/// offered once it was chosen, and the model and level it started with.
pub(crate) struct Listed {
    pub models: Vec<ModelOption>,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
}

/// The catalog a discovery session read. `per_model` holds the
/// `configOptions` agy answered with after each model was chosen; a model
/// missing from it is offered with the levels the session started with.
pub(crate) fn listed(session: &Value, per_model: &[(String, Value)], takes: Takes) -> Listed {
    let options = session.get("configOptions");
    let Some(model) = option(options, MODEL) else {
        return Listed {
            models: Vec::new(),
            default_model: None,
            default_effort: None,
        };
    };
    let default_model = current(model).map(str::to_owned);
    let start_thought = option(options, THOUGHT);
    let default_effort = start_thought.and_then(current).map(str::to_owned);
    let efforts_of = |thought: Option<&Value>| -> (Vec<EffortOption>, Option<String>) {
        let Some(thought) = thought else {
            return (Vec::new(), None);
        };
        let efforts = values(thought)
            .into_iter()
            .map(|c| EffortOption {
                label: effort_label(&c.id),
                id: c.id,
            })
            .collect::<Vec<_>>();
        let default = current(thought)
            .filter(|now| efforts.iter().any(|e| e.id == *now))
            .map(str::to_owned);
        (efforts, default)
    };
    let models = values(model)
        .into_iter()
        .map(|choice| {
            let own = per_model
                .iter()
                .find(|(id, _)| *id == choice.id)
                .map(|(_, options)| option(Some(options), THOUGHT));
            let (efforts, default_effort) = match own {
                // Chosen: what agy listed then, even nothing.
                Some(thought) => efforts_of(thought),
                None => efforts_of(start_thought),
            };
            let is_default = default_model.as_deref() == Some(choice.id.as_str());
            ModelOption {
                is_default,
                // agy marks none as made for computer use, and Ophio's
                // computer use doesn't run through it.
                suggested_for_computer_use: false,
                // ACP reports these for the session, not per model. Do not
                // infer video or audio blocks from a model or provider name.
                input_modalities: takes.modalities(),
                details: Some(ModelDetails {
                    alias: false,
                    efforts,
                    default_effort,
                }),
                id: choice.id,
                label: choice.name,
            }
        })
        .collect();
    Listed {
        models,
        default_model,
        default_effort,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn session() -> Value {
        json!({
            "configOptions": [
                {"id": "model", "category": "model", "type": "select", "currentValue": "gemini-3.8-flash",
                 "options": [
                    {"value": "gemini-3.8-flash", "name": "Gemini 3.8 Flash"},
                    {"group": "anthropic", "name": "Anthropic", "options": [
                        {"value": "claude-sonnet-4-6", "name": "Claude Sonnet 4.6 (Thinking)"}
                    ]},
                    {"value": "gpt-oss-120b-medium", "name": "GPT-OSS 120B (Medium)"}
                 ]},
                {"id": "thought_level", "category": "thought_level", "type": "select", "currentValue": "high",
                 "options": [{"value": "low", "name": "Low"}, {"value": "medium", "name": "Medium"}, {"value": "high", "name": "High"}]},
                {"id": "mode", "category": "mode", "type": "select", "currentValue": "default",
                 "options": [{"value": "default", "name": "Default"}, {"value": "plan", "name": "Plan"}]}
            ],
            "modes": {"currentModeId": "default", "availableModes": [{"id": "default"}, {"id": "accept-edits"}]}
        })
    }

    #[test]
    fn every_listed_model_is_offered_with_its_own_levels() {
        let only_high = json!([
            {"id": "model", "currentValue": "claude-sonnet-4-6", "options": []},
            {"id": "thought_level", "currentValue": "high", "options": [{"value": "high", "name": "High"}]}
        ]);
        let none = json!([{"id": "model", "currentValue": "gpt-oss-120b-medium", "options": []}]);
        let listed = listed(
            &session(),
            &[
                ("claude-sonnet-4-6".into(), only_high),
                ("gpt-oss-120b-medium".into(), none),
            ],
            Takes {
                image: true,
                audio: false,
            },
        );
        assert_eq!(listed.models[0].input_modalities, ["text", "image"]);
        // Sound is offered once agy says it takes it, and nothing it hasn't.
        for (said, taken) in [
            (json!({}), &["text"][..]),
            (
                json!({"image": true, "audio": true}),
                &["text", "image", "audio"],
            ),
            (json!({"audio": true, "video": true}), &["text", "audio"]),
        ] {
            let takes = Takes::of(&json!({"promptCapabilities": said}));
            assert_eq!(
                super::listed(&session(), &[], takes).models[0].input_modalities,
                taken
            );
        }
        let ids: Vec<_> = listed.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "gemini-3.8-flash",
                "claude-sonnet-4-6",
                "gpt-oss-120b-medium"
            ]
        );
        assert_eq!(listed.default_model.as_deref(), Some("gemini-3.8-flash"));
        assert_eq!(listed.default_effort.as_deref(), Some("high"));
        let efforts = |i: usize| {
            listed.models[i]
                .details
                .as_ref()
                .unwrap()
                .efforts
                .iter()
                .map(|e| e.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(efforts(0), ["low", "medium", "high"]);
        assert_eq!(efforts(1), ["high"]);
        assert!(efforts(2).is_empty());
        assert!(listed.models[0].is_default && !listed.models[1].is_default);
        assert_eq!(listed.models[1].label, "Claude Sonnet 4.6 (Thinking)");
    }

    #[test]
    fn modes_come_from_both_lists_once() {
        assert_eq!(modes(&session()), ["default", "accept-edits", "plan"]);
    }

    #[test]
    fn an_option_is_found_by_category_too() {
        let options = json!([{"id": "x", "category": "model", "options": []}]);
        assert_eq!(
            option_id(option(Some(&options), "model").unwrap()),
            Some("x")
        );
        assert!(option(Some(&options), "thought_level").is_none());
    }
}
