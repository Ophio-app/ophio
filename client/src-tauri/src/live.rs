// SPDX-License-Identifier: Apache-2.0
//! Live is a phone operation. Only the local main window gets this command,
//! and a page reload cannot resume an old session. The native owner additionally
//! checks the session id, foreground, permissions and a short polling lease.
use crate::{
    error::{Error, Result},
    ipc::AppCore,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::State;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Source {
    Mic,
    Phone,
    Screen,
    Front,
    Back,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Action {
    Open,
    Poll,
    Set { source: Source, enabled: bool },
    Snapshot,
    Speak { text: String },
    Silence,
    Close,
}

#[derive(Deserialize, Serialize)]
pub struct Request {
    id: String,
    #[serde(flatten)]
    action: Action,
}

impl Request {
    fn validate(&self) -> Result<()> {
        if self.id.len() != 36
            || !self.id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
        {
            return Err(Error::Invalid("Invalid Live session."));
        }
        if let Action::Speak { text } = &self.action
            && (text.trim().is_empty() || text.len() > 4096 || text.contains('\0'))
        {
            return Err(Error::Invalid("This reply can't be read aloud."));
        }
        Ok(())
    }
}

#[tauri::command]
pub async fn live_media(core: State<'_, AppCore>, page: u64, request: Request) -> Result<Value> {
    request.validate()?;
    if core.links.page() != page {
        return Err(Error::Invalid("Open Live again from this chat or task."));
    }
    let result = core.device.call("liveMedia", &request).await?;
    if core.links.page() != page {
        let _: Result<Value> = core
            .device
            .call(
                "liveMedia",
                Request {
                    id: request.id,
                    action: Action::Close,
                },
            )
            .await;
        return Err(Error::Invalid("Live ended when the app reloaded."));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const ID: &str = "12345678-1234-7000-8000-123456789012";

    #[test]
    fn only_a_known_source_can_be_enabled() {
        let v = json!({"id":ID,"action":"set","source":"screen","enabled":true});
        let request: Request = serde_json::from_value(v.clone()).unwrap();
        request.validate().unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), v);
        for bad in [
            json!({"id":ID,"action":"set","source":"all","enabled":true}),
            json!({"id":ID,"action":"set","source":"mic"}),
            json!({"id":ID,"action":"unknown"}),
        ] {
            assert!(serde_json::from_value::<Request>(bad).is_err());
        }
        assert!(
            Request {
                id: "".into(),
                action: Action::Poll
            }
            .validate()
            .is_err()
        );
        assert!(
            Request {
                id: ID.into(),
                action: Action::Speak {
                    text: "s".repeat(4097)
                }
            }
            .validate()
            .is_err()
        );
    }
}
