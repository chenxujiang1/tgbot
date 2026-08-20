use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotInfo {
    pub id: String,
    pub telegram_bot_id: i64,
    pub username: String,
    pub display_name: String,
    pub enabled: bool,
    pub status: String,
    pub status_message: Option<String>,
    pub last_connected_at: Option<i64>,
    pub last_error_at: Option<i64>,
    pub last_error_kind: Option<String>,
    pub next_retry_at: Option<i64>,
    pub webhook_url: Option<String>,
    pub unread_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationKey {
    pub bot_id: String,
    pub chat_id: i64,
    pub topic_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub bot_id: String,
    pub chat_id: i64,
    pub topic_id: Option<i64>,
    pub chat_type: String,
    pub title: String,
    pub username: Option<String>,
    pub last_message_preview: Option<String>,
    pub last_message_at: Option<i64>,
    pub unread_count: i64,
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnreadCountChanged {
    pub bot_id: String,
    pub conversation_id: String,
    pub conversation_unread_count: i64,
    pub bot_unread_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationRoute {
    pub bot_id: String,
    pub conversation_id: String,
}

pub fn notification_id(conversation_id: &str) -> i32 {
    let hash = conversation_id
        .bytes()
        .fold(2_166_136_261u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
        });
    (hash & 0x7fff_ffff).max(1) as i32
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageStats {
    pub database_bytes: u64,
    pub media_bytes: u64,
    pub thumbnail_bytes: u64,
    pub backup_bytes: u64,
    pub outbox_bytes: u64,
    pub cache_limit_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: String,
    pub kind: String,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
    pub file_size: Option<i64>,
    pub local_path: Option<String>,
    pub download_state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub conversation_id: String,
    pub telegram_message_id: Option<i64>,
    pub direction: String,
    pub sender_name: Option<String>,
    pub kind: String,
    pub text: Option<String>,
    pub sent_at: i64,
    pub edited_at: Option<i64>,
    pub reply_to_message_id: Option<i64>,
    pub delivery_state: String,
    pub error_message: Option<String>,
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageDraft {
    pub conversation: ConversationKey,
    pub kind: String,
    pub text: Option<String>,
    pub file_path: Option<String>,
    pub reply_to_message_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferProgress {
    pub transfer_id: String,
    pub direction: String,
    pub message_id: Option<String>,
    pub attachment_id: Option<String>,
    pub transferred_bytes: u64,
    pub total_bytes: u64,
    pub state: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TelegramEnvelope<T> {
    pub ok: bool,
    pub result: Option<T>,
    pub error_code: Option<i64>,
    pub description: Option<String>,
    pub parameters: Option<TelegramResponseParameters>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TelegramResponseParameters {
    pub retry_after: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TelegramUser {
    pub id: i64,
    #[serde(default)]
    pub first_name: String,
    #[serde(default)]
    pub last_name: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WebhookInfo {
    #[serde(default)]
    pub url: String,
    #[serde(default, rename = "pending_update_count")]
    pub _pending_update_count: i64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TelegramUpdate {
    pub update_id: i64,
    pub message: Option<serde_json::Value>,
    pub edited_message: Option<serde_json::Value>,
    pub channel_post: Option<serde_json::Value>,
    pub edited_channel_post: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PollOutcome {
    pub message: ChatMessage,
    pub conversation: Conversation,
}
