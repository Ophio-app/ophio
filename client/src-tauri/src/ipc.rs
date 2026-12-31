// SPDX-License-Identifier: Apache-2.0
use crate::{
    alerts,
    device::AndroidDevice,
    error::{Error, Result},
    keys::{self, KeyVault},
    links::{Events, LinkEvent, Links},
    network,
    opening::Opening,
    outbox::Outbox,
    profiles::{HostProfile, Profiles, Record},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use protocol::{
    ProtocolVersion,
    auth::{ConnectionKind, PairRequest, PairResponse, PairingOffer, pairing_code},
    capability::AppOffer,
    notifications::{AlertType, Tier},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::Ordering},
};
use tauri::{
    State,
    ipc::{Channel, InvokeBody, InvokeResponseBody, Request, Response},
};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

pub struct AppCore {
    pub profiles: Mutex<Result<Profiles>>,
    pub operations: Mutex<()>,
    /// Ends the pairing request waiting for the computer's owner.
    pub pairing: std::sync::Mutex<Option<CancellationToken>>,
    pub outbox: Outbox,
    pub links: Arc<Links>,
    pub device: AndroidDevice,
    pub previews: Arc<crate::preview::Previews>,
}
impl AppCore {
    /// A page that starts loading cannot reach the earlier page's links or
    /// pairing request. They end, so the new page can open its own.
    pub fn page_started(&self) {
        if let Ok(pairing) = self.pairing.lock()
            && let Some(cancel) = pairing.as_ref()
        {
            cancel.cancel();
        }
        self.links.page_started();
        let links = self.links.clone();
        tauri::async_runtime::spawn(async move { links.end_earlier_pages().await });
    }
}
#[derive(Serialize)]
pub struct PairingResult {
    profile: HostProfile,
    response: PairResponse,
}

#[tauri::command]
pub async fn profiles(core: State<'_, AppCore>) -> Result<Vec<HostProfile>> {
    Ok(core
        .profiles
        .lock()
        .await
        .as_ref()
        .map_err(|_| Error::Storage)?
        .list())
}
#[tauri::command]
pub fn local_network_needed(addresses: Vec<String>) -> Result<bool> {
    network::local_network_needed(&addresses)
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LocalNetworkRequest {
    Granted,
    Denied,
    NotShown,
}

#[tauri::command]
pub async fn request_local_network(core: State<'_, AppCore>) -> Result<LocalNetworkRequest> {
    #[cfg(target_os = "android")]
    return core.device.call("requestLocalNetwork", json!({})).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = core;
        Ok(LocalNetworkRequest::Granted)
    }
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LocalNetworkPromptState {
    Granted,
    Promptable,
    Blocked,
}

#[tauri::command]
pub async fn local_network_prompt_state(
    core: State<'_, AppCore>,
) -> Result<LocalNetworkPromptState> {
    #[cfg(target_os = "android")]
    return core.device.call("localNetworkPromptState", json!({})).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = core;
        Ok(LocalNetworkPromptState::Granted)
    }
}

#[tauri::command]
pub async fn local_network_settings(core: State<'_, AppCore>) -> Result<()> {
    #[cfg(target_os = "android")]
    return core.device.call("localNetworkSettings", json!({})).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = core;
        Ok(())
    }
}

/// Pairs with a new key and waits while the computer's owner confirms it.
/// `waiting` receives the code both screens show once the request is made.
/// A computer already paired here is paired again only with `replace`, which
/// removes its earlier profile once the new one is kept.
#[tauri::command]
pub async fn pair(
    core: State<'_, AppCore>,
    offer: PairingOffer,
    device_name: String,
    replace: bool,
    waiting: Channel<String>,
) -> Result<PairingResult> {
    network::validate_offer(&offer, &device_name, protocol::time::Timestamp::now().0)?;
    let cancel = CancellationToken::new();
    {
        let mut pairing = core.pairing.lock().map_err(|_| Error::Busy)?;
        if pairing.is_some() {
            return Err(Error::Busy);
        }
        *pairing = Some(cancel.clone());
    }
    let profile_id = protocol::DeviceId::new().to_string();
    let result = async {
        let (key, public, replaces) = {
            let _operation = core.operations.lock().await;
            // Refuse to enroll a key whose profile this device could not keep.
            let replaces = core
                .profiles
                .lock()
                .await
                .as_ref()
                .map_err(|_| Error::Storage)?
                .admits(&offer.host_id, replace)?;
            let (key, public) = keys::create(&core.device, &profile_id).await?;
            (key, public, replaces)
        };
        let code = pairing_code(&offer.cert_sha256, &offer.pairing_secret, &public);
        let request = PairRequest {
            pairing_secret: offer.pairing_secret.clone(),
            device_public_key: public,
            device_name,
            device_platform: if cfg!(target_os = "ios") {
                "ios"
            } else {
                "android"
            }
            .into(),
            client_version: env!("CARGO_PKG_VERSION").into(),
            protocol: ProtocolVersion::CURRENT,
            shows_code: true,
            // The owner confirms at the computer whether the new pairing takes
            // over from the earlier one.
            replaces,
        };
        // Ending the request withdraws it; the computer enrolls nothing. The
        // owner may take minutes, so other computers' links open meanwhile.
        let response = tokio::select! {
            () = cancel.cancelled() => Err(Error::Closed),
            response = network::pair(&offer, request, || waiting.send(code).map_err(|_| Error::Closed)) => response,
        }?;
        let profile = HostProfile {
            profile_id: profile_id.clone(),
            host_id: response.host_id,
            name: response.host_name.clone(),
            addresses: offer.addresses,
            cert_sha256: offer.cert_sha256,
            paired_at: protocol::time::Timestamp::now().0,
            device_id: response.device_id,
            key_protection: key.protection().into(),
        };
        let _operation = core.operations.lock().await;
        let replaced = core
            .profiles
            .lock()
            .await
            .as_mut()
            .map_err(|_| Error::Storage)?
            .insert(
                Record {
                    profile: profile.clone(),
                    key,
                },
                replace,
            )?;
        // The store no longer names these, so a key left behind is never used.
        for id in replaced {
            core.links.forget(&id).await;
            let _ = core.device.delete(&id).await;
            let _ = core.outbox.forget(&id);
        }
        alerts::reload();
        Ok(PairingResult { profile, response })
    }
    .await;
    core.pairing.lock().map_err(|_| Error::Busy)?.take();
    if result.is_err() {
        let _ = core.device.delete(&profile_id).await;
    }
    result
}
#[tauri::command]
pub fn pair_cancel(core: State<'_, AppCore>) {
    // The request clears its own slot when it ends, so another cannot start
    // before this one has.
    if let Some(cancel) = core.pairing.lock().ok().and_then(|p| p.clone()) {
        cancel.cancel();
    }
}
#[tauri::command]
pub async fn rename_profile(
    core: State<'_, AppCore>,
    profile_id: String,
    name: String,
) -> Result<HostProfile> {
    let _operation = core.operations.lock().await;
    let renamed = core
        .profiles
        .lock()
        .await
        .as_mut()
        .map_err(|_| Error::Storage)?
        .rename(&profile_id, &name);
    alerts::reload();
    renamed
}
#[tauri::command]
pub async fn forget(core: State<'_, AppCore>, profile_id: String) -> Result<()> {
    let _operation = core.operations.lock().await;
    core.links.forget(&profile_id).await;
    // Delete the key first: failure to remove metadata must never leave a
    // usable forgotten key behind. Repeating forget is safe.
    core.device.delete(&profile_id).await?;
    core.outbox.forget(&profile_id)?;
    let removed = {
        let mut profiles = core.profiles.lock().await;
        let profiles = profiles.as_mut().map_err(|_| Error::Storage)?;
        if let Ok(record) = profiles.get(&profile_id) {
            network::forget(&record.profile.cert_sha256);
        }
        profiles.remove(&profile_id)
    };
    alerts::reload();
    removed
}
/// Recorded (and synced to disk) before the command it describes is sent.
#[tauri::command]
pub async fn outbox_put(
    core: State<'_, AppCore>,
    profile_id: String,
    command_id: String,
    record: String,
) -> Result<()> {
    core.outbox.put(&profile_id, &command_id, &record)
}
#[tauri::command]
pub async fn outbox_list(core: State<'_, AppCore>, profile_id: String) -> Result<Vec<String>> {
    core.outbox.list(&profile_id)
}
#[tauri::command]
pub async fn outbox_remove(
    core: State<'_, AppCore>,
    profile_id: String,
    command_id: String,
) -> Result<()> {
    core.outbox.remove(&profile_id, &command_id)
}
struct ChannelEvents(Channel<InvokeResponseBody>);
impl Events for ChannelEvents {
    fn event(&self, event: LinkEvent) -> Result<()> {
        self.0
            .send(InvokeResponseBody::Json(
                serde_json::to_string(&event).map_err(|_| Error::Closed)?,
            ))
            .map_err(|_| Error::Closed)
    }
    fn binary(&self, bytes: Vec<u8>) -> Result<()> {
        self.0
            .send(InvokeResponseBody::Raw(bytes))
            .map_err(|_| Error::Closed)
    }
}
/// The page loaded now, which a page opens its links with: a link another
/// page asked for, even just before this one began loading, is refused.
#[tauri::command]
pub fn link_page(core: State<'_, AppCore>) -> u64 {
    core.links.page()
}
#[tauri::command]
pub async fn link_open(
    core: State<'_, AppCore>,
    page: u64,
    profile_id: String,
    kind: ConnectionKind,
    events: Channel<InvokeResponseBody>,
) -> Result<u32> {
    let _operation = core.operations.lock().await;
    let record = core
        .profiles
        .lock()
        .await
        .as_ref()
        .map_err(|_| Error::Storage)?
        .get(&profile_id)?;
    core.links
        .open(page, record, kind, Arc::new(ChannelEvents(events)))
        .await
}
#[tauri::command]
pub async fn link_connect(
    core: State<'_, AppCore>,
    link_id: u32,
    ask: Option<String>,
) -> Result<()> {
    core.links
        .connect(link_id, crate::backoff::Ask::named(ask.as_deref()))
        .await
}
/// The app or its network came back: the link makes sure of its connection.
#[tauri::command]
pub async fn link_check(core: State<'_, AppCore>, link_id: u32) -> Result<()> {
    core.links.check(link_id).await
}
#[tauri::command]
pub async fn link_parkable(
    core: State<'_, AppCore>,
    link_id: u32,
    revision: u32,
    allowed: bool,
) -> Result<()> {
    core.links.parkable(link_id, revision, allowed).await
}
/// What the link's next connection opens with, or nothing. `number` comes back
/// with the sign-in of the connection that sent it.
#[tauri::command]
pub async fn link_opening(
    core: State<'_, AppCore>,
    link_id: u32,
    number: u32,
    opening: Option<OpeningFrames>,
) -> Result<()> {
    let opening = opening
        .map(|o| Opening::new(number, o.boot_epoch, o.frames))
        .transpose();
    // One that is refused still takes the place of the last.
    core.links
        .opening(link_id, opening.as_ref().ok().cloned().flatten())
        .await?;
    opening.map(|_| ())
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpeningFrames {
    boot_epoch: protocol::BootEpoch,
    frames: Vec<Value>,
}
#[tauri::command]
pub async fn link_send(core: State<'_, AppCore>, link_id: u32, text: String) -> Result<bool> {
    core.links.send(link_id, Message::Text(text.into())).await
}
#[tauri::command]
pub async fn link_send_binary(core: State<'_, AppCore>, request: Request<'_>) -> Result<bool> {
    let id = request
        .headers()
        .get("x-link-id")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.parse().ok())
        .ok_or(Error::Invalid("Missing link id."))?;
    let bytes = binary_body(request.body())?;
    core.links.send(id, Message::Binary(bytes.into())).await
}
#[tauri::command]
pub async fn link_sent(core: State<'_, AppCore>, link_id: u32) -> Result<u64> {
    core.links.sent(link_id).await
}
#[tauri::command]
pub async fn link_close(core: State<'_, AppCore>, link_id: u32) -> Result<()> {
    core.links.close(link_id).await;
    Ok(())
}
#[tauri::command]
pub async fn window_layout(core: State<'_, AppCore>) -> Result<Value> {
    core.device.call("windowLayout", json!({})).await
}

#[tauri::command]
pub async fn mic_request(core: State<'_, AppCore>) -> Result<Value> {
    core.device.call("micRequest", json!({})).await
}

#[tauri::command]
pub async fn device_events(core: State<'_, AppCore>, events: Channel<Value>) -> Result<()> {
    let links = core.links.clone();
    let previews = core.previews.clone();
    let channel = Channel::<Value>::new(move |body| {
        if let InvokeResponseBody::Json(text) = body {
            let value: Value = serde_json::from_str(&text)?;
            match value["type"].as_str() {
                Some("background") => links.foreground.store(false, Ordering::SeqCst),
                Some("stopped") => {
                    links.foreground.store(false, Ordering::SeqCst);
                    links.background();
                }
                Some("foreground") => {
                    links.foreground();
                    // Sooner than the page can ask: it is only waking up.
                    let links = links.clone();
                    tauri::async_runtime::spawn(async move { links.check_all().await });
                }
                Some("preview_activity") => {
                    if links.foreground.load(Ordering::SeqCst)
                        && let Some(id) = value["id"].as_str()
                    {
                        previews.interacted(id);
                    }
                    return Ok(());
                }
                _ => {}
            }
            events.send(value)?;
        }
        Ok(())
    });
    core.device.call("events", json!({"events":channel})).await
}
#[derive(Deserialize)]
struct EncodedBytes {
    bytes: String,
}
#[tauri::command]
pub async fn shared_read(core: State<'_, AppCore>, id: String, offset: u64) -> Result<Response> {
    let data: EncodedBytes = core
        .device
        .call("sharedRead", json!({"id":id,"offset":offset}))
        .await?;
    let bytes = URL_SAFE_NO_PAD
        .decode(data.bytes)
        .map_err(|_| Error::Invalid("The shared file could not be read."))?;
    Ok(Response::new(bytes))
}
#[tauri::command]
pub async fn shared_ack(core: State<'_, AppCore>, id: String) -> Result<()> {
    core.device.call("sharedAck", json!({"id":id})).await
}
#[tauri::command]
pub async fn save_begin(
    core: State<'_, AppCore>,
    name: String,
    mime: String,
    size: u64,
) -> Result<Value> {
    core.device
        .call("saveBegin", json!({"name":name,"mime":mime,"size":size}))
        .await
}
#[tauri::command]
pub async fn save_chunk(core: State<'_, AppCore>, request: Request<'_>) -> Result<()> {
    let id = request
        .headers()
        .get("x-save-id")
        .and_then(|h| h.to_str().ok())
        .ok_or(Error::Invalid("Missing download id."))?;
    let bytes = binary_body(request.body())?;
    core.device
        .call(
            "saveChunk",
            json!({"id":id,"bytes":URL_SAFE_NO_PAD.encode(bytes)}),
        )
        .await
}
#[tauri::command]
pub async fn save_finish(core: State<'_, AppCore>, id: String) -> Result<Value> {
    core.device.call("saveFinish", json!({"id":id})).await
}
#[tauri::command]
pub async fn save_cancel(core: State<'_, AppCore>, id: String) -> Result<()> {
    core.device.call("saveCancel", json!({"id":id})).await
}
fn require_direct_update() -> Result<()> {
    if cfg!(target_os = "android") && option_env!("OPHIO_ANDROID_CHANNEL") == Some("play") {
        return Err(Error::Invalid("Google Play updates this app."));
    }
    Ok(())
}

/// Which of the apps a computer offers this app can update to, if any, and
/// what Android asks first. With `open_settings`, a phone that doesn't yet let
/// the app install apps opens Android's setting for that.
#[tauri::command]
pub async fn app_update_check(
    core: State<'_, AppCore>,
    offers: Vec<AppOffer>,
    open_settings: Option<bool>,
) -> Result<Value> {
    require_direct_update()?;
    if offers.len() > 16 {
        return Err(Error::Invalid("Too many apps offered."));
    }
    core.device
        .call(
            "appUpdateCheck",
            json!({ "offers": offers, "openSettings": open_settings.unwrap_or(false) }),
        )
        .await
}
#[tauri::command]
pub async fn app_update_begin(
    core: State<'_, AppCore>,
    profile_id: String,
    size: u64,
    sha256: String,
) -> Result<()> {
    require_direct_update()?;
    core.device
        .call(
            "appUpdateBegin",
            json!({"profileId":profile_id,"size":size,"sha256":sha256}),
        )
        .await
}
#[tauri::command]
pub async fn app_update_chunk(core: State<'_, AppCore>, request: Request<'_>) -> Result<()> {
    require_direct_update()?;
    let bytes = binary_body(request.body())?;
    core.device
        .call(
            "appUpdateChunk",
            json!({"bytes":URL_SAFE_NO_PAD.encode(bytes)}),
        )
        .await
}
/// Hands the app to Android, which installs it or asks the person first.
#[tauri::command]
pub async fn app_update_commit(core: State<'_, AppCore>) -> Result<()> {
    require_direct_update()?;
    core.device.call("appUpdateCommit", json!({})).await
}
#[tauri::command]
pub async fn app_update_cancel(core: State<'_, AppCore>) -> Result<()> {
    require_direct_update()?;
    core.device.call("appUpdateCancel", json!({})).await
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notification {
    id: String,
    title: String,
    body: String,
    /// `needs_you` or `finished`; older pages send none.
    category: Option<String>,
    /// Finished tasks from one computer stack together under its name.
    group: Option<String>,
    group_title: Option<String>,
    route: Option<Value>,
    /// Without sound, vibration or a pop-up. Older pages send none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    silent: bool,
    /// What it is about, and a project's or task's choice over the phone's,
    /// as the watcher's own alerts say them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    alert_type: Option<AlertType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    want: Option<Tier>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    handles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fold: Option<alerts::AppFold>,
}
#[cfg(any(target_os = "android", test))]
impl From<Notification> for alerts::Note {
    fn from(notification: Notification) -> Self {
        Self {
            tag: notification.id,
            category: match notification.category.as_deref() {
                Some("finished") => alerts::Category::Finished,
                Some("notice") => alerts::Category::Notice,
                _ => alerts::Category::NeedsYou,
            },
            title: notification.title,
            body: notification.body,
            group: notification.group,
            group_title: notification.group_title,
            route: notification.route.unwrap_or(Value::Null),
            question: None,
            silent: notification.silent,
            alert_type: notification.alert_type,
            want: notification.want,
            handles: notification.handles,
        }
    }
}
/// Android refuses an alert once the shade holds as many as the watcher
/// keeps there, rather than dropping it unseen.
#[tauri::command]
pub async fn notify(core: State<'_, AppCore>, notification: Notification) -> Result<()> {
    #[cfg(target_os = "android")]
    {
        let _ = core;
        let mut notification = notification;
        let fold = notification.fold.take();
        alerts::post_from_app(notification.into(), fold).await
    }
    #[cfg(not(target_os = "android"))]
    {
        /// Android's answer when the alert was answered while its post waited.
        #[derive(Deserialize)]
        struct Cleared {
            cleared: bool,
        }
        let tag = notification.id.clone();
        let posted = core
            .device
            .call::<Option<Cleared>>("notify", notification)
            .await?;
        if posted.is_some_and(|p| p.cleared) {
            return Ok(());
        }
        if let Err(error) = alerts::raised_by_app(&tag) {
            tracing::warn!(%error, "alerts: could not record an alert the app raised");
        }
        Ok(())
    }
}
/// Clears alerts answered elsewhere, by the tag they were raised with.
#[tauri::command]
pub async fn cancel_notifications(core: State<'_, AppCore>, ids: Vec<String>) -> Result<()> {
    if ids.len() > 256 || ids.iter().any(|id| id.len() > 256) {
        return Err(Error::Invalid("Too many alerts."));
    }
    #[cfg(target_os = "android")]
    {
        let _ = core;
        alerts::clear_from_app(ids).await
    }
    #[cfg(not(target_os = "android"))]
    {
        // iPhone keeps its existing plugin posting/cancellation path.
        if let Err(error) = alerts::cleared_by_app(&ids) {
            tracing::warn!(%error, "alerts: could not note alerts the app cleared");
        }
        core.device
            .call("cancelNotifications", json!({ "ids": ids }))
            .await
    }
}
#[tauri::command]
pub async fn request_notifications(
    core: State<'_, AppCore>,
    open_settings: Option<bool>,
) -> Result<()> {
    core.device
        .call(
            if open_settings.unwrap_or(false) {
                "notificationSettings"
            } else {
                "requestNotifications"
            },
            json!({}),
        )
        .await
}
#[tauri::command]
pub async fn app_info(core: State<'_, AppCore>) -> Result<Value> {
    let mut info: Value = core.device.call("info", json!({})).await?;
    let profiles = core.profiles.lock().await;
    let modes: std::collections::BTreeSet<_> = profiles
        .as_ref()
        .map_err(|_| Error::Storage)?
        .list()
        .into_iter()
        .map(|p| p.key_protection)
        .collect();
    info["protocol"] =
        serde_json::to_value(protocol::ProtocolVersion::CURRENT).map_err(|_| Error::Storage)?;
    info["keyProtection"] = Value::String(if modes.is_empty() {
        "unpaired".into()
    } else {
        modes.into_iter().collect::<Vec<_>>().join(", ")
    });
    Ok(info)
}
#[tauri::command]
pub async fn keep_awake(core: State<'_, AppCore>, on: bool) -> Result<()> {
    core.device.call("keepAwake", json!({"on":on})).await
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertsState {
    /// None until the person has been asked.
    settings: Option<alerts::Settings>,
    /// Each paired computer's connection, while the watcher runs.
    statuses: BTreeMap<String, alerts::Status>,
    /// When the watcher last heard from each paired computer, in
    /// milliseconds: the app's own connection is closed while it is not on
    /// screen.
    heard: BTreeMap<String, i64>,
    /// Android's side: whether the service runs, and whether Android lets
    /// it run in the background, as it does only with Unrestricted battery use.
    android: Value,
    /// This phone's choice for each notification type, as Android's
    /// category for it says now: the person may change it there too.
    tiers: BTreeMap<AlertType, Tier>,
    /// Whether the shade says when alerts are paused, as a computer can't
    /// be reached.
    paused_notice: bool,
    /// Alerts through the person's push app while a computer can't be
    /// reached.
    push: PushState,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushState {
    /// The person's choice. Off unless turned on.
    on: bool,
    /// Whether this phone can use a push app at all: Android only.
    available: bool,
    /// The UnifiedPush push apps installed, as `{id, name}`.
    distributors: Vec<Value>,
    /// The one in use, if any.
    distributor: Option<String>,
    /// How alerts while away are doing for each computer, by profile.
    computers: BTreeMap<String, alerts::push::PushStatus>,
}
#[tauri::command]
pub async fn alerts_state(core: State<'_, AppCore>) -> Result<AlertsState> {
    let mut android: Value = core.device.call("alertsInfo", json!({})).await?;
    if let Some(android) = android.as_object_mut() {
        android.insert(
            "serviceRunning".into(),
            json!(alerts::background_service_running()),
        );
    }
    let tiers = android
        .as_object_mut()
        .and_then(|a| a.remove("tiers"))
        .and_then(|t| serde_json::from_value(t).ok())
        .unwrap_or_default();
    // Android's push code says whether it can work here; elsewhere it can't.
    let native = android.as_object_mut().and_then(|a| a.remove("push"));
    let field = |name: &str| native.as_ref().and_then(|p| p.get(name));
    let (on, computers) = tokio::task::spawn_blocking(alerts::push_state)
        .await
        .map_err(|_| Error::Native("The phone could not read the alert settings.".into()))??;
    let push = PushState {
        on,
        available: field("available").and_then(Value::as_bool).unwrap_or(false),
        distributors: (field("distributors").and_then(Value::as_array))
            .map(|items| {
                (items.iter())
                    .filter(|i| i.get("id").is_some_and(Value::is_string))
                    .take(32)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default(),
        distributor: field("distributor")
            .and_then(Value::as_str)
            .map(str::to_owned),
        computers,
    };
    Ok(AlertsState {
        settings: alerts::settings()?,
        statuses: alerts::statuses(),
        heard: alerts::heard(),
        android,
        tiers,
        paused_notice: alerts::paused_notice()?,
        push,
    })
}
/// Sets this phone's choice for one notification type. It takes effect at
/// once: Android's category for it changes, and turned off, the type's
/// notifications showing go.
#[tauri::command]
pub async fn alerts_set_tier(
    core: State<'_, AppCore>,
    alert_type: AlertType,
    tier: Tier,
) -> Result<AlertsState> {
    core.device
        .call::<()>("alertsTier", json!({ "type": alert_type, "tier": tier }))
        .await?;
    alerts_state(core).await
}
/// The person saw these items on screen: their notifications go, here and
/// on their other devices, and none is raised again.
#[tauri::command]
pub async fn alerts_handled(
    core: State<'_, AppCore>,
    profile_id: String,
    attention_ids: Vec<protocol::AttentionId>,
) -> Result<()> {
    if profile_id.len() > 256 || attention_ids.len() > protocol::alerts::MAX_OPEN_ALERTS {
        return Err(Error::Invalid("Too many alerts."));
    }
    #[cfg(target_os = "android")]
    {
        let _ = core;
        alerts::handle_from_app(profile_id, attention_ids).await
    }
    #[cfg(not(target_os = "android"))]
    {
        let tags = alerts::handled(&profile_id, &attention_ids)?;
        if !tags.is_empty() {
            core.device
                .call::<()>("cancelNotifications", json!({ "ids": tags }))
                .await?;
        }
        Ok(())
    }
}
#[tauri::command]
pub async fn alerts_configure(
    core: State<'_, AppCore>,
    settings: alerts::Settings,
) -> Result<AlertsState> {
    alerts::configure(settings)?;
    core.device
        .call::<()>("alertsService", json!({"run": settings.enabled}))
        .await?;
    alerts_state(core).await
}
/// Turns the quiet note that alerts are paused on or off. Off, a note
/// showing goes at once.
#[tauri::command]
pub async fn alerts_paused_notice(core: State<'_, AppCore>, on: bool) -> Result<AlertsState> {
    #[cfg(target_os = "android")]
    alerts::android::set_paused_notice(on).await?;
    #[cfg(not(target_os = "android"))]
    alerts::set_paused_notice(on, None)?;
    alerts_state(core).await
}
/// Turns alerts while away on or off. Each computer is told at once; off,
/// every registration goes from the push app.
#[tauri::command]
pub async fn alerts_push(core: State<'_, AppCore>, on: bool) -> Result<AlertsState> {
    tokio::task::spawn_blocking(move || alerts::set_push(on))
        .await
        .map_err(|_| Error::Native("The phone could not change the setting.".into()))??;
    alerts_state(core).await
}
/// Chooses which installed push app delivers alerts while away. Each
/// computer is then offered an address from it.
#[tauri::command]
pub async fn alerts_push_distributor(core: State<'_, AppCore>, id: String) -> Result<AlertsState> {
    if id.is_empty() || id.len() > 256 {
        return Err(Error::Invalid("Unknown push app."));
    }
    core.device
        .call::<()>("pushDistributor", json!({ "id": id }))
        .await?;
    alerts_state(core).await
}
/// Asks the push app for a new address for one computer, and offers it.
#[tauri::command]
pub async fn alerts_push_retry(
    core: State<'_, AppCore>,
    profile_id: String,
) -> Result<AlertsState> {
    if profile_id.len() > 256 {
        return Err(Error::Invalid("Invalid computer."));
    }
    tokio::task::spawn_blocking(move || alerts::retry_push(&profile_id))
        .await
        .map_err(|_| Error::Native("The phone could not try again.".into()))??;
    alerts_state(core).await
}
/// The alerts from a computer the app showed on its screen, which the
/// watcher then does not raise.
#[tauri::command]
pub async fn alerts_seen(
    profile_id: String,
    attention_ids: Vec<protocol::AttentionId>,
) -> Result<()> {
    if profile_id.len() > 256 || attention_ids.len() > protocol::alerts::MAX_OPEN_ALERTS {
        return Err(Error::Invalid("Too many alerts."));
    }
    alerts::seen(&profile_id, &attention_ids)
}
/// The app's screen began, `on`, or stopped showing a computer's alerts.
#[tauri::command]
pub async fn alerts_viewing(profile_id: String, on: bool) -> Result<()> {
    if profile_id.len() > 256 {
        return Err(Error::Invalid("Invalid computer."));
    }
    alerts::viewing(&profile_id, on);
    Ok(())
}
/// Asks Android to let alerts run without battery limits.
#[tauri::command]
pub async fn alerts_battery(core: State<'_, AppCore>) -> Result<()> {
    core.device.call("alertsBattery", json!({})).await
}
/// Opens Android's settings for one notification category: a type's,
/// `follow`, where a project or a task's bell raises a type above the
/// phone's choice, or `paused`, the note that alerts are paused.
#[tauri::command]
pub async fn alerts_channel(core: State<'_, AppCore>, channel: String) -> Result<()> {
    let known = channel == "follow"
        || channel == "paused"
        || serde_json::from_value::<AlertType>(Value::String(channel.clone())).is_ok();
    if !known {
        return Err(Error::Invalid("Unknown notification category."));
    }
    core.device
        .call("alertsChannel", json!({ "channel": channel }))
        .await
}
#[tauri::command]
pub async fn scan_pairing_code(core: State<'_, AppCore>) -> Result<Option<String>> {
    core.device.call("scan", json!({})).await
}
#[tauri::command]
pub async fn haptic(core: State<'_, AppCore>) -> Result<()> {
    core.device.call("haptic", json!({})).await
}
#[tauri::command]
pub async fn shell_theme(core: State<'_, AppCore>, dark: bool) -> Result<()> {
    core.device.call("theme", json!({"dark":dark})).await
}
#[tauri::command]
pub async fn shell_immersive(core: State<'_, AppCore>, on: bool) -> Result<()> {
    core.device.call("immersive", json!({"on":on})).await
}

// Android's Tauri bridge represents an incoming ArrayBuffer as a JSON byte
// array. Keep the public raw-body IPC identical across platforms and enforce
// the limit before allocating a second buffer.
pub(crate) fn binary_body(body: &InvokeBody) -> Result<Vec<u8>> {
    let limit = protocol::transfer::MAX_CHUNK_BYTES;
    match body {
        InvokeBody::Raw(bytes) if bytes.len() <= limit => Ok(bytes.clone()),
        InvokeBody::Json(Value::Array(values)) if values.len() <= limit => values
            .iter()
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .ok_or(Error::Invalid("Invalid binary byte."))
            })
            .collect(),
        _ => Err(Error::Invalid("Expected a bounded binary chunk.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn foreground_notification_keeps_android_type_tier_and_route() {
        let payload = json!({
            "id": "p1/project:site", "title": "Site has 2 notifications", "body": "Studio",
            "category": "finished", "alertType": "reply", "want": "silent", "silent": true,
            "route": {"kind": "needs_you", "profileId": "p1", "projectId": "site"},
            "group": "p1:finished", "groupTitle": "Studio",
            "handles": ["p1/first", "p1/second"],
        });
        let notification: Notification = serde_json::from_value(payload.clone()).unwrap();
        let note: alerts::Note = notification.into();
        let json = serde_json::to_value(note).unwrap();
        assert_eq!(json["tag"], payload["id"]);
        for field in [
            "title",
            "body",
            "category",
            "alertType",
            "want",
            "silent",
            "route",
            "group",
            "groupTitle",
            "handles",
        ] {
            assert_eq!(json[field], payload[field], "{field}");
        }
    }

    #[test]
    fn round2_foreground_fold_metadata_is_optional_and_stays_local() {
        let id = protocol::AttentionId::new();
        let project = protocol::ProjectId::new();
        let mut payload = json!({
            "id": format!("p1/{id}"), "title": "New reply", "body": "Studio",
            "category": "finished", "alertType": "reply", "want": "alert",
            "route": {"kind": "attention", "profileId": "p1", "attentionId": id},
        });
        let legacy: Notification = serde_json::from_value(payload.clone()).unwrap();
        assert!(legacy.fold.is_none());
        assert!(legacy.handles.is_empty());
        assert!(serde_json::to_value(&legacy).unwrap().get("fold").is_none());
        let note: alerts::Note = legacy.into();
        assert!(note.handles.is_empty());
        assert!(!note.silent);
        payload["fold"] = json!({"projectId": project, "project": "Site", "computer": "Studio"});
        let mut notification: Notification = serde_json::from_value(payload.clone()).unwrap();
        let fold = notification.fold.take().unwrap();
        assert_eq!(serde_json::to_value(fold).unwrap(), payload["fold"]);
        let note = serde_json::to_value(alerts::Note::from(notification)).unwrap();
        assert_eq!(note["tag"], payload["id"]);
        assert_eq!(note["alertType"], payload["alertType"]);
        assert_eq!(note["want"], payload["want"]);
        assert_eq!(note["route"], payload["route"]);
        assert!(note.get("fold").is_none());
        for bad in [
            json!({"projectId": "invalid", "project": "Site", "computer": "Studio"}),
            json!({"projectId": project, "computer": "Studio"}),
            json!({"projectId": project, "project": "Site", "computer": 3}),
        ] {
            payload["fold"] = bad;
            assert!(serde_json::from_value::<Notification>(payload.clone()).is_err());
        }
    }

    #[test]
    fn android_binary_bridge_enforces_types_and_bounds() {
        assert_eq!(
            binary_body(&InvokeBody::Raw(vec![0, 255])).unwrap(),
            [0, 255]
        );
        assert_eq!(
            binary_body(&InvokeBody::Json(json!([0, 255]))).unwrap(),
            [0, 255]
        );
        for value in [
            json!([-1]),
            json!([256]),
            json!([1.5]),
            json!(["1"]),
            json!({}),
        ] {
            assert!(binary_body(&InvokeBody::Json(value)).is_err());
        }
        assert!(
            binary_body(&InvokeBody::Raw(vec![
                0;
                protocol::transfer::MAX_CHUNK_BYTES
                    + 1
            ]))
            .is_err()
        );
    }
}

#[tauri::command]
pub async fn app_lock_state(core: State<'_, AppCore>) -> Result<Value> {
    core.device.call("lockState", json!({})).await
}
#[tauri::command]
pub async fn app_lock_configure(
    core: State<'_, AppCore>,
    enabled: bool,
    relock_minutes: u8,
) -> Result<Value> {
    if ![0, 1, 5, 15].contains(&relock_minutes) {
        return Err(Error::Invalid("Invalid relock delay."));
    }
    core.device
        .call(
            "lockConfigure",
            json!({"enabled": enabled, "relockMinutes": relock_minutes}),
        )
        .await
}
#[tauri::command]
pub async fn app_unlock(core: State<'_, AppCore>) -> Result<Value> {
    core.device.call("unlock", json!({})).await
}
/// The phone's own unlock before one account action; `title` names it.
#[tauri::command]
pub async fn app_confirm(core: State<'_, AppCore>, title: String) -> Result<Value> {
    if title.trim().is_empty() || title.chars().count() > 80 {
        return Err(Error::Invalid("Invalid confirmation."));
    }
    core.device.call("confirm", json!({ "title": title })).await
}
#[tauri::command]
pub async fn app_lock(core: State<'_, AppCore>) -> Result<Value> {
    core.device.call("lock", json!({})).await
}
#[tauri::command]
pub async fn app_lock_screen_ready(core: State<'_, AppCore>) -> Result<Value> {
    core.device.call("lockScreenReady", json!({})).await
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NotificationPermission {
    Granted,
    Promptable,
    Blocked,
}

#[tauri::command]
pub async fn notification_permission(core: State<'_, AppCore>) -> Result<NotificationPermission> {
    core.device.call("notificationState", json!({})).await
}

/// The platform chooser receives only the plain text supplied by this device.
#[tauri::command]
pub async fn share_text(core: State<'_, AppCore>, text: String) -> Result<bool> {
    #[cfg(mobile)]
    {
        core.device
            .call::<()>("shareText", json!({"text":text}))
            .await?;
        Ok(true)
    }
    #[cfg(not(mobile))]
    {
        let _ = (core, text);
        Ok(false)
    }
}
