use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};
use tauri_plugin_keyring_store::KeyringStore;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio_util::sync::CancellationToken;

use crate::{
    db::Database,
    error::{AppError, AppResult},
    models::{notification_id, BotInfo, ChatMessage, Conversation},
    telegram::{classify_error_kind, classify_status, TelegramClient},
};

const CACHE_MAINTENANCE_TRANSFER_ID: &str = "internal:cache-maintenance";

#[derive(Clone)]
pub struct AppState {
    pub db: Database,
    pub secrets: KeyringStore,
    pub telegram: TelegramClient,
    pub cache_dir: PathBuf,
    pub media_dir: PathBuf,
    pub thumbnail_dir: PathBuf,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub backup_dir: PathBuf,
    pub outbox_dir: PathBuf,
    pub sent_dir: PathBuf,
    pub import_dir: PathBuf,
    pub workers: Arc<Mutex<HashMap<String, WorkerHandle>>>,
    pub next_worker_generation: Arc<AtomicU64>,
    pub transfers: Arc<Mutex<HashMap<String, CancellationToken>>>,
    pub media_preview_leases: Arc<Mutex<HashMap<String, PathBuf>>>,
    pub send_locks: Arc<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
    pub ui_context: Arc<Mutex<UiContext>>,
    #[cfg(target_os = "android")]
    pub public_attachment_uris: Arc<Mutex<HashMap<String, tauri_plugin_android_fs::FsUri>>>,
    #[cfg(target_os = "android")]
    pub public_attachment_uris_path: PathBuf,
}

#[derive(Clone)]
pub struct WorkerHandle {
    generation: u64,
    cancellation: CancellationToken,
    wake: Arc<Notify>,
}

#[derive(Debug)]
struct RetryBackoff {
    next_seconds: u64,
}

impl Default for RetryBackoff {
    fn default() -> Self {
        Self { next_seconds: 1 }
    }
}

impl RetryBackoff {
    fn reset(&mut self) {
        self.next_seconds = 1;
    }

    fn delay(&mut self, retry_after: Option<u64>) -> u64 {
        if let Some(delay) = retry_after {
            return delay.clamp(1, 24 * 60 * 60);
        }
        let delay = self.next_seconds;
        self.next_seconds = self.next_seconds.saturating_mul(2).min(60);
        delay
    }
}

#[derive(Debug, Default)]
pub struct UiContext {
    pub window_active: bool,
    pub active_conversation_id: Option<String>,
    pub updated_at: Option<Instant>,
}

impl UiContext {
    fn suppresses(&self, conversation_id: &str) -> bool {
        self.window_active
            && self.active_conversation_id.as_deref() == Some(conversation_id)
            && self
                .updated_at
                .is_some_and(|updated| updated.elapsed() <= Duration::from_secs(30))
    }
}

impl AppState {
    pub fn token_account(bot_id: &str) -> String {
        format!("bot-token.{}", bot_id)
    }
    pub fn save_token(&self, bot_id: &str, token: &str) -> AppResult<()> {
        self.secrets
            .set_password(&Self::token_account(bot_id), token)
            .map_err(|e| AppError::Credential(e.to_string()))
    }
    pub fn verify_token(&self, bot_id: &str, expected: &str) -> AppResult<()> {
        let saved = self
            .secrets
            .get_password(&Self::token_account(bot_id))
            .map_err(|e| AppError::Credential(e.to_string()))?
            .ok_or_else(|| AppError::Credential("写入后未找到凭据".into()))?;
        let saved = zeroize::Zeroizing::new(saved);
        if saved.as_str() != expected {
            return Err(AppError::Credential("写入后凭据校验失败".into()));
        }
        Ok(())
    }
    pub fn token(&self, bot_id: &str) -> AppResult<String> {
        self.secrets
            .get_password_for_background(&Self::token_account(bot_id))
            .map_err(|e| AppError::Credential(e.to_string()))?
            .ok_or(AppError::MissingCredential)
    }
    pub fn delete_token(&self, bot_id: &str) -> AppResult<()> {
        self.secrets
            .delete(&Self::token_account(bot_id))
            .map_err(|e| AppError::Credential(e.to_string()))
    }
    pub fn stop_worker(&self, bot_id: &str) {
        if let Ok(mut workers) = self.workers.lock() {
            if let Some(worker) = workers.remove(bot_id) {
                worker.cancellation.cancel();
            }
        }
    }

    fn worker_exists(&self, bot_id: &str, wake: bool) -> bool {
        self.workers.lock().is_ok_and(|workers| {
            workers.get(bot_id).is_some_and(|worker| {
                if wake {
                    worker.wake.notify_one();
                }
                true
            })
        })
    }

    pub fn stop_all_workers(&self) {
        if let Ok(mut workers) = self.workers.lock() {
            for (_, worker) in workers.drain() {
                worker.cancellation.cancel();
            }
        }
        if let Ok(mut transfers) = self.transfers.lock() {
            for (_, token) in transfers.drain() {
                token.cancel();
            }
        }
    }

    pub fn begin_transfer(&self, transfer_id: &str) -> AppResult<CancellationToken> {
        let mut transfers = self
            .transfers
            .lock()
            .map_err(|_| AppError::Other("传输任务锁已损坏".into()))?;
        if transfers.contains_key(CACHE_MAINTENANCE_TRANSFER_ID) {
            return Err(AppError::Other("媒体缓存正在清理，请稍后重试".into()));
        }
        if transfers.contains_key(transfer_id) {
            return Err(AppError::Other("该文件正在传输".into()));
        }
        let cancellation = CancellationToken::new();
        transfers.insert(transfer_id.to_owned(), cancellation.clone());
        Ok(cancellation)
    }

    pub fn finish_transfer(&self, transfer_id: &str) {
        if let Ok(mut transfers) = self.transfers.lock() {
            transfers.remove(transfer_id);
        }
    }

    pub fn cancel_transfer(&self, transfer_id: &str) -> bool {
        self.transfers
            .lock()
            .ok()
            .and_then(|transfers| transfers.get(transfer_id).cloned())
            .is_some_and(|token| {
                token.cancel();
                true
            })
    }

    pub fn acquire_media_preview_lease(&self, lease_id: &str, path: &Path) -> AppResult<()> {
        if lease_id.is_empty() || lease_id.len() > 128 {
            return Err(AppError::Other("媒体预览租约标识无效".into()));
        }
        let mut leases = self
            .media_preview_leases
            .lock()
            .map_err(|_| AppError::Other("媒体预览租约锁已损坏".into()))?;
        let resolved = path.canonicalize()?;
        if !resolved.is_file() {
            return Err(AppError::Other("媒体缓存文件不存在，请重新下载".into()));
        }
        let allowed = [
            &self.media_dir,
            &self.thumbnail_dir,
            &self.outbox_dir,
            &self.sent_dir,
        ]
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .any(|root| resolved.starts_with(root));
        if !allowed {
            return Err(AppError::Other("拒绝预览应用目录之外的文件".into()));
        }
        leases.insert(lease_id.to_owned(), resolved);
        Ok(())
    }

    pub fn release_media_preview_lease(&self, lease_id: &str) -> AppResult<bool> {
        let mut leases = self
            .media_preview_leases
            .lock()
            .map_err(|_| AppError::Other("媒体预览租约锁已损坏".into()))?;
        Ok(leases.remove(lease_id).is_some())
    }

    pub fn begin_cache_maintenance(&self) -> AppResult<()> {
        let mut transfers = self
            .transfers
            .lock()
            .map_err(|_| AppError::Other("传输任务锁已损坏".into()))?;
        if !transfers.is_empty() {
            return Err(AppError::Other(
                "有文件正在传输，请等待完成或取消后再清理缓存".into(),
            ));
        }
        transfers.insert(
            CACHE_MAINTENANCE_TRANSFER_ID.into(),
            CancellationToken::new(),
        );
        Ok(())
    }

    pub fn finish_cache_maintenance(&self) {
        self.finish_transfer(CACHE_MAINTENANCE_TRANSFER_ID);
    }

    pub fn send_lock(&self, conversation_id: &str) -> AppResult<Arc<AsyncMutex<()>>> {
        let mut locks = self
            .send_locks
            .lock()
            .map_err(|_| AppError::Other("发送队列锁已损坏".into()))?;
        Ok(locks
            .entry(conversation_id.to_owned())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone())
    }

    pub fn set_ui_context(
        &self,
        window_active: bool,
        active_conversation_id: Option<String>,
    ) -> AppResult<()> {
        let mut context = self
            .ui_context
            .lock()
            .map_err(|_| AppError::Other("界面状态锁已损坏".into()))?;
        context.window_active = window_active;
        context.active_conversation_id = active_conversation_id;
        context.updated_at = Some(Instant::now());
        Ok(())
    }

    fn should_suppress_notification(&self, conversation_id: &str) -> bool {
        self.ui_context
            .lock()
            .is_ok_and(|context| context.suppresses(conversation_id))
    }
}

pub fn start_worker(app: AppHandle, state: AppState, bot_id: String) {
    let generation = state.next_worker_generation.fetch_add(1, Ordering::Relaxed);
    let cancellation = CancellationToken::new();
    let wake = Arc::new(Notify::new());
    let Ok(mut workers) = state.workers.lock() else {
        return;
    };
    if let Some(previous) = workers.insert(
        bot_id.clone(),
        WorkerHandle {
            generation,
            cancellation: cancellation.clone(),
            wake: wake.clone(),
        },
    ) {
        previous.cancellation.cancel();
    }
    drop(workers);

    tauri::async_runtime::spawn(async move {
        if let Err(error) = run_worker(&app, &state, &bot_id, &cancellation, &wake).await {
            let (status, message, _) = classify_status(&error);
            let _ = update_connection_failure(
                &app,
                &state,
                &bot_id,
                status,
                &message,
                classify_error_kind(&error),
                None,
            );
        }
        remove_worker_if_current(&state.workers, &bot_id, generation);
    });
}

fn remove_worker_if_current(
    workers: &Mutex<HashMap<String, WorkerHandle>>,
    bot_id: &str,
    generation: u64,
) {
    if let Ok(mut workers) = workers.lock() {
        if workers
            .get(bot_id)
            .is_some_and(|worker| worker.generation == generation)
        {
            workers.remove(bot_id);
        }
    }
}

pub fn resume_workers(app: AppHandle, state: AppState) -> AppResult<()> {
    for bot in state.db.list_bots()?.into_iter().filter(|bot| bot.enabled) {
        if matches!(
            bot.status.as_str(),
            "webhook_conflict" | "unauthorized" | "forbidden" | "polling_conflict"
        ) {
            continue;
        }
        let should_wake = matches!(bot.status.as_str(), "offline" | "connecting");
        if !state.worker_exists(&bot.id, should_wake) {
            start_worker(app.clone(), state.clone(), bot.id);
        }
    }
    Ok(())
}

async fn run_worker(
    app: &AppHandle,
    state: &AppState,
    bot_id: &str,
    cancel: &CancellationToken,
    wake: &Notify,
) -> AppResult<()> {
    let token = state.token(bot_id)?;
    let webhook = state.telegram.get_webhook_info(&token).await?;
    if !webhook.url.is_empty() {
        state.db.set_webhook(bot_id, Some(&webhook.url))?;
        update_status(
            app,
            state,
            bot_id,
            "webhook_conflict",
            Some("此 Bot 已配置 Webhook"),
        )?;
        return Ok(());
    }
    state.db.set_webhook(bot_id, None)?;
    update_status(app, state, bot_id, "connecting", None)?;
    let mut offset = state.db.last_update_id(bot_id)?;
    let mut backoff = RetryBackoff::default();
    loop {
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            result = state.telegram.get_updates(&token,offset) => result
        };
        match result {
            Ok(updates) => {
                backoff.reset();
                update_connection_success(app, state, bot_id)?;
                for update in updates {
                    let raw = serde_json::to_string(&update)?;
                    if let Some(outcome) = state.db.ingest_update(bot_id, &update, &raw)? {
                        let _ = app.emit("conversation_updated", &outcome.conversation);
                        let _ = app.emit("message_received", &outcome.message);
                        if let Ok(unread) = state.db.unread_counts(bot_id, &outcome.conversation.id)
                        {
                            let _ = app.emit("unread_count_changed", &unread);
                        }
                        notify(app, state, &outcome.conversation, &outcome.message);
                    }
                    offset = Some(offset.unwrap_or(i64::MIN).max(update.update_id));
                }
            }
            Err(error) => {
                let (status, message, retry_after) = classify_status(&error);
                if matches!(status, "unauthorized" | "forbidden" | "polling_conflict") {
                    update_connection_failure(
                        app,
                        state,
                        bot_id,
                        status,
                        &message,
                        classify_error_kind(&error),
                        None,
                    )?;
                    return Ok(());
                }
                let delay = backoff.delay(retry_after);
                update_connection_failure(
                    app,
                    state,
                    bot_id,
                    status,
                    &message,
                    classify_error_kind(&error),
                    Some(delay),
                )?;
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Ok(()),
                    _ = wake.notified() => {
                        update_status(app, state, bot_id, "connecting", None)?;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                }
            }
        }
    }
}

fn emit_bot_status(app: &AppHandle, state: &AppState, bot_id: &str) {
    if let Ok(bot) = state.db.get_bot(bot_id) {
        let _ = app.emit("bot_status_changed", bot);
    }
}

fn update_connection_success(app: &AppHandle, state: &AppState, bot_id: &str) -> AppResult<()> {
    state.db.record_bot_connected(bot_id)?;
    emit_bot_status(app, state, bot_id);
    Ok(())
}

fn update_connection_failure(
    app: &AppHandle,
    state: &AppState,
    bot_id: &str,
    status: &str,
    message: &str,
    error_kind: &str,
    retry_after_seconds: Option<u64>,
) -> AppResult<()> {
    state
        .db
        .record_bot_error(bot_id, status, message, error_kind, retry_after_seconds)?;
    emit_bot_status(app, state, bot_id);
    Ok(())
}

pub fn update_status(
    app: &AppHandle,
    state: &AppState,
    bot_id: &str,
    status: &str,
    message: Option<&str>,
) -> AppResult<()> {
    state.db.set_bot_status(bot_id, status, message)?;
    emit_bot_status(app, state, bot_id);
    Ok(())
}

fn notify(app: &AppHandle, state: &AppState, conversation: &Conversation, message: &ChatMessage) {
    use tauri_plugin_notification::{NotificationExt, PermissionState};

    if state.should_suppress_notification(&conversation.id)
        || app.notification().permission_state().ok() != Some(PermissionState::Granted)
    {
        return;
    }
    let body = notification_body(message);
    let _ = app
        .notification()
        .builder()
        .id(notification_id(&conversation.id))
        .title(&conversation.title)
        .body(body)
        .group(format!("teleframe:{}", conversation.bot_id))
        .extra("botId", &conversation.bot_id)
        .extra("conversationId", &conversation.id)
        .auto_cancel()
        .show();
}

fn notification_body(message: &ChatMessage) -> String {
    let content = message
        .text
        .as_deref()
        .unwrap_or(match message.kind.as_str() {
            "photo" => "[图片]",
            "document" => "[文件]",
            "voice" => "[语音]",
            "audio" => "[音频]",
            "video" => "[视频]",
            "animation" => "[动画]",
            "sticker" => "[贴纸]",
            _ => "收到新消息",
        });
    let content: String = content.chars().take(180).collect();
    match message.sender_name.as_deref() {
        Some(sender) if !sender.is_empty() => format!("{sender}: {content}"),
        _ => content,
    }
}

pub fn bot_for_user(user: &crate::models::TelegramUser, webhook: Option<String>) -> BotInfo {
    BotInfo {
        id: format!("bot-{}", user.id),
        telegram_bot_id: user.id,
        username: user.username.clone().unwrap_or_else(|| user.id.to_string()),
        display_name: format!(
            "{} {}",
            user.first_name,
            user.last_name.clone().unwrap_or_default()
        )
        .trim()
        .to_owned(),
        enabled: true,
        status: if webhook.is_some() {
            "webhook_conflict".into()
        } else {
            "connecting".into()
        },
        status_message: webhook.as_ref().map(|_| "此 Bot 已配置 Webhook".into()),
        last_connected_at: None,
        last_error_at: None,
        last_error_kind: None,
        next_retry_at: None,
        webhook_url: webhook,
        unread_count: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_ids_are_stable_and_conversation_scoped() {
        assert_eq!(
            notification_id("bot-1:chat-2"),
            notification_id("bot-1:chat-2")
        );
        assert_ne!(
            notification_id("bot-1:chat-2"),
            notification_id("bot-1:chat-3")
        );
        assert!(notification_id("anything") > 0);
    }

    #[test]
    fn active_conversation_is_suppressed_only_while_context_is_fresh() {
        let mut context = UiContext {
            window_active: true,
            active_conversation_id: Some("conversation-1".into()),
            updated_at: Some(Instant::now()),
        };
        assert!(context.suppresses("conversation-1"));
        assert!(!context.suppresses("conversation-2"));
        context.window_active = false;
        assert!(!context.suppresses("conversation-1"));
        context.window_active = true;
        context.updated_at = Some(Instant::now() - Duration::from_secs(31));
        assert!(!context.suppresses("conversation-1"));
    }

    #[test]
    fn successful_poll_resets_exponential_backoff() {
        let mut backoff = RetryBackoff::default();
        assert_eq!(backoff.delay(None), 1);
        assert_eq!(backoff.delay(None), 2);
        assert_eq!(backoff.delay(None), 4);
        backoff.reset();
        assert_eq!(backoff.delay(None), 1);
    }

    #[test]
    fn retry_after_is_honored_and_bounded() {
        let mut backoff = RetryBackoff::default();
        assert_eq!(backoff.delay(Some(17)), 17);
        assert_eq!(backoff.delay(Some(600)), 600);
        assert_eq!(backoff.delay(Some(100_000)), 86_400);
        assert_eq!(backoff.delay(Some(0)), 1);
    }

    #[test]
    fn stale_worker_cleanup_cannot_remove_replacement() {
        let workers = Mutex::new(HashMap::new());
        let old = WorkerHandle {
            generation: 1,
            cancellation: CancellationToken::new(),
            wake: Arc::new(Notify::new()),
        };
        let replacement = WorkerHandle {
            generation: 2,
            cancellation: CancellationToken::new(),
            wake: Arc::new(Notify::new()),
        };
        workers.lock().unwrap().insert("bot".into(), old);
        workers.lock().unwrap().insert("bot".into(), replacement);

        remove_worker_if_current(&workers, "bot", 1);
        assert_eq!(workers.lock().unwrap()["bot"].generation, 2);
        remove_worker_if_current(&workers, "bot", 2);
        assert!(!workers.lock().unwrap().contains_key("bot"));
    }
}
