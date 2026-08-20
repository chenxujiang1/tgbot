use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("数据库错误：{0}")]
    Database(#[from] rusqlite::Error),
    // reqwest 的原始错误可能包含完整请求 URL，而 Telegram Bot API 的 URL
    // 含有 token。保留 source 供内部错误链使用，但绝不通过 Display 暴露。
    #[error("Telegram 网络请求失败")]
    Network(#[from] reqwest::Error),
    #[error("连接 Telegram 超时。请确认设备可以直接访问 api.telegram.org；Telegram 客户端内配置的代理不会自动应用到 TeleFrame")]
    TelegramSetupTimeout,
    #[error("数据格式错误：{0}")]
    Json(#[from] serde_json::Error),
    #[error("安全凭据库错误：{0}")]
    Credential(String),
    #[error("系统安全凭据库响应超时。请确保设备已解锁且已设置屏幕锁，然后重试")]
    CredentialTimeout,
    #[error("Telegram 拒绝请求（{code}）：{description}")]
    Telegram {
        code: i64,
        description: String,
        retry_after: Option<u64>,
    },
    #[error("Bot token 格式无效")]
    InvalidToken,
    #[error("找不到 Bot：{0}")]
    BotNotFound(String),
    #[error("没有可用的 Bot token，请重新添加 Bot")]
    MissingCredential,
    #[error("文件超过 Telegram Bot API 的 50 MB 发送限制")]
    FileTooLarge,
    #[error("传输已取消")]
    TransferCancelled { uncertain: bool },
    #[error("设备存储空间不足：需要至少 {required} 字节，当前可用 {available} 字节")]
    InsufficientDiskSpace { required: u64, available: u64 },
    #[error("文件操作失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

impl Serialize for AppError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

pub type AppResult<T> = Result<T, AppError>;
