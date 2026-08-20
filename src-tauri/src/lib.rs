mod commands;
mod db;
mod error;
mod models;
mod state;
mod telegram;
mod transfer;

use std::{
    collections::HashMap,
    sync::{atomic::AtomicU64, Arc, Mutex},
};
use tauri::Manager;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tauri::WindowEvent;
use tauri_plugin_keyring_store::KeyringPlugin;
use tracing_subscriber::EnvFilter;

use crate::{
    db::Database,
    state::{start_worker, AppState, UiContext},
    telegram::TelegramClient,
};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .without_time()
        .try_init();
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_keyring_store::Builder::new()
                .service("com.teleframe.inbox")
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init());
    #[cfg(target_os = "android")]
    let builder = builder.plugin(tauri_plugin_android_fs::init());
    builder
        .setup(|app| {
            #[cfg(target_os = "android")]
            initialize_android_keyring_context()?;
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            let cache_dir = app.path().app_cache_dir()?;
            let media_dir = cache_dir.join("media");
            let thumbnail_dir = cache_dir.join("thumbnails");
            let import_dir = cache_dir.join("imports");
            let backup_dir = data_dir.join("backups");
            let outbox_dir = data_dir.join("outbox");
            let sent_dir = data_dir.join("sent");
            #[cfg(target_os = "android")]
            let public_attachment_uris_path = data_dir.join("android-public-attachments.json");
            for directory in [
                &cache_dir,
                &media_dir,
                &thumbnail_dir,
                &import_dir,
                &backup_dir,
                &outbox_dir,
                &sent_dir,
            ] {
                std::fs::create_dir_all(directory)?;
            }
            let secrets = app.state::<KeyringPlugin>().store.as_ref().clone();
            #[cfg(target_os = "android")]
            {
                // Force the backend to capture a JNI GlobalRef while the first Activity is
                // alive. A missing probe value is expected and creates no credential.
                secrets.get_password("__teleframe_keyring_probe__")?;
            }
            let state = AppState {
                db: Database::open(&data_dir.join("teleframe.db"))?,
                secrets,
                telegram: TelegramClient::new()?,
                cache_dir,
                media_dir,
                thumbnail_dir,
                backup_dir,
                outbox_dir,
                sent_dir,
                import_dir,
                workers: Arc::new(Mutex::new(HashMap::new())),
                next_worker_generation: Arc::new(AtomicU64::new(1)),
                transfers: Arc::new(Mutex::new(HashMap::new())),
                media_preview_leases: Arc::new(Mutex::new(HashMap::new())),
                send_locks: Arc::new(Mutex::new(HashMap::new())),
                ui_context: Arc::new(Mutex::new(UiContext::default())),
                #[cfg(target_os = "android")]
                public_attachment_uris: Arc::new(Mutex::new(load_public_attachment_uris(
                    &public_attachment_uris_path,
                ))),
                #[cfg(target_os = "android")]
                public_attachment_uris_path,
            };
            app.manage(state.clone());
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            setup_tray(app)?;
            for bot in state.db.list_bots()?.into_iter().filter(|b| b.enabled) {
                start_worker(app.handle().clone(), state.clone(), bot.id);
            }
            Ok(())
        })
        .on_window_event(|_window, _event| {
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if let WindowEvent::CloseRequested { api, .. } = _event {
                api.prevent_close();
                let _ = _window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::add_bot,
            commands::list_bots,
            commands::set_bot_enabled,
            commands::reconnect_bot,
            commands::resume_connections,
            commands::remove_bot,
            commands::resolve_webhook_conflict,
            commands::list_conversations,
            commands::list_messages,
            commands::send_message,
            commands::retry_failed_message,
            commands::mark_conversation_read,
            commands::search_messages,
            commands::choose_attachment,
            commands::prepare_attachment,
            commands::acquire_attachment_preview,
            commands::release_attachment_preview,
            commands::open_attachment,
            commands::cancel_transfer,
            commands::clear_media_cache,
            commands::storage_stats,
            commands::set_media_cache_limit,
            commands::export_backup,
            commands::import_backup,
            commands::set_ui_context,
            commands::notification_permission_state,
            commands::request_notification_permission,
            commands::take_notification_route
        ])
        .run(tauri::generate_context!())
        .expect("TeleFrame failed to start");
}

#[cfg(target_os = "android")]
fn load_public_attachment_uris(
    path: &std::path::Path,
) -> HashMap<String, tauri_plugin_android_fs::FsUri> {
    std::fs::read(path)
        .ok()
        .and_then(|contents| serde_json::from_slice(&contents).ok())
        .unwrap_or_default()
}

#[cfg(target_os = "android")]
fn initialize_android_keyring_context() -> Result<(), Box<dyn std::error::Error>> {
    use tao::platform::android::prelude::main_android_context;

    let context = main_android_context().ok_or("Android Activity context is not ready")?;
    // SAFETY: Tauri/Tao owns both pointers for the Activity lifetime. This runs once during
    // application setup, before the keyring backend is initialized, as required by
    // android-native-keyring-store.
    unsafe {
        ndk_context::initialize_android_context(context.java_vm, context.context_jobject);
    }
    Ok(())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_tray(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::{
        menu::{Menu, MenuItem},
        tray::TrayIconBuilder,
    };
    let show = MenuItem::with_id(app, "show", "显示 TeleFrame", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let mut tray = TrayIconBuilder::new()
        .menu(&menu)
        .tooltip("TeleFrame")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            "quit" => {
                if let Some(state) = app.try_state::<AppState>() {
                    state.stop_all_workers();
                    let _ = state.db.checkpoint();
                }
                app.exit(0);
            }
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}
