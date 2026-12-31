// SPDX-License-Identifier: Apache-2.0
const _: () = ::core::assert!(
    (::core::cfg!(ophio_personal_signing) as u8 + b'0')
        == ::core::env!("OPHIO_COMPILED_PERSONAL_SIGNING").as_bytes()[0],
    "Set OPHIO_PERSONAL_SIGNING instead of injecting ophio_personal_signing compiler flags"
);

pub mod alerts;
pub mod backoff;
mod clip;
#[cfg(test)]
mod connection_tests;
mod delivery;
pub mod device;
pub mod error;
#[cfg(test)]
mod fake_computer;
mod feedback;
mod ipc;
pub mod keys;
pub mod links;
mod live;
pub mod network;
pub mod opening;
pub mod outbox;
pub mod preview;
mod probe;
pub mod profiles;
mod reports;
use std::sync::Arc;
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .channel_interceptor(delivery::deliver)
        .plugin(tauri_plugin_device::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let device = device::AndroidDevice(app.handle().clone());
            let data = app.path().app_data_dir()?;
            let pending = reports::PendingCrashes::new(data.clone());
            if reports::mobile_reports() {
                pending.install(app.package_info().version.to_string());
            }
            app.manage(pending);
            let profiles = profiles::Profiles::open(data.clone());
            network::remember_in(&data);
            let native = Arc::new(device.clone());
            let links = Arc::new(links::Links::new(
                native.clone(),
                native,
                Arc::new(ports::SystemClock),
            ));
            alerts::init(&data);
            alerts::attach(&links);
            app.manage(ipc::AppCore {
                profiles: tokio::sync::Mutex::new(profiles),
                operations: tokio::sync::Mutex::new(()),
                pairing: std::sync::Mutex::new(None),
                outbox: outbox::Outbox::new(data),
                links,
                device,
                previews: Arc::new(preview::Previews::default()),
            });
            Ok(())
        })
        .on_page_load(|webview, load| {
            if load.event() == tauri::webview::PageLoadEvent::Started {
                webview.state::<ipc::AppCore>().page_started();
            }
        })
        .invoke_handler(tauri::generate_handler![
            ipc::profiles,
            ipc::pair,
            ipc::pair_cancel,
            ipc::local_network_needed,
            ipc::request_local_network,
            ipc::local_network_prompt_state,
            ipc::local_network_settings,
            ipc::rename_profile,
            ipc::forget,
            ipc::outbox_put,
            ipc::outbox_list,
            ipc::outbox_remove,
            ipc::link_page,
            ipc::link_open,
            ipc::link_connect,
            ipc::link_send,
            ipc::link_send_binary,
            ipc::link_sent,
            ipc::link_check,
            ipc::link_opening,
            ipc::link_parkable,
            ipc::link_close,
            ipc::device_events,
            ipc::window_layout,
            ipc::mic_request,
            ipc::share_text,
            ipc::shared_read,
            ipc::shared_ack,
            ipc::app_update_check,
            ipc::app_update_begin,
            ipc::app_update_chunk,
            ipc::app_update_commit,
            ipc::app_update_cancel,
            ipc::save_begin,
            ipc::save_chunk,
            ipc::save_finish,
            ipc::save_cancel,
            ipc::notify,
            ipc::cancel_notifications,
            ipc::request_notifications,
            ipc::app_info,
            ipc::keep_awake,
            ipc::alerts_state,
            ipc::alerts_configure,
            ipc::alerts_paused_notice,
            ipc::alerts_push,
            ipc::alerts_push_distributor,
            ipc::alerts_push_retry,
            ipc::alerts_seen,
            ipc::alerts_handled,
            ipc::alerts_set_tier,
            ipc::alerts_viewing,
            ipc::alerts_battery,
            ipc::alerts_channel,
            ipc::scan_pairing_code,
            ipc::haptic,
            ipc::shell_theme,
            ipc::shell_immersive,
            ipc::app_lock_state,
            ipc::app_lock_configure,
            ipc::app_unlock,
            ipc::app_confirm,
            ipc::app_lock,
            ipc::app_lock_screen_ready,
            preview::preview_open,
            preview::preview_close,
            preview::preview_show,
            preview::preview_picture_read,
            preview::preview_picture_ack,
            preview::preview_pending,
            live::live_media,
            feedback::feedback_record,
            feedback::feedback_stop,
            feedback::feedback_play,
            feedback::feedback_read,
            feedback::feedback_discard,
            ipc::notification_permission,
            clip::clip_begin,
            clip::clip_write,
            clip::clip_trim,
            clip::clip_read,
            clip::clip_discard,
            reports::take_native_crashes,
            reports::screenshot_supported,
            reports::start_screenshot_watch,
            reports::stop_screenshot_watch,
            reports::capture_own_view,
        ])
        .build(tauri::generate_context!())
        .expect("start app")
        .run(|_app, event| {
            #[cfg(target_os = "android")]
            if let tauri::RunEvent::Exit = event {
                exit_now();
            }
            #[cfg(target_os = "ios")]
            if let tauri::RunEvent::Opened { urls } = event {
                opened(_app, urls);
            }
            #[cfg(not(mobile))]
            let _ = event;
        });
}

/// Hands links the iPhone opened the app with to the plugin, which gives them
/// to the app as Android's do: Tauri, not the plugin, hears of them on iOS.
#[cfg(target_os = "ios")]
fn opened(app: &tauri::AppHandle, urls: Vec<url::Url>) {
    use tauri_plugin_device::DeviceExt;
    let app = app.clone();
    let urls: Vec<String> = urls.into_iter().map(String::from).collect();
    tauri::async_runtime::spawn(async move {
        let _ = app
            .device()
            .call::<()>("appLinks", serde_json::json!({ "urls": urls }))
            .await;
    });
}

/// Ends the process once the app's window has closed, as when it is swiped
/// away.
///
/// Tauri would call `exit`, whose C++ cleanup can tear down Android's drawing
/// threads while they still run. The app then crashes as it closes: Android
/// says it keeps stopping, and waits up to half an hour before restarting the
/// alert service. `_exit` ends the process without that cleanup.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
fn exit_now() -> ! {
    // SAFETY: `_exit` takes no pointers and does not return; nothing of ours
    // runs at exit, and other threads stop as they would under `exit`.
    unsafe { libc::_exit(0) }
}
