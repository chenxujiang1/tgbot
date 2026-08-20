use std::{
    collections::HashSet,
    future::Future,
    path::{Path, PathBuf},
    time::Duration,
};
use tauri::{AppHandle, Emitter, State};
#[cfg(not(target_os = "android"))]
use tauri_plugin_dialog::{DialogExt, FilePath};
use tauri_plugin_notification::NotificationExt;
#[cfg(not(target_os = "android"))]
use tauri_plugin_opener::OpenerExt;
use zeroize::Zeroizing;

use crate::{
    error::{AppError, AppResult},
    models::{
        Attachment, BotInfo, ChatMessage, Conversation, ConversationKey, MessageDraft,
        NotificationRoute, Page, StorageStats, TransferProgress, UnreadCountChanged,
    },
    state::{bot_for_user, resume_workers, start_worker, update_status, AppState},
    transfer::{ensure_available_space, TransferControl},
};

#[tauri::command]
pub async fn add_bot(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
) -> AppResult<BotInfo> {
    let token = Zeroizing::new(token);
    crate::telegram::TelegramClient::validate_token(&token)?;
    let (user, webhook) = with_timeout(Duration::from_secs(25), async {
        let _ = app.emit("bot_add_progress", "正在连接 Telegram 并验证 Bot 身份…");
        let user = state.telegram.get_me(&token).await?;
        let _ = app.emit("bot_add_progress", "Bot 身份有效，正在检查 Webhook…");
        let webhook = state.telegram.get_webhook_info(&token).await?;
        Ok((user, webhook))
    })
    .await?;
    let webhook_url = (!webhook.url.is_empty()).then_some(webhook.url);
    let bot = bot_for_user(&user, webhook_url);
    let _ = app.emit("bot_add_progress", "正在将 Token 保存到系统安全凭据库…");
    let credential_state = state.inner().clone();
    let credential_bot_id = bot.id.clone();
    let credential_token = Zeroizing::new(token.to_string());
    run_credential_task(Duration::from_secs(20), move || {
        credential_state.save_token(&credential_bot_id, &credential_token)?;
        credential_state.verify_token(&credential_bot_id, &credential_token)
    })
    .await?;
    let _ = app.emit("bot_add_progress", "Token 已安全保存，正在校验本地数据…");
    let _ = app.emit("bot_add_progress", "正在创建本地 Bot 数据…");
    if let Err(error) = state.db.add_bot(&bot) {
        let _ = state.delete_token(&bot.id);
        return Err(error);
    }
    if bot.webhook_url.is_none() {
        start_worker(app, state.inner().clone(), bot.id.clone());
    }
    Ok(bot)
}

async fn with_timeout<T>(
    duration: Duration,
    operation: impl Future<Output = AppResult<T>>,
) -> AppResult<T> {
    tokio::time::timeout(duration, operation)
        .await
        .map_err(|_| AppError::TelegramSetupTimeout)?
}

async fn run_credential_task<T, F>(duration: Duration, operation: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> AppResult<T> + Send + 'static,
{
    let task = tauri::async_runtime::spawn_blocking(operation);
    tokio::time::timeout(duration, task)
        .await
        .map_err(|_| AppError::CredentialTimeout)?
        .map_err(|_| AppError::Credential("安全凭据库任务异常终止".into()))?
}

async fn run_blocking_task<T, F>(operation: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> AppResult<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(operation)
        .await
        .map_err(|_| AppError::Other("后台任务异常终止".into()))?
}

fn emit_transfer_progress(app: &AppHandle, progress: TransferProgress) {
    let _ = app.emit("transfer_progress", progress);
}

fn transfer_control(
    app: &AppHandle,
    cancellation: tokio_util::sync::CancellationToken,
    transfer_id: String,
    direction: &'static str,
    message_id: Option<String>,
    attachment_id: Option<String>,
) -> TransferControl {
    let app = app.clone();
    TransferControl::new(cancellation, move |transferred, total| {
        emit_transfer_progress(
            &app,
            TransferProgress {
                transfer_id: transfer_id.clone(),
                direction: direction.to_owned(),
                message_id: message_id.clone(),
                attachment_id: attachment_id.clone(),
                transferred_bytes: transferred,
                total_bytes: total,
                state: "running".into(),
            },
        );
    })
}

#[tauri::command]
pub async fn list_bots(state: State<'_, AppState>) -> AppResult<Vec<BotInfo>> {
    let db = state.db.clone();
    run_blocking_task(move || db.list_bots()).await
}

#[tauri::command]
pub fn set_bot_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    bot_id: String,
    enabled: bool,
) -> AppResult<()> {
    state.db.set_bot_enabled(&bot_id, enabled)?;
    if enabled {
        start_worker(app, state.inner().clone(), bot_id)
    } else {
        state.stop_worker(&bot_id);
        update_status(&app, &state, &bot_id, "stopped", None)?;
    }
    Ok(())
}

#[tauri::command]
pub fn reconnect_bot(app: AppHandle, state: State<'_, AppState>, bot_id: String) -> AppResult<()> {
    let bot = state.db.get_bot(&bot_id)?;
    if !bot.enabled {
        return Err(AppError::Other("Bot 已停止，请先启动后再重连".into()));
    }
    if matches!(bot.status.as_str(), "webhook_conflict" | "polling_conflict") {
        return Err(AppError::Other(
            "当前连接冲突需要先处理，不能直接重连".into(),
        ));
    }
    update_status(&app, &state, &bot_id, "connecting", None)?;
    start_worker(app, state.inner().clone(), bot_id);
    Ok(())
}

#[tauri::command]
pub fn resume_connections(app: AppHandle, state: State<'_, AppState>) -> AppResult<()> {
    resume_workers(app, state.inner().clone())
}

#[tauri::command]
pub fn remove_bot(state: State<'_, AppState>, bot_id: String, delete_data: bool) -> AppResult<()> {
    state.stop_worker(&bot_id);
    state.delete_token(&bot_id)?;
    state.db.remove_bot(&bot_id, delete_data)
}

#[tauri::command]
pub async fn resolve_webhook_conflict(
    app: AppHandle,
    state: State<'_, AppState>,
    bot_id: String,
) -> AppResult<()> {
    let token = state.token(&bot_id)?;
    state.telegram.delete_webhook(&token).await?;
    state.db.set_webhook(&bot_id, None)?;
    update_status(&app, &state, &bot_id, "connecting", None)?;
    start_worker(app, state.inner().clone(), bot_id);
    Ok(())
}

#[tauri::command]
pub async fn list_conversations(
    state: State<'_, AppState>,
    bot_id: String,
    filter: String,
    cursor: Option<String>,
) -> AppResult<Page<Conversation>> {
    let db = state.db.clone();
    run_blocking_task(move || db.list_conversations(&bot_id, &filter, cursor.as_deref())).await
}

#[tauri::command]
pub async fn list_messages(
    state: State<'_, AppState>,
    conversation: ConversationKey,
    cursor: Option<String>,
) -> AppResult<Page<ChatMessage>> {
    let db = state.db.clone();
    run_blocking_task(move || db.list_messages(&conversation, cursor.as_deref())).await
}

#[tauri::command]
pub async fn mark_conversation_read(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation: ConversationKey,
    through_message_id: String,
) -> AppResult<UnreadCountChanged> {
    let db = state.db.clone();
    let unread =
        run_blocking_task(move || db.mark_read(&conversation, &through_message_id)).await?;
    let _ = app.emit("unread_count_changed", &unread);
    Ok(unread)
}

#[tauri::command]
pub fn set_ui_context(
    state: State<'_, AppState>,
    window_active: bool,
    active_conversation_id: Option<String>,
) -> AppResult<()> {
    state.set_ui_context(window_active, active_conversation_id)
}

#[tauri::command]
pub fn notification_permission_state(app: AppHandle) -> AppResult<String> {
    app.notification()
        .permission_state()
        .map(|state| state.to_string())
        .map_err(|_| AppError::Other("无法读取系统通知权限".into()))
}

#[tauri::command]
pub fn request_notification_permission(app: AppHandle) -> AppResult<String> {
    app.notification()
        .request_permission()
        .map(|state| state.to_string())
        .map_err(|_| AppError::Other("无法请求系统通知权限".into()))
}

#[tauri::command]
pub fn take_notification_route(
    _state: State<'_, AppState>,
) -> AppResult<Option<NotificationRoute>> {
    #[cfg(target_os = "android")]
    {
        take_android_notification_route(&_state)
    }
    #[cfg(not(target_os = "android"))]
    {
        Ok(None)
    }
}

#[cfg(any(target_os = "android", test))]
fn parse_notification_route(source: &str) -> Option<NotificationRoute> {
    let value: serde_json::Value = serde_json::from_str(source).ok()?;
    let notification = value.get("notification").unwrap_or(&value);
    let extra = notification.get("extra")?;
    Some(NotificationRoute {
        bot_id: extra.get("botId")?.as_str()?.to_owned(),
        conversation_id: extra.get("conversationId")?.as_str()?.to_owned(),
    })
}

#[cfg(target_os = "android")]
fn take_android_notification_route(state: &AppState) -> AppResult<Option<NotificationRoute>> {
    use jni::objects::{JObject, JString, JValue};
    use tao::platform::android::prelude::main_android_context;

    const ROUTE_EXTRA: &str = "LocalNotficationObject";
    const NOTIFICATION_ID_EXTRA: &str = "NotificationId";
    let context = main_android_context()
        .ok_or_else(|| AppError::Other("Android Activity 尚未就绪".into()))?;
    let vm = unsafe { jni::JavaVM::from_raw(context.java_vm.cast()) }
        .map_err(|_| AppError::Other("无法连接 Android 运行环境".into()))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|_| AppError::Other("无法连接 Android 主线程".into()))?;
    let activity = unsafe { JObject::from_raw(context.context_jobject.cast()) };
    let activity = env
        .new_global_ref(activity)
        .map_err(|_| AppError::Other("无法读取 Android Activity".into()))?;
    let intent = env
        .call_method(
            activity.as_obj(),
            "getIntent",
            "()Landroid/content/Intent;",
            &[],
        )
        .and_then(|value| value.l())
        .map_err(|_| AppError::Other("无法读取 Android 启动信息".into()))?;
    if intent.is_null() {
        return Ok(None);
    }
    let key = env
        .new_string(ROUTE_EXTRA)
        .map_err(|_| AppError::Other("无法读取通知路由".into()))?;
    let key_object = JObject::from(key);
    let source = env
        .call_method(
            &intent,
            "getStringExtra",
            "(Ljava/lang/String;)Ljava/lang/String;",
            &[JValue::Object(&key_object)],
        )
        .and_then(|value| value.l())
        .map_err(|_| AppError::Other("无法读取通知路由".into()))?;
    let route = if source.is_null() {
        None
    } else {
        let source: String = env
            .get_string(&JString::from(source))
            .map_err(|_| AppError::Other("通知路由格式无效".into()))?
            .into();
        parse_notification_route(&source)
    };
    let _ = env.call_method(
        &intent,
        "removeExtra",
        "(Ljava/lang/String;)V",
        &[JValue::Object(&key_object)],
    );
    if route.is_some() {
        return Ok(route);
    }

    // Native Rust notifications in tauri-plugin-notification 2.3 do not populate
    // Android's sourceJson field. The stable NotificationId is still available.
    let id_key = env
        .new_string(NOTIFICATION_ID_EXTRA)
        .map_err(|_| AppError::Other("无法读取通知路由".into()))?;
    let id_key_object = JObject::from(id_key);
    let notification_id = env
        .call_method(
            &intent,
            "getIntExtra",
            "(Ljava/lang/String;I)I",
            &[JValue::Object(&id_key_object), JValue::Int(i32::MIN)],
        )
        .and_then(|value| value.i())
        .map_err(|_| AppError::Other("无法读取通知路由".into()))?;
    let _ = env.call_method(
        &intent,
        "removeExtra",
        "(Ljava/lang/String;)V",
        &[JValue::Object(&id_key_object)],
    );
    if notification_id == i32::MIN {
        return Ok(None);
    }
    state.db.notification_route(notification_id)
}

#[tauri::command]
pub async fn search_messages(
    state: State<'_, AppState>,
    bot_id: String,
    query: String,
    cursor: Option<String>,
) -> AppResult<Page<ChatMessage>> {
    if query.trim().is_empty() {
        return Ok(Page {
            items: vec![],
            next_cursor: None,
        });
    }
    let query = query.trim().to_owned();
    let db = state.db.clone();
    run_blocking_task(move || db.search_messages(&bot_id, &query, cursor.as_deref())).await
}

#[tauri::command]
pub async fn send_message(
    app: AppHandle,
    state: State<'_, AppState>,
    draft: MessageDraft,
) -> AppResult<ChatMessage> {
    let mut local = state.db.create_outgoing(&draft)?;
    if let Some(path) = draft.file_path.as_deref() {
        local.attachments.push(
            state
                .db
                .add_outgoing_attachment(&local.id, &draft.kind, path)?,
        );
        let _ = app.emit("message_delivery_changed", &local);
    }
    complete_early_send_error(
        &app,
        &state,
        &local.id,
        send_existing(&app, &state, &local.id, &draft).await,
    )
}

fn complete_early_send_error(
    app: &AppHandle,
    state: &AppState,
    local_id: &str,
    result: AppResult<ChatMessage>,
) -> AppResult<ChatMessage> {
    match result {
        Ok(message) => Ok(message),
        Err(error) => {
            let message = state.db.complete_outgoing(
                local_id,
                None,
                None,
                "failed",
                Some(&error.to_string()),
            )?;
            let _ = app.emit("message_delivery_changed", &message);
            Ok(message)
        }
    }
}

async fn send_existing(
    app: &AppHandle,
    state: &AppState,
    local_id: &str,
    draft: &MessageDraft,
) -> AppResult<ChatMessage> {
    let conversation_id = crate::db::conversation_id(
        &draft.conversation.bot_id,
        draft.conversation.chat_id,
        draft.conversation.topic_id,
    );
    let send_lock = state.send_lock(&conversation_id)?;
    let _send_guard = send_lock.lock().await;
    let token = state.token(&draft.conversation.bot_id)?;
    let upload_transfer = if draft.file_path.is_some() {
        let transfer_id = format!("upload:{local_id}");
        let cancellation = state.begin_transfer(&transfer_id)?;
        Some((transfer_id, cancellation))
    } else {
        None
    };
    let mut rate_limit_retries = 0u8;
    let (send_result, last_control) = loop {
        let control = upload_transfer.as_ref().map(|(transfer_id, cancellation)| {
            transfer_control(
                app,
                cancellation.clone(),
                transfer_id.clone(),
                "upload",
                Some(local_id.to_owned()),
                None,
            )
        });
        match state.telegram.send(&token, draft, control.clone()).await {
            Err(AppError::Telegram {
                code: 429,
                retry_after: Some(delay),
                ..
            }) if rate_limit_retries < 3 => {
                rate_limit_retries += 1;
                let wait = tokio::time::sleep(std::time::Duration::from_secs(delay.max(1)));
                if let Some((_, cancellation)) = upload_transfer.as_ref() {
                    tokio::select! {
                        _ = cancellation.cancelled() => {
                            break (Err(AppError::TransferCancelled { uncertain: false }), control);
                        }
                        _ = wait => {}
                    }
                } else {
                    wait.await;
                }
            }
            result => break (result, control),
        }
    };
    if let Some((transfer_id, _)) = upload_transfer.as_ref() {
        let terminal_state = match &send_result {
            Ok(_) => "completed",
            Err(AppError::TransferCancelled { .. }) => "cancelled",
            Err(_) => "failed",
        };
        state.finish_transfer(transfer_id);
        emit_transfer_progress(
            app,
            TransferProgress {
                transfer_id: transfer_id.clone(),
                direction: "upload".into(),
                message_id: Some(local_id.to_owned()),
                attachment_id: None,
                transferred_bytes: last_control
                    .as_ref()
                    .map_or(0, TransferControl::transferred),
                total_bytes: last_control.as_ref().map_or(0, TransferControl::total),
                state: terminal_state.into(),
            },
        );
    }
    let mut message = match send_result {
        Ok(value) => state.db.complete_outgoing(
            local_id,
            value["message_id"].as_i64(),
            value["date"].as_i64(),
            "sent",
            None,
        )?,
        Err(AppError::TransferCancelled { uncertain }) => state.db.complete_outgoing(
            local_id,
            None,
            None,
            if uncertain { "uncertain" } else { "failed" },
            Some(if uncertain {
                "上传取消时 Telegram 可能已收到消息，发送结果不确定"
            } else {
                "上传已取消"
            }),
        )?,
        Err(AppError::Network(error)) if error.is_timeout() => state.db.complete_outgoing(
            local_id,
            None,
            None,
            "uncertain",
            Some("请求超时，Telegram 可能已经收到消息"),
        )?,
        Err(error) => {
            state
                .db
                .complete_outgoing(local_id, None, None, "failed", Some(&error.to_string()))?
        }
    };
    if message.delivery_state == "sent" {
        let _ = promote_staged_attachments(state, &mut message);
    }
    let _ = app.emit("message_delivery_changed", &message);
    Ok(message)
}

#[tauri::command]
pub async fn retry_failed_message(
    app: AppHandle,
    state: State<'_, AppState>,
    local_id: String,
    confirm_uncertain: bool,
) -> AppResult<ChatMessage> {
    let draft = state.db.prepare_retry(&local_id, confirm_uncertain)?;
    complete_early_send_error(
        &app,
        &state,
        &local_id,
        send_existing(&app, &state, &local_id, &draft).await,
    )
}

#[tauri::command]
pub async fn choose_attachment(
    app: AppHandle,
    state: State<'_, AppState>,
    kind: String,
) -> AppResult<Option<String>> {
    pick_file(&app, &state.outbox_dir, &kind).await
}

#[cfg(not(target_os = "android"))]
async fn pick_file(app: &AppHandle, stage: &Path, _kind: &str) -> AppResult<Option<String>> {
    let selected = app.dialog().file().blocking_pick_file();
    match selected {
        None => Ok(None),
        Some(FilePath::Path(path)) => stage_local_file(&path, stage).map(Some),
        Some(FilePath::Url(_)) => Err(AppError::Other("无法读取所选文件 URI".into())),
    }
}

#[cfg(target_os = "android")]
async fn pick_file(app: &AppHandle, stage: &Path, kind: &str) -> AppResult<Option<String>> {
    use std::io::Write;
    use tauri_plugin_android_fs::AndroidFsExt;
    let mime = match kind {
        "photo" => "image/*",
        "video" => "video/*",
        "voice" => "audio/*",
        _ => "*/*",
    };
    let files = app
        .android_fs_async()
        .picker()
        .pick_files(None, &[mime], false)
        .await
        .map_err(|e| AppError::Other(e.to_string()))?;
    let Some(uri) = files.first() else {
        return Ok(None);
    };
    let api = app.android_fs_async();
    let name = api
        .get_name(uri)
        .await
        .unwrap_or_else(|_| "attachment".into());
    std::fs::create_dir_all(stage)?;
    let source_size = api
        .get_metadata(uri)
        .await
        .map_err(|_| AppError::Other("无法读取附件大小".into()))?
        .len();
    if source_size > 50 * 1024 * 1024 {
        return Err(AppError::FileTooLarge);
    }
    ensure_available_space(stage, source_size)?;
    let target = staged_attachment_target(stage, &name)?;
    let mut source = api
        .open_file_readable(uri)
        .await
        .map_err(|e| AppError::Other(e.to_string()))?;
    let mut dest = std::fs::File::create(&target)?;
    std::io::copy(&mut source, &mut dest)?;
    dest.flush()?;
    Ok(Some(target.to_string_lossy().into_owned()))
}

#[tauri::command]
pub async fn prepare_attachment(
    app: AppHandle,
    state: State<'_, AppState>,
    attachment_id: String,
) -> AppResult<Attachment> {
    let (attachment, _) = ensure_attachment_local(&app, &state, &attachment_id).await?;
    Ok(attachment)
}

#[tauri::command]
pub fn acquire_attachment_preview(
    state: State<'_, AppState>,
    attachment_id: String,
    lease_id: String,
) -> AppResult<()> {
    let attachment = state.db.attachment(&attachment_id)?;
    let path = attachment
        .local_path
        .as_deref()
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .ok_or_else(|| AppError::Other("媒体尚未下载或缓存已被清理".into()))?;
    state.acquire_media_preview_lease(&lease_id, &path)
}

#[tauri::command]
pub fn release_attachment_preview(state: State<'_, AppState>, lease_id: String) -> AppResult<bool> {
    state.release_media_preview_lease(&lease_id)
}

async fn ensure_attachment_local(
    app: &AppHandle,
    state: &AppState,
    attachment_id: &str,
) -> AppResult<(Attachment, PathBuf)> {
    let attachment = state.db.attachment(attachment_id)?;
    let path = if let Some(path) = attachment
        .local_path
        .as_deref()
        .filter(|p| Path::new(p).exists())
    {
        PathBuf::from(path)
    } else {
        let (bot_id, file_id, kind, name) = state.db.attachment_remote(attachment_id)?;
        let token = state.token(&bot_id)?;
        let folder = state.media_dir.join("downloads");
        std::fs::create_dir_all(&folder)?;
        let ext = name
            .as_deref()
            .and_then(|n| Path::new(n).extension())
            .and_then(|v| v.to_str())
            .unwrap_or(match kind.as_str() {
                "photo" => "jpg",
                "video" => "mp4",
                "voice" => "ogg",
                _ => "bin",
            });
        let path = folder.join(format!("{}.{}", attachment_id, ext));
        let transfer_id = format!("download:{attachment_id}");
        let cancellation = state.begin_transfer(&transfer_id)?;
        if let Err(error) = state.db.set_attachment_state(attachment_id, "downloading") {
            state.finish_transfer(&transfer_id);
            return Err(error);
        }
        let control = transfer_control(
            app,
            cancellation,
            transfer_id.clone(),
            "download",
            None,
            Some(attachment_id.to_owned()),
        );
        let download_result = state
            .telegram
            .download_file(&token, &file_id, &path, control.clone())
            .await;
        state.finish_transfer(&transfer_id);
        let terminal_state = match &download_result {
            Ok(()) => "completed",
            Err(AppError::TransferCancelled { .. }) => "cancelled",
            Err(_) => "failed",
        };
        emit_transfer_progress(
            app,
            TransferProgress {
                transfer_id: transfer_id.clone(),
                direction: "download".into(),
                message_id: None,
                attachment_id: Some(attachment_id.to_owned()),
                transferred_bytes: control.transferred(),
                total_bytes: control.total(),
                state: terminal_state.into(),
            },
        );
        if let Err(error) = download_result {
            let state_name = if matches!(error, AppError::TransferCancelled { .. }) {
                "remote"
            } else {
                "failed"
            };
            state.db.set_attachment_state(attachment_id, state_name)?;
            return Err(error);
        }
        state
            .db
            .set_attachment_local(attachment_id, &path.to_string_lossy(), "ready")?;
        let _ = enforce_media_cache_limit(state)?;
        path
    };
    let _ = filetime::set_file_mtime(&path, filetime::FileTime::now());
    let attachment = state.db.attachment(attachment_id)?;
    Ok((attachment, path))
}

#[tauri::command]
pub async fn open_attachment(
    app: AppHandle,
    state: State<'_, AppState>,
    attachment_id: String,
) -> AppResult<()> {
    #[cfg(target_os = "android")]
    let (attachment, path) = ensure_attachment_local(&app, &state, &attachment_id).await?;
    #[cfg(not(target_os = "android"))]
    let (_, path) = ensure_attachment_local(&app, &state, &attachment_id).await?;

    #[cfg(target_os = "android")]
    open_android_attachment(&app, &state, &attachment, &path).await?;

    #[cfg(not(target_os = "android"))]
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|e| AppError::Other(e.to_string()))?;
    Ok(())
}

#[cfg(target_os = "android")]
async fn open_android_attachment(
    app: &AppHandle,
    state: &AppState,
    attachment: &crate::models::Attachment,
    path: &Path,
) -> AppResult<()> {
    use std::io::Write;
    use tauri_plugin_android_fs::{AndroidFsExt, PublicGeneralPurposeDir};

    let api = app.android_fs_async();
    let existing_uri = state
        .public_attachment_uris
        .lock()
        .ok()
        .and_then(|uris| uris.get(&attachment.id).cloned());
    if let Some(uri) = existing_uri {
        api.opener()
            .open_file(&uri)
            .await
            .map_err(|_| AppError::Other("无法使用系统应用打开该文件".into()))?;
        return Ok(());
    }

    let file_name = attachment
        .file_name
        .as_deref()
        .map(safe_name)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(safe_name)
        })
        .unwrap_or_else(|| format!("{}.bin", attachment.id));
    let relative_path = Path::new("TeleFrame").join(file_name);
    let inferred_mime = mime_guess::from_path(path).first_raw();
    let mime_type = attachment.mime_type.as_deref().or(inferred_mime);
    let public_storage = api.public_storage();
    let uri = public_storage
        .create_new_file_with_pending(
            None,
            PublicGeneralPurposeDir::Download,
            relative_path,
            mime_type,
        )
        .await
        .map_err(|_| AppError::Other("无法在系统下载目录中创建文件".into()))?;

    let destination = match api.open_file_writable(&uri).await {
        Ok(file) => file,
        Err(_) => {
            let _ = api.remove_file(&uri).await;
            return Err(AppError::Other("无法写入系统下载目录".into()));
        }
    };
    let source_path = path.to_path_buf();
    let copy_result = run_blocking_task(move || {
        let mut source = std::fs::File::open(source_path)?;
        let mut destination = destination;
        std::io::copy(&mut source, &mut destination)?;
        destination.flush()?;
        destination.sync_all()?;
        Ok(())
    })
    .await;
    if let Err(error) = copy_result {
        let _ = api.remove_file(&uri).await;
        return Err(error);
    }
    if public_storage.set_pending(&uri, false).await.is_err() {
        let _ = api.remove_file(&uri).await;
        return Err(AppError::Other("无法完成系统下载文件写入".into()));
    }

    if let Ok(mut uris) = state.public_attachment_uris.lock() {
        uris.insert(attachment.id.clone(), uri.clone());
        persist_public_attachment_uris(&state.public_attachment_uris_path, &uris)?;
    }
    api.opener()
        .open_file(&uri)
        .await
        .map_err(|_| AppError::Other("无法使用系统应用打开该文件".into()))?;
    Ok(())
}

#[cfg(target_os = "android")]
fn persist_public_attachment_uris(
    path: &Path,
    uris: &std::collections::HashMap<String, tauri_plugin_android_fs::FsUri>,
) -> AppResult<()> {
    let contents = serde_json::to_vec(uris)
        .map_err(|_| AppError::Other("无法保存 Android 文件打开记录".into()))?;
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, contents)?;
    std::fs::rename(temporary, path)?;
    Ok(())
}

#[tauri::command]
pub fn cancel_transfer(state: State<'_, AppState>, transfer_id: String) -> AppResult<bool> {
    Ok(state.cancel_transfer(&transfer_id))
}

#[tauri::command]
pub async fn clear_media_cache(state: State<'_, AppState>) -> AppResult<u64> {
    state.begin_cache_maintenance()?;
    let cache_dir = state.cache_dir.clone();
    let media_dir = state.media_dir.clone();
    let thumbnail_dir = state.thumbnail_dir.clone();
    let preview_leases = state.media_preview_leases.clone();
    let result = run_blocking_task(move || {
        let leases = preview_leases
            .lock()
            .map_err(|_| AppError::Other("媒体预览租约锁已损坏".into()))?;
        let protected = leases.values().cloned().collect::<HashSet<_>>();
        let removed_media = clear_cache_directory(&cache_dir, &media_dir, &protected)?;
        let removed_thumbnails =
            clear_cache_directory(&cache_dir, &thumbnail_dir, &HashSet::new())?;
        Ok(removed_media + removed_thumbnails)
    })
    .await;
    state.finish_cache_maintenance();
    result
}

#[tauri::command]
pub async fn storage_stats(state: State<'_, AppState>) -> AppResult<StorageStats> {
    let db = state.db.clone();
    let media_dir = state.media_dir.clone();
    let thumbnail_dir = state.thumbnail_dir.clone();
    let backup_dir = state.backup_dir.clone();
    let outbox_dir = state.outbox_dir.clone();
    run_blocking_task(move || {
        Ok(StorageStats {
            database_bytes: database_size(&db)?,
            media_bytes: dir_size(&media_dir),
            thumbnail_bytes: dir_size(&thumbnail_dir),
            backup_bytes: dir_size(&backup_dir),
            outbox_bytes: dir_size(&outbox_dir),
            cache_limit_bytes: db.media_cache_limit()?,
        })
    })
    .await
}

#[tauri::command]
pub async fn set_media_cache_limit(state: State<'_, AppState>, bytes: u64) -> AppResult<u64> {
    let db = state.db.clone();
    let media_dir = state.media_dir.clone();
    let preview_leases = state.media_preview_leases.clone();
    run_blocking_task(move || {
        db.set_media_cache_limit(bytes)?;
        let leases = preview_leases
            .lock()
            .map_err(|_| AppError::Other("媒体预览租约锁已损坏".into()))?;
        let protected = leases.values().cloned().collect::<HashSet<_>>();
        enforce_directory_limit(&media_dir, bytes, &protected)
    })
    .await
}

#[tauri::command]
pub async fn export_backup(
    _app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<Option<String>> {
    #[cfg(not(target_os = "android"))]
    let path = match _app
        .dialog()
        .file()
        .set_file_name(format!(
            "teleframe-{}.db",
            chrono::Local::now().format("%Y%m%d-%H%M")
        ))
        .blocking_save_file()
    {
        Some(FilePath::Path(p)) => p,
        None => return Ok(None),
        Some(FilePath::Url(_)) => return Err(AppError::Other("无法写入所选位置".into())),
    };
    #[cfg(target_os = "android")]
    let path = {
        std::fs::create_dir_all(&state.backup_dir)?;
        state.backup_dir.join(format!(
            "teleframe-{}.db",
            chrono::Local::now().format("%Y%m%d-%H%M")
        ))
    };
    let db = state.db.clone();
    let export_path = path.clone();
    run_blocking_task(move || db.export_to(&export_path)).await?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

#[tauri::command]
pub async fn import_backup(
    app: AppHandle,
    state: State<'_, AppState>,
    mode: String,
) -> AppResult<()> {
    let Some(path) = pick_file(&app, &state.import_dir, "document").await? else {
        return Ok(());
    };
    if mode == "replace" {
        state.stop_all_workers();
        let db = state.db.clone();
        for bot in run_blocking_task(move || db.list_bots()).await? {
            let _ = state.delete_token(&bot.id);
        }
    }
    let db = state.db.clone();
    run_blocking_task(move || db.import_from(Path::new(&path), &mode)).await
}

#[cfg(not(target_os = "android"))]
fn stage_local_file(path: &Path, stage: &Path) -> AppResult<String> {
    let source = path.canonicalize()?;
    if !source.is_file() {
        return Err(AppError::Other("所选附件不是普通文件".into()));
    }
    std::fs::create_dir_all(stage)?;
    let source_size = source.metadata()?.len();
    if source_size > 50 * 1024 * 1024 {
        return Err(AppError::FileTooLarge);
    }
    ensure_available_space(stage, source_size)?;
    let name = source
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("attachment");
    let target = staged_attachment_target(stage, name)?;
    std::fs::copy(&source, &target)?;
    Ok(target.to_string_lossy().into_owned())
}

fn staged_attachment_target(stage: &Path, name: &str) -> AppResult<PathBuf> {
    std::fs::create_dir_all(stage)?;
    let directory = stage.join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&directory)?;
    Ok(directory.join(safe_name(name)))
}

fn clear_cache_directory(
    cache_root: &Path,
    target: &Path,
    protected: &HashSet<PathBuf>,
) -> AppResult<u64> {
    let root = cache_root.canonicalize()?;
    let resolved = target.canonicalize()?;
    if resolved == root || !resolved.starts_with(&root) {
        return Err(AppError::Other("拒绝清理应用缓存范围之外的目录".into()));
    }
    let mut files = Vec::new();
    collect_cache_files(&resolved, &mut files)?;
    let mut removed = 0u64;
    for (path, size, _) in files {
        let file = path.canonicalize()?;
        if !file.starts_with(&resolved) || file == resolved {
            return Err(AppError::Other("拒绝清理应用缓存范围之外的文件".into()));
        }
        if protected.contains(&file) {
            continue;
        }
        std::fs::remove_file(file)?;
        removed = removed.saturating_add(size);
    }
    Ok(removed)
}

fn enforce_media_cache_limit(state: &AppState) -> AppResult<u64> {
    let leases = state
        .media_preview_leases
        .lock()
        .map_err(|_| AppError::Other("媒体预览租约锁已损坏".into()))?;
    let protected = leases.values().cloned().collect::<HashSet<_>>();
    enforce_directory_limit(&state.media_dir, state.db.media_cache_limit()?, &protected)
}

fn enforce_directory_limit(
    directory: &Path,
    limit: u64,
    protected: &HashSet<PathBuf>,
) -> AppResult<u64> {
    let root = directory.canonicalize()?;
    let mut files = Vec::new();
    collect_cache_files(&root, &mut files)?;
    let mut total = files.iter().map(|item| item.1).sum::<u64>();
    if total <= limit {
        return Ok(0);
    }
    files.sort_by_key(|item| item.2);
    let mut removed = 0u64;
    for (path, size, _) in files {
        if total <= limit {
            break;
        }
        let resolved = path.canonicalize()?;
        if !resolved.starts_with(&root) || resolved == root {
            return Err(AppError::Other("拒绝清理媒体缓存范围之外的文件".into()));
        }
        if protected.contains(&resolved) {
            continue;
        }
        std::fs::remove_file(&resolved)?;
        total = total.saturating_sub(size);
        removed += size;
    }
    Ok(removed)
}

fn collect_cache_files(
    directory: &Path,
    files: &mut Vec<(PathBuf, u64, std::time::SystemTime)>,
) -> AppResult<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        if metadata.is_dir() {
            collect_cache_files(&entry.path(), files)?;
        } else if metadata.is_file() {
            files.push((
                entry.path(),
                metadata.len(),
                metadata.modified().unwrap_or(std::time::UNIX_EPOCH),
            ));
        }
    }
    Ok(())
}

fn database_size(db: &crate::db::Database) -> AppResult<u64> {
    db.storage_size()
}

fn promote_staged_attachments(state: &AppState, message: &mut ChatMessage) -> AppResult<()> {
    let outbox_root = state.outbox_dir.canonicalize()?;
    let sent_directory = &state.sent_dir;
    std::fs::create_dir_all(sent_directory)?;
    for attachment in &mut message.attachments {
        let Some(local_path) = attachment.local_path.as_deref() else {
            continue;
        };
        let source = Path::new(local_path).canonicalize()?;
        if !source.starts_with(&outbox_root) || !source.is_file() {
            continue;
        }
        let staging_directory = source
            .parent()
            .filter(|directory| **directory != outbox_root && directory.starts_with(&outbox_root))
            .map(Path::to_path_buf);
        let name = source
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("attachment");
        let target = sent_directory.join(format!("{}-{}", attachment.id, safe_name(name)));
        match std::fs::rename(&source, &target) {
            Ok(()) => {}
            Err(_) => {
                std::fs::copy(&source, &target)?;
                std::fs::remove_file(&source)?;
            }
        }
        if let Some(directory) = staging_directory {
            let _ = std::fs::remove_dir(directory);
        }
        let target_text = target.to_string_lossy().into_owned();
        state
            .db
            .set_attachment_local(&attachment.id, &target_text, "ready")?;
        attachment.local_path = Some(target_text);
    }
    Ok(())
}

fn dir_size(path: &Path) -> u64 {
    std::fs::read_dir(path)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| {
            e.metadata()
                .map(|m| {
                    if m.is_dir() {
                        dir_size(&e.path())
                    } else {
                        m.len()
                    }
                })
                .unwrap_or(0)
        })
        .sum()
}
fn safe_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_cleanup_is_scoped_to_a_child_directory() {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("cache");
        let media = cache.join("media");
        let permanent = directory.path().join("backups");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::create_dir_all(&permanent).unwrap();
        std::fs::write(media.join("cached.bin"), b"cache").unwrap();
        std::fs::write(permanent.join("backup.db"), b"backup").unwrap();

        clear_cache_directory(&cache, &media, &HashSet::new()).unwrap();

        assert!(media.exists());
        assert!(!media.join("cached.bin").exists());
        assert!(permanent.join("backup.db").exists());
        assert!(clear_cache_directory(&cache, &cache, &HashSet::new()).is_err());
        assert!(clear_cache_directory(&cache, &permanent, &HashSet::new()).is_err());
    }

    #[test]
    fn cache_limit_removes_oldest_files_first() {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("media");
        std::fs::create_dir_all(&cache).unwrap();
        let oldest = cache.join("old.bin");
        let newest = cache.join("new.bin");
        std::fs::write(&oldest, vec![0u8; 8]).unwrap();
        std::fs::write(&newest, vec![0u8; 8]).unwrap();
        filetime::set_file_mtime(&oldest, filetime::FileTime::from_unix_time(1, 0)).unwrap();
        filetime::set_file_mtime(&newest, filetime::FileTime::from_unix_time(2, 0)).unwrap();

        assert_eq!(
            enforce_directory_limit(&cache, 8, &HashSet::new()).unwrap(),
            8
        );
        assert!(!oldest.exists());
        assert!(newest.exists());
    }

    #[test]
    fn cache_cleanup_and_limit_preserve_leased_media() {
        let directory = tempfile::tempdir().unwrap();
        let cache_root = directory.path().join("cache");
        let media = cache_root.join("media");
        std::fs::create_dir_all(&media).unwrap();
        let leased = media.join("leased.bin");
        let disposable = media.join("disposable.bin");
        std::fs::write(&leased, vec![1u8; 8]).unwrap();
        std::fs::write(&disposable, vec![2u8; 8]).unwrap();
        let protected = HashSet::from([leased.canonicalize().unwrap()]);

        assert_eq!(
            clear_cache_directory(&cache_root, &media, &protected).unwrap(),
            8
        );
        assert!(leased.exists());
        assert!(!disposable.exists());

        let replacement = media.join("replacement.bin");
        std::fs::write(&replacement, vec![3u8; 8]).unwrap();
        assert_eq!(enforce_directory_limit(&media, 8, &protected).unwrap(), 8);
        assert!(leased.exists());
        assert!(!replacement.exists());
    }

    #[test]
    fn staged_attachments_keep_the_original_safe_file_name() {
        let directory = tempfile::tempdir().unwrap();
        let first = staged_attachment_target(directory.path(), "sample video.mp4").unwrap();
        let second = staged_attachment_target(directory.path(), "sample video.mp4").unwrap();

        assert_eq!(first.file_name().unwrap(), "sample_video.mp4");
        assert_eq!(second.file_name().unwrap(), "sample_video.mp4");
        assert_ne!(first.parent(), second.parent());
        assert!(first.starts_with(directory.path()));
        assert!(second.starts_with(directory.path()));
    }

    #[tokio::test]
    async fn bot_setup_timeout_is_bounded_and_specific() {
        let result = with_timeout(Duration::from_millis(5), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok::<_, AppError>(())
        })
        .await;

        assert!(matches!(result, Err(AppError::TelegramSetupTimeout)));
    }

    #[tokio::test]
    async fn credential_task_timeout_is_bounded_and_specific() {
        let result = run_credential_task(Duration::from_millis(5), || {
            std::thread::sleep(Duration::from_millis(50));
            Ok::<_, AppError>(())
        })
        .await;

        assert!(matches!(result, Err(AppError::CredentialTimeout)));
    }

    #[tokio::test]
    async fn blocking_tasks_leave_the_async_runtime_thread() {
        let runtime_thread = std::thread::current().id();
        let blocking_thread = run_blocking_task(|| Ok(std::thread::current().id()))
            .await
            .unwrap();

        assert_ne!(runtime_thread, blocking_thread);
    }

    #[test]
    fn notification_route_accepts_native_and_action_payloads() {
        let direct = r#"{"extra":{"botId":"bot-1","conversationId":"conversation-2"}}"#;
        let action = r#"{"actionId":"tap","notification":{"extra":{"botId":"bot-1","conversationId":"conversation-2"}}}"#;
        let expected = NotificationRoute {
            bot_id: "bot-1".into(),
            conversation_id: "conversation-2".into(),
        };
        assert_eq!(parse_notification_route(direct), Some(expected.clone()));
        assert_eq!(parse_notification_route(action), Some(expected));
        assert_eq!(parse_notification_route("{}"), None);
    }
}
