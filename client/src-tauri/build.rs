// SPDX-License-Identifier: Apache-2.0
use std::{env, fs, path::Path};

fn setting(name: &str) -> bool {
    println!("cargo:rerun-if-env-changed={name}");
    match env::var_os(name) {
        None => false,
        Some(value) if value == "0" => false,
        Some(value) if value == "1" => true,
        _ => panic!("{name} must be 0 or 1"),
    }
}

fn configure_build_mode() {
    let personal = setting("OPHIO_PERSONAL_SIGNING");
    let public = setting("OPHIO_PUBLIC_RELEASE");
    assert!(
        !(personal && public),
        "A public build cannot use OPHIO_PERSONAL_SIGNING"
    );
    println!("cargo:rustc-check-cfg=cfg(ophio_personal_signing)");
    println!(
        "cargo:rustc-env=OPHIO_COMPILED_PERSONAL_SIGNING={}",
        u8::from(personal)
    );
    if personal {
        println!("cargo:rustc-cfg=ophio_personal_signing");
    }

    // The second mobile build can embed an existing web directory without
    // running Vite. Never infer the native mode from those potentially stale files.
    let dist = Path::new("../dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    if !dist.join("index.html").exists() {
        return; // Tauri may use a development server instead of embedded assets.
    }
    let prefix = if personal { "personal-" } else { "standard-" };
    let mut entries = 0;
    for asset in fs::read_dir(dist.join("assets")).expect("build the web client first") {
        let name = asset.expect("read web asset").file_name();
        let name = name.to_str().expect("UTF-8 web asset name");
        if name.ends_with(".js") {
            assert!(
                name.starts_with(prefix),
                "Rebuild the web client with the same OPHIO_PERSONAL_SIGNING setting"
            );
            if name[prefix.len()..].starts_with("entry-") {
                entries += 1;
            }
        }
    }
    assert_eq!(entries, 1, "Missing or mixed web entry scripts");
}

fn main() {
    configure_build_mode();
    println!("cargo:rerun-if-env-changed=OPHIO_ANDROID_CHANNEL");
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "profiles",
            "pair",
            "pair_cancel",
            "rename_profile",
            "forget",
            "outbox_put",
            "outbox_list",
            "outbox_remove",
            "link_page",
            "link_open",
            "link_connect",
            "link_send",
            "link_send_binary",
            "link_sent",
            "link_check",
            "link_opening",
            "link_parkable",
            "link_close",
            "device_events",
            "window_layout",
            "mic_request",
            "share_text",
            "shared_read",
            "shared_ack",
            "app_update_check",
            "app_update_begin",
            "app_update_chunk",
            "app_update_commit",
            "app_update_cancel",
            "save_begin",
            "save_chunk",
            "save_finish",
            "save_cancel",
            "notify",
            "cancel_notifications",
            "request_notifications",
            "app_info",
            "keep_awake",
            "alerts_state",
            "alerts_configure",
            "alerts_paused_notice",
            "alerts_push",
            "alerts_push_distributor",
            "alerts_push_retry",
            "alerts_seen",
            "alerts_handled",
            "alerts_set_tier",
            "alerts_viewing",
            "alerts_battery",
            "alerts_channel",
            "scan_pairing_code",
            "haptic",
            "shell_theme",
            "shell_immersive",
            "app_lock_state",
            "app_lock_configure",
            "app_unlock",
            "app_confirm",
            "app_lock",
            "app_lock_screen_ready",
            "preview_open",
            "preview_close",
            "preview_show",
            "preview_picture_read",
            "preview_picture_ack",
            "preview_pending",
            "live_media",
            "feedback_record",
            "feedback_stop",
            "feedback_play",
            "feedback_read",
            "feedback_discard",
            "notification_permission",
            "clip_begin",
            "clip_write",
            "clip_trim",
            "clip_read",
            "clip_discard",
            "take_native_crashes",
            "screenshot_supported",
            "start_screenshot_watch",
            "stop_screenshot_watch",
            "capture_own_view",
        ]),
    ))
    .expect("build native shell");
}
