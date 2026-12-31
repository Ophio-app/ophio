// SPDX-License-Identifier: Apache-2.0
//! Android's side of the watcher. The background service starts it without
//! the app's screen, so there is no Tauri plugin to call: it reaches Kotlin
//! through `app.ophio.device.AlertWatcher` directly. An answer from a
//! question's notification comes back the same way.
// JNI entry points must be exported under the names Java looks for.
#![allow(unsafe_code)]
use super::{Note, Posted, Shade};
use crate::{
    error::{Error, Result},
    keys::KeyVault,
    network::RouteScope,
};
use async_trait::async_trait;
use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JByteArray, JClass, JObjectArray, JString, JValue},
    sys::{JNI_FALSE, JNI_TRUE, jboolean, jstring},
};
use std::{
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, OnceLock},
};
use zeroize::Zeroizing;

struct Java {
    vm: JavaVM,
    /// `AlertWatcher`, which a thread Rust started cannot look up by name.
    class: GlobalRef,
}
static JAVA: OnceLock<Java> = OnceLock::new();

/// Keeps `AlertWatcher` for the threads Rust starts, the first time Kotlin
/// calls in.
fn attach(env: &mut JNIEnv, class: &JClass) -> Result<()> {
    if JAVA.get().is_none() {
        let native = |e: jni::errors::Error| Error::Native(e.to_string());
        let java = Java {
            vm: env.get_java_vm().map_err(native)?,
            class: env.new_global_ref(class).map_err(native)?,
        };
        let _ = JAVA.set(java);
    }
    Ok(())
}

fn call<T>(f: impl FnOnce(&mut JNIEnv, &GlobalRef) -> jni::errors::Result<T>) -> Result<T> {
    let java = JAVA
        .get()
        .ok_or_else(|| Error::Native("Android has not started the alert watcher.".into()))?;
    let mut env = java
        .vm
        .attach_current_thread_permanently()
        .map_err(|e| Error::Native(e.to_string()))?;
    env.with_local_frame(16, |env| {
        let result = f(env, &java.class);
        // The Kotlin side catches its own, so this is a JNI failure.
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        result
    })
    .map_err(|e| Error::Native(e.to_string()))
}

/// Register the application-context bridge before any foreground or alert dial.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_initLocalNetwork(
    mut env: JNIEnv,
    class: JClass,
) {
    if let Err(error) = attach(&mut env, &class) {
        tracing::warn!(%error, "Android local network permission check could not start");
    }
}

/// Read the live permission for every attempt; this path never prompts.
pub(crate) fn local_network_allowed() -> bool {
    match call(|env, class| {
        env.call_static_method(class, "localNetworkAllowed", "()Z", &[])?
            .z()
    }) {
        Ok(allowed) => allowed,
        Err(error) => {
            tracing::warn!(%error, "Android local network permission could not be checked");
            false
        }
    }
}

/// Ask Android which network would carry this address, without sending anything.
pub(crate) fn local_network_route(ip: IpAddr) -> RouteScope {
    let v4;
    let v6;
    let bytes: &[u8] = match ip {
        IpAddr::V4(ip) => {
            v4 = ip.octets();
            &v4
        }
        IpAddr::V6(ip) => {
            v6 = ip.octets();
            &v6
        }
    };
    let result = call(|env, class| {
        let address = env.byte_array_from_slice(bytes)?;
        env.call_static_method(
            class,
            "localNetworkRoute",
            "([B)I",
            &[JValue::Object(&address)],
        )?
        .i()
    });
    match result {
        Ok(1) => RouteScope::Exempt,
        Ok(2) => RouteScope::LocalSubnet,
        _ => RouteScope::Unknown,
    }
}

/// Snapshot clears before waiting for the ledger, as the plugin path did.
pub async fn post_from_app(note: Note, fold: Option<super::AppFold>) -> Result<()> {
    let since = Android.clears();
    tokio::task::spawn_blocking(move || {
        super::post_from_app_fold_with(&Android, note, fold, since, || {
            protocol::time::Timestamp::now().0
        })
    })
    .await
    .map_err(|_| Error::Native("Android could not show the notification.".into()))?
}

pub async fn clear_from_app(tags: Vec<String>) -> Result<()> {
    tokio::task::spawn_blocking(move || super::clear_from_app_with(&Android, &tags))
        .await
        .map_err(|_| Error::Native("Android could not clear the notifications.".into()))?
}

pub async fn set_paused_notice(on: bool) -> Result<()> {
    tokio::task::spawn_blocking(move || super::set_paused_notice(on, Some(&Android)))
        .await
        .map_err(|_| Error::Native("Android could not change the notification.".into()))?
}

pub async fn handle_from_app(profile: String, ids: Vec<protocol::AttentionId>) -> Result<()> {
    tokio::task::spawn_blocking(move || super::handle_from_app_with(&Android, &profile, &ids))
        .await
        .map_err(|_| Error::Native("Android could not clear the notifications.".into()))?
}

struct Android;
impl Shade for Android {
    fn post_member(&self, note: &Note, since: i64, member: &str, realert: bool) -> Result<Posted> {
        let mut json = serde_json::to_value(note).map_err(|_| Error::Invalid("Invalid alert."))?;
        json["source"] = serde_json::Value::String(member.to_owned());
        json["realert"] = serde_json::Value::Bool(realert);
        self.post_json(json.to_string(), Some(since))
    }
    fn post(&self, note: &Note, since: Option<i64>) -> Result<Posted> {
        let json = serde_json::to_string(note).map_err(|_| Error::Invalid("Invalid alert."))?;
        self.post_json(json, since)
    }
    fn cancel(&self, tag: &str) {
        let _ = call(|env, class| {
            let tag = env.new_string(tag)?;
            env.call_static_method(
                class,
                "cancel",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&tag)],
            )?
            .v()
        });
    }
    fn clears(&self) -> i64 {
        call(|env, class| env.call_static_method(class, "clears", "()J", &[])?.j()).unwrap_or(-1)
    }
    fn shown(&self) -> Vec<String> {
        call(|env, class| {
            let tags = JObjectArray::from(
                env.call_static_method(class, "shown", "()[Ljava/lang/String;", &[])?
                    .l()?,
            );
            let mut out = Vec::new();
            if tags.is_null() {
                return Ok(out);
            }
            for i in 0..env.get_array_length(&tags)? {
                let tag = JString::from(env.get_object_array_element(&tags, i)?);
                out.push(env.get_string(&tag)?.into());
                env.delete_local_ref(tag)?;
            }
            Ok(out)
        })
        .unwrap_or_default()
    }
    fn on_screen(&self) -> bool {
        call(|env, class| env.call_static_method(class, "onScreen", "()Z", &[])?.z())
            .unwrap_or(false)
    }
    fn effective(&self, note: &Note) -> protocol::notifications::Tier {
        // Unknown, it doesn't make room: as if silent.
        self.tier_of(note)
            .unwrap_or(protocol::notifications::Tier::Silent)
    }
    fn app_updates(&self, profile_id: &str, name: &str, offers: &[protocol::capability::AppOffer]) {
        let Ok(offers) = serde_json::to_string(offers) else {
            return;
        };
        let _ = call(|env, class| {
            let profile_id = env.new_string(profile_id)?;
            let name = env.new_string(name)?;
            let offers = env.new_string(offers)?;
            env.call_static_method(
                class,
                "appUpdates",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
                &[
                    JValue::Object(&profile_id),
                    JValue::Object(&name),
                    JValue::Object(&offers),
                ],
            )?
            .v()
        });
    }
}

/// The UnifiedPush connector, in Kotlin: one registration for each
/// computer, by profile id.
struct PushKeys;
impl super::push::PushVault for PushKeys {
    fn available(&self) -> bool {
        call(|env, class| {
            env.call_static_method(class, "pushAvailable", "()Z", &[])?
                .z()
        })
        .unwrap_or(false)
    }
    fn registration(&self, id: &str) -> Option<super::push::Registration> {
        let json = call(|env, class| {
            let id = env.new_string(id)?;
            let found = env
                .call_static_method(
                    class,
                    "pushRegistration",
                    "(Ljava/lang/String;)Ljava/lang/String;",
                    &[JValue::Object(&id)],
                )?
                .l()?;
            if found.is_null() {
                return Ok(None);
            }
            let json: String = env.get_string(&JString::from(found))?.into();
            Ok(Some(Zeroizing::new(json)))
        })
        .ok()??;
        serde_json::from_str(&json).ok()
    }
    fn register(&self, id: &str, vapid: &str) {
        let _ = call(|env, class| {
            let id = env.new_string(id)?;
            let vapid = env.new_string(vapid)?;
            env.call_static_method(
                class,
                "pushRegister",
                "(Ljava/lang/String;Ljava/lang/String;)V",
                &[JValue::Object(&id), JValue::Object(&vapid)],
            )?
            .v()
        });
    }
    fn forget(&self, id: &str) {
        let _ = call(|env, class| {
            let id = env.new_string(id)?;
            env.call_static_method(
                class,
                "pushForget",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&id)],
            )?
            .v()
        });
    }
    fn off(&self) {
        let _ = call(|env, class| env.call_static_method(class, "pushOff", "()V", &[])?.v());
    }
}

/// The device keys in Android Keystore. The watcher only signs in with them.
struct Keys;
#[async_trait]
impl KeyVault for Keys {
    async fn generate(&self, _: &str) -> Result<Option<[u8; 32]>> {
        Err(Error::Key)
    }
    async fn sign(&self, alias: &str, transcript: &[u8]) -> Result<[u8; 64]> {
        let (alias, transcript) = (alias.to_owned(), transcript.to_owned());
        let signature = tokio::task::spawn_blocking(move || {
            call(|env, class| {
                let alias = env.new_string(alias)?;
                let transcript = env.byte_array_from_slice(&transcript)?;
                let signature = JByteArray::from(
                    env.call_static_method(
                        class,
                        "sign",
                        "(Ljava/lang/String;[B)[B",
                        &[JValue::Object(&alias), JValue::Object(&transcript)],
                    )?
                    .l()?,
                );
                if signature.is_null() {
                    return Ok(None);
                }
                env.convert_byte_array(&signature).map(Some)
            })
        })
        .await
        .map_err(|_| Error::Key)??;
        signature
            .ok_or(Error::Key)?
            .try_into()
            .map_err(|_| Error::Key)
    }
    async fn wrap(&self, _: &str, _: &[u8; 32]) -> Result<String> {
        Err(Error::Key)
    }
    async fn unwrap(&self, alias: &str, sealed: &str) -> Result<Zeroizing<Vec<u8>>> {
        let (alias, sealed) = (alias.to_owned(), sealed.to_owned());
        tokio::task::spawn_blocking(move || {
            call(|env, class| {
                let alias = env.new_string(alias)?;
                let sealed = env.new_string(sealed)?;
                let seed = JByteArray::from(
                    env.call_static_method(
                        class,
                        "unwrap",
                        "(Ljava/lang/String;Ljava/lang/String;)[B",
                        &[JValue::Object(&alias), JValue::Object(&sealed)],
                    )?
                    .l()?,
                );
                if seed.is_null() {
                    return Ok(None);
                }
                let copy = Zeroizing::new(env.convert_byte_array(&seed)?);
                let zeros = vec![0_i8; copy.len()];
                env.set_byte_array_region(&seed, 0, &zeros)?;
                Ok(Some(copy))
            })
        })
        .await
        .map_err(|_| Error::Key)??
        .ok_or(Error::Key)
    }
    async fn delete(&self, _: &str) -> Result<()> {
        Err(Error::Key)
    }
}

/// `AlertWatcher.start(dataDir, cleared)`: `dataDir` is Android's for the app,
/// where Tauri keeps the app's own files too; `cleared` changes when Android
/// clears the app's notifications.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_start<'local>(
    mut env: JNIEnv<'local>,
    class: JClass<'local>,
    data_dir: JString<'local>,
    cleared: JString<'local>,
) -> jboolean {
    let started = (|| -> Result<()> {
        let native = |e: jni::errors::Error| Error::Native(e.to_string());
        attach(&mut env, &class)?;
        let dir: String = env.get_string(&data_dir).map_err(native)?.into();
        let cleared: String = env.get_string(&cleared).map_err(native)?.into();
        super::push::use_vault(Arc::new(PushKeys));
        super::start(
            &PathBuf::from(dir),
            &cleared,
            Arc::new(Android),
            Arc::new(Keys),
        )
    })();
    match started {
        Ok(()) => JNI_TRUE,
        Err(error) => {
            tracing::warn!(%error, "alerts: the watcher did not start");
            JNI_FALSE
        }
    }
}

/// `AlertWatcher.answer(dataDir, reply, text)`: sends the person's answer
/// from a question's notification and waits for the computer to take it.
/// Null once taken; otherwise why not, in the person's words. Kotlin calls
/// it off the main thread.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_answer<'local>(
    mut env: JNIEnv<'local>,
    class: JClass<'local>,
    data_dir: JString<'local>,
    reply: JString<'local>,
    text: JString<'local>,
) -> jstring {
    let sent = (|| -> Result<()> {
        let native = |e: jni::errors::Error| Error::Native(e.to_string());
        attach(&mut env, &class)?;
        let dir: String = env.get_string(&data_dir).map_err(native)?.into();
        let reply: String = env.get_string(&reply).map_err(native)?.into();
        let reply: super::Reply =
            serde_json::from_str(&reply).map_err(|_| Error::Invalid("Invalid answer."))?;
        let text: String = env.get_string(&text).map_err(native)?.into();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Error::Native("The phone could not send the answer.".into()))?;
        runtime.block_on(super::answer(&PathBuf::from(dir), &Keys, &reply, &text))
    })();
    let Err(error) = sent else {
        return std::ptr::null_mut();
    };
    tracing::warn!(%error, "alerts: an answer was not sent");
    // Should even this fail, Kotlin sees the exception and says it wasn't sent.
    env.new_string(super::unsent(&error))
        .map(|why| why.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// `AlertWatcher.dismissed(dataDir, tags)`: the person swiped away, or
/// opened, a notification standing for `tags`, one per line. Android may
/// start the app's process just to say so; the watcher need not run.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_dismissed<'local>(
    mut env: JNIEnv<'local>,
    class: JClass<'local>,
    data_dir: JString<'local>,
    tag: JString<'local>,
) {
    let done = (|| -> Result<()> {
        let native = |e: jni::errors::Error| Error::Native(e.to_string());
        attach(&mut env, &class)?;
        let dir: String = env.get_string(&data_dir).map_err(native)?.into();
        let tags: String = env.get_string(&tag).map_err(native)?.into();
        super::dismissed(&PathBuf::from(dir), &tags, &Android)
    })();
    if let Err(error) = done {
        tracing::warn!(%error, "alerts: a dismissed alert was not recorded");
    }
}

/// `AlertWatcher.pushed(dataDir, instance, content)`: an alert pushed for
/// the computer `instance` came, unlocked by the push library. Android may
/// start the app's process just to deliver it; the watcher need not run.
/// True if it was for this phone and new. Kotlin calls it off the main
/// thread, and wipes `content` after.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_pushed<'local>(
    mut env: JNIEnv<'local>,
    class: JClass<'local>,
    data_dir: JString<'local>,
    instance: JString<'local>,
    content: JByteArray<'local>,
) -> jboolean {
    let taken = (|| -> Result<bool> {
        let native = |e: jni::errors::Error| Error::Native(e.to_string());
        attach(&mut env, &class)?;
        let dir: String = env.get_string(&data_dir).map_err(native)?.into();
        let instance: String = env.get_string(&instance).map_err(native)?.into();
        if content.is_null() || env.get_array_length(&content).map_err(native)? > 4096 {
            return Ok(false);
        }
        let content = Zeroizing::new(env.convert_byte_array(&content).map_err(native)?);
        super::push::use_vault(Arc::new(PushKeys));
        super::push::pushed(&PathBuf::from(dir), &instance, &content, &Android)
    })();
    match taken {
        Ok(true) => JNI_TRUE,
        Ok(false) => JNI_FALSE,
        Err(error) => {
            tracing::warn!(%error, "alerts: a pushed alert was not taken");
            JNI_FALSE
        }
    }
}

/// `AlertWatcher.pushChanged()`: the push app answered, or "Alerts when
/// away" changed on Android's side. Each computer's connection starts again,
/// so it is offered the new address, or told it went.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_pushChanged(_: JNIEnv, _: JClass) {
    super::nudge();
}

/// `AlertWatcher.types()`: every notification type, as JSON, with the
/// words its Android category shows and the recommended choice.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_types<'local>(
    env: JNIEnv<'local>,
    _: JClass<'local>,
) -> jstring {
    let types: Vec<_> = (protocol::notifications::AlertType::ALL.iter())
        .map(|t| t.info())
        .collect();
    let json = serde_json::to_string(&types).unwrap_or_else(|_| "[]".into());
    env.new_string(json)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// `AlertWatcher.importTiers(old)`: from the old categories' importance, as
/// JSON `{"needs-you": 4, ...}`, the choices each type takes over, as JSON
/// `{"question": "off", ...}`. Only quieter ones.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_importTiers<'local>(
    mut env: JNIEnv<'local>,
    _: JClass<'local>,
    old: JString<'local>,
) -> jstring {
    let old: String = env.get_string(&old).map(Into::into).unwrap_or_default();
    let old = serde_json::from_str(&old).unwrap_or_default();
    let json = serde_json::to_string(&super::imported_tiers(&old)).unwrap_or_else(|_| "{}".into());
    env.new_string(json)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

impl Android {
    fn post_json(&self, json: String, since: Option<i64>) -> Result<Posted> {
        let posted = call(|env, class| {
            let json = env.new_string(json)?;
            env.call_static_method(
                class,
                "post",
                "(Ljava/lang/String;J)I",
                &[JValue::Object(&json), JValue::Long(since.unwrap_or(-1))],
            )?
            .i()
        })?;
        match posted {
            0 => Ok(Posted::Shown),
            1 => Ok(Posted::NoRoom),
            3 => Ok(Posted::Cleared),
            4 => Ok(Posted::Off),
            5 => Ok(Posted::Sounded),
            _ => Err(Error::Native("Android did not show the alert.".into())),
        }
    }
    fn tier_of(&self, note: &Note) -> Option<protocol::notifications::Tier> {
        let json = serde_json::to_string(note).ok()?;
        let tier = call(|env, class| {
            let json = env.new_string(json)?;
            let out = env
                .call_static_method(
                    class,
                    "effective",
                    "(Ljava/lang/String;)Ljava/lang/String;",
                    &[JValue::Object(&json)],
                )?
                .l()?;
            let out = JString::from(out);
            if out.is_null() {
                return Ok(None);
            }
            Ok(Some(String::from(env.get_string(&out)?)))
        })
        .ok()??;
        serde_json::from_value(serde_json::Value::String(tier)).ok()
    }
}

/// The service's ownership is separate from an activity-only watcher.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_serviceRunning(
    _: JNIEnv,
    _: JClass,
    running: jboolean,
) {
    super::service_running(running == JNI_TRUE);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_stop(_: JNIEnv, _: JClass) {
    super::stop();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_nudge(_: JNIEnv, _: JClass) {
    super::nudge();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_retry(_: JNIEnv, _: JClass) {
    super::retry();
}

/// Whether the watcher runs, for the app's screen to ask Android's side.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_ophio_device_AlertWatcher_running(
    _: JNIEnv,
    _: JClass,
) -> jboolean {
    if super::running() {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}
