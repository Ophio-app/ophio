// SPDX-License-Identifier: Apache-2.0
//! Non-inference app-server model/list and config/read discovery.
use crate::{io, media};
use ports::HarnessError;
use protocol::capability::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    data: Vec<NativeModel>,
    next_cursor: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeModel {
    model: String,
    display_name: String,
    hidden: bool,
    is_default: bool,
    default_reasoning_effort: String,
    supported_reasoning_efforts: Vec<NativeEffort>,
    /// What it reads; versions before images were listed say nothing.
    #[serde(default)]
    input_modalities: Vec<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeEffort {
    reasoning_effort: String,
}

pub(crate) fn effort_label(id: &str) -> String {
    match id {
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "max" => "Maximum",
        "ultra" => "Ultra",
        _ => return id.replace(['_', '-'], " "),
    }
    .into()
}
fn parse_page(value: Value) -> Result<(Vec<ModelOption>, Option<String>), HarnessError> {
    let page: Page = serde_json::from_value(value).map_err(|_| failure())?;
    if page.data.len() > 255 {
        return Err(failure());
    }
    let mut models = Vec::new();
    for m in page.data.into_iter().filter(|m| !m.hidden) {
        if m.model.is_empty()
            || m.model.len() > 128
            || m.display_name.is_empty()
            || m.display_name.len() > 256
            || m.supported_reasoning_efforts.len() > 32
        {
            return Err(failure());
        }
        let efforts: Vec<_> = m
            .supported_reasoning_efforts
            .into_iter()
            .map(|e| EffortOption {
                label: effort_label(&e.reasoning_effort),
                id: e.reasoning_effort,
            })
            .collect();
        if efforts.iter().any(|e| e.id.is_empty() || e.id.len() > 64) {
            return Err(failure());
        }
        let default_effort = efforts
            .iter()
            .find(|e| e.id == m.default_reasoning_effort)
            .map(|e| e.id.clone());
        // "video" only as Codex lists it; `watchable` has the last word.
        let input_modalities = ["text", "image", "audio", "video"]
            .into_iter()
            .filter(|kind| m.input_modalities.iter().any(|v| v == kind))
            .map(str::to_owned)
            .collect();
        models.push(ModelOption {
            input_modalities,
            id: m.model,
            label: m.display_name,
            is_default: m.is_default,
            // Codex marks no model as made for computer use; its default
            // one, when it reads pictures of the screen, is the suggestion.
            suggested_for_computer_use: m.is_default
                && m.input_modalities.iter().any(|i| i == "image"),
            details: Some(ModelDetails {
                alias: false,
                efforts,
                default_effort,
            }),
        });
    }
    Ok((models, page.next_cursor))
}
/// A newer catalog can reach an older app-server. Report only inputs this
/// program's actual turn schema and this adapter can both send.
pub(crate) fn restrict_inputs(models: &mut [ModelOption], policy: &crate::modes::Policy) {
    for model in models {
        model.input_modalities.retain(|kind| match kind.as_str() {
            "text" => true,
            "image" => policy.image_input,
            "audio" => policy.audio_input,
            "video" => true,
            _ => false,
        });
        model.suggested_for_computer_use &= policy.image_input;
    }
}

/// Whether a model could use the video viewer: Codex lists video for it, or
/// both of what the viewer returns, pictures and sound.
fn could_watch(model: &ModelOption) -> bool {
    let takes = |kind: &str| model.input_modalities.iter().any(|m| m == kind);
    takes("video") || (takes("image") && takes("audio"))
}

/// Lists video for each model that could watch it, when this program has the
/// `viewer` to watch it with, and for none when it doesn't.
pub(crate) fn watchable(models: &mut [ModelOption], viewer: bool) {
    for model in models {
        let watches = viewer && could_watch(model);
        model.input_modalities.retain(|kind| kind != "video");
        if watches {
            model.input_modalities.push("video".into());
        }
    }
}

/// How long Codex may take to say whether it has the video viewer.
const VIEWER_CHECK: std::time::Duration = std::time::Duration::from_secs(5);

fn failure() -> HarnessError {
    HarnessError::Protocol("Native model catalog could not be read".into())
}

/// The models, and whether Codex offers the video viewer: `None` when that
/// couldn't be checked.
pub(crate) async fn probe(binary: &Path) -> ((Vec<ModelOption>, CatalogObservation), Option<bool>) {
    let result = inspect(binary).await;
    match result {
        Ok((models, model, effort, viewer)) => {
            let observation = CatalogObservation {
                checked_at: protocol::time::Timestamp::now(),
                source: "Codex app-server model/list and config/read".into(),
                availability: Availability::Available,
                default_model: model,
                default_effort: effort,
            };
            ((models, observation), viewer)
        }
        Err(_) => (
            (
                Vec::new(),
                CatalogObservation {
                    checked_at: protocol::time::Timestamp::now(),
                    source: "Codex app-server model/list".into(),
                    availability: Availability::Unknown {
                        reason: "The agent’s model catalog could not be checked".into(),
                    },
                    default_model: None,
                    default_effort: None,
                },
            ),
            None,
        ),
    }
}
type Found = (
    Vec<ModelOption>,
    Option<String>,
    Option<String>,
    Option<bool>,
);
async fn response(
    frames: &mut io::Frames<tokio::process::ChildStdout>,
    id: u64,
) -> Result<Value, HarnessError> {
    for _ in 0..64 {
        let bytes = frames.next().await?.ok_or_else(failure)?;
        let v: Value = serde_json::from_slice(&bytes).map_err(|_| failure())?;
        if v["id"] == id {
            if v.get("error").is_some() {
                return Err(failure());
            }
            return v.get("result").cloned().ok_or_else(failure);
        }
        // Discovery never acknowledges permission or tool requests.
        if v.get("id").is_some() {
            return Err(failure());
        }
    }
    Err(failure())
}
async fn inspect(binary: &Path) -> Result<Found, HarnessError> {
    let discovery = tempfile::tempdir()?;
    let mut child = io::command(binary)
        .arg("app-server")
        .current_dir(discovery.path())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or_else(failure)?;
    let stdout = child.stdout.take().ok_or_else(failure)?;
    let mut frames = io::Frames::new(stdout);
    let result = tokio::time::timeout(crate::APP_SERVER_CHECK, async {
        io::write(&mut stdin, &json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":ports::PROGRAM_NAME,"version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}})).await?;
        response(&mut frames, 1).await?;
        io::write(&mut stdin, &json!({"method":"initialized"})).await?;
        let mut cursor: Option<String> = None;
        let mut models = Vec::new();
        for id in 2..10 {
            io::write(&mut stdin, &json!({"id":id,"method":"model/list","params":{"limit":100,"cursor":cursor,"includeHidden":false}})).await?;
            let (page, next) = parse_page(response(&mut frames, id).await?)?;
            models.extend(page);
            if models.len() > 255 { return Err(failure()); }
            if next.is_none() { cursor = None; break; }
            if next == cursor { return Err(failure()); }
            cursor = next;
        }
        if cursor.is_some() || models.is_empty() { return Err(failure()); }
        io::write(&mut stdin, &json!({"id":10,"method":"config/read","params":{"includeLayers":false}})).await?;
        let config = response(&mut frames, 10).await?;
        let configured_model = config["config"]["model"].as_str().map(str::to_owned);
        let configured_effort = config["config"]["model_reasoning_effort"].as_str().map(str::to_owned);
        if let Some(model) = &configured_model {
            for m in &mut models { m.is_default = m.id == *model; }
        }
        let default = models.iter().find(|m| m.is_default);
        let model = configured_model.or_else(|| default.map(|m| m.id.clone()));
        let effort = configured_effort.or_else(|| default.and_then(|m| m.details.as_ref()?.default_effort.clone()));
        Ok((models, model, effort))
    }).await.map_err(|_| failure()).and_then(|r| r);
    // Last, and on its own time, so that the models never go missing with it.
    // Asked for by name, or Codex would start every tool server the person
    // has set up.
    let result = match result {
        Ok((models, model, effort)) => {
            let viewer = if models.iter().any(could_watch) {
                let ask = json!({"id":11,"method":"mcpServerStatus/list","params":{"detail":"toolsAndAuthOnly","serverName":media::VIEWER_SERVER,"connectorId":media::VIEWER}});
                let asked = tokio::time::timeout(VIEWER_CHECK, async {
                    io::write(&mut stdin, &ask).await?;
                    response(&mut frames, 11).await
                });
                match asked.await {
                    Ok(Ok(result)) => Some(media::lists_viewer(&result)),
                    _ => None,
                }
            } else {
                Some(false)
            };
            Ok((models, model, effort, viewer))
        }
        Err(e) => Err(e),
    };
    drop(stdin);
    io::kill(&mut child);
    let _ = child.wait().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_efforts_are_per_model_and_hidden_models_stay_hidden() {
        let row = |id, hidden, efforts: Vec<&str>| json!({"model":id,"displayName":"GPT example","hidden":hidden,"isDefault":false,"defaultReasoningEffort":"high","supportedReasoningEfforts":efforts.into_iter().map(|e| json!({"reasoningEffort":e})).collect::<Vec<_>>()});
        let (models, _) = parse_page(json!({"data":[row("a",false,vec!["high","xhigh"]),row("b",false,vec!["low"]),row("hidden",true,vec![])],"nextCursor":null})).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(
            models[0].details.as_ref().unwrap().efforts[1].label,
            "Extra high"
        );
        assert_eq!(models[1].details.as_ref().unwrap().efforts.len(), 1);
        assert_eq!(models[1].details.as_ref().unwrap().default_effort, None);
        assert!(parse_page(json!({"data":[{"model":"invented"}]})).is_err());
    }
}
