use futures_util::StreamExt;
use reqwest::{multipart, Client, StatusCode};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

use crate::{
    error::{AppError, AppResult},
    models::{MessageDraft, TelegramEnvelope, TelegramUpdate, TelegramUser, WebhookInfo},
    transfer::{ensure_available_space, TransferControl},
};

#[derive(Clone)]
pub struct TelegramClient {
    client: Client,
    base_url: String,
}

impl TelegramClient {
    pub fn new() -> AppResult<Self> {
        let mut builder = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(45))
            .user_agent("TeleFrame/0.1");
        if let Some(proxy_url) = configured_proxy_url() {
            let proxy = reqwest::Proxy::all(proxy_url)
                .map_err(|_| AppError::Other("Telegram 代理配置无效".into()))?;
            builder = builder.proxy(proxy);
        }
        let client = builder.build()?;
        let base_url = std::env::var("TELEFRAME_BOT_API_BASE")
            .unwrap_or_else(|_| "https://api.telegram.org".into())
            .trim_end_matches('/')
            .to_owned();
        Ok(Self { client, base_url })
    }

    #[cfg(test)]
    fn with_base_url(base_url: String) -> AppResult<Self> {
        Self::with_base_url_and_timeout(base_url, Duration::from_secs(5))
    }

    #[cfg(test)]
    fn with_base_url_and_timeout(base_url: String, timeout: Duration) -> AppResult<Self> {
        Ok(Self {
            client: Client::builder().no_proxy().timeout(timeout).build()?,
            base_url,
        })
    }

    fn endpoint(&self, token: &str, method: &str) -> String {
        format!("{}/bot{}/{}", self.base_url, token, method)
    }
    fn file_endpoint(&self, token: &str, path: &str) -> String {
        format!(
            "{}/file/bot{}/{}",
            self.base_url,
            token,
            path.trim_start_matches('/')
        )
    }

    async fn call<T: DeserializeOwned>(
        &self,
        token: &str,
        method: &str,
        body: &impl Serialize,
    ) -> AppResult<T> {
        let response = self
            .client
            .post(self.endpoint(token, method))
            .json(body)
            .send()
            .await?;
        let status = response.status();
        let bytes = response.bytes().await?;
        let envelope: TelegramEnvelope<T> = serde_json::from_slice(&bytes).map_err(|_| {
            AppError::Other(format!(
                "Telegram 返回了无效响应（HTTP {}）",
                status.as_u16()
            ))
        })?;
        if envelope.ok {
            envelope
                .result
                .ok_or_else(|| AppError::Other("Telegram 响应缺少 result".into()))
        } else {
            Err(AppError::Telegram {
                code: envelope.error_code.unwrap_or(status.as_u16() as i64),
                description: envelope.description.unwrap_or_else(|| "未知错误".into()),
                retry_after: envelope.parameters.and_then(|p| p.retry_after),
            })
        }
    }

    pub fn validate_token(token: &str) -> AppResult<()> {
        let Some((id, secret)) = token.split_once(':') else {
            return Err(AppError::InvalidToken);
        };
        if id.is_empty()
            || !id.bytes().all(|b| b.is_ascii_digit())
            || secret.len() < 20
            || token.chars().any(char::is_whitespace)
        {
            return Err(AppError::InvalidToken);
        }
        Ok(())
    }
    pub async fn get_me(&self, token: &str) -> AppResult<TelegramUser> {
        Self::validate_token(token)?;
        self.call(token, "getMe", &json!({})).await
    }
    pub async fn get_webhook_info(&self, token: &str) -> AppResult<WebhookInfo> {
        self.call(token, "getWebhookInfo", &json!({})).await
    }
    pub async fn delete_webhook(&self, token: &str) -> AppResult<bool> {
        self.call(
            token,
            "deleteWebhook",
            &json!({"drop_pending_updates":false}),
        )
        .await
    }
    pub async fn get_updates(
        &self,
        token: &str,
        offset: Option<i64>,
    ) -> AppResult<Vec<TelegramUpdate>> {
        self.call(token,"getUpdates",&json!({"offset":offset.map(|v|v+1),"limit":100,"timeout":30,
            "allowed_updates":["message","edited_message","channel_post","edited_channel_post","my_chat_member"]})).await
    }

    pub async fn send(
        &self,
        token: &str,
        draft: &MessageDraft,
        transfer: Option<TransferControl>,
    ) -> AppResult<Value> {
        let mut common = json!({"chat_id":draft.conversation.chat_id});
        if let Some(topic) = draft.conversation.topic_id {
            common["message_thread_id"] = json!(topic);
        }
        if let Some(reply) = draft.reply_to_message_id {
            common["reply_parameters"] =
                json!({"message_id":reply,"allow_sending_without_reply":true});
        }
        if draft.kind == "text" {
            common["text"] = json!(draft.text.as_deref().unwrap_or(""));
            return self.call(token, "sendMessage", &common).await;
        }
        let path = draft
            .file_path
            .as_deref()
            .ok_or_else(|| AppError::Other("未选择附件".into()))?;
        let metadata = tokio::fs::metadata(path).await?;
        if metadata.len() > 50 * 1024 * 1024 {
            return Err(AppError::FileTooLarge);
        }
        let name = Path::new(path)
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or("attachment")
            .to_owned();
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let file = tokio::fs::File::open(path).await?;
        if let Some(control) = transfer.as_ref() {
            control.start(metadata.len());
        }
        let stream_control = transfer.clone();
        let total = metadata.len();
        let stream = ReaderStream::new(file).map(move |result| {
            if stream_control
                .as_ref()
                .is_some_and(TransferControl::is_cancelled)
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "transfer cancelled",
                ));
            }
            if let (Ok(bytes), Some(control)) = (&result, stream_control.as_ref()) {
                control.advance(bytes.len() as u64, total);
            }
            result
        });
        let body = reqwest::Body::wrap_stream(stream);
        let part = multipart::Part::stream_with_length(body, metadata.len())
            .file_name(name)
            .mime_str(mime.as_ref())
            .map_err(|e| AppError::Other(e.to_string()))?;
        let (method, field) = match draft.kind.as_str() {
            "photo" => ("sendPhoto", "photo"),
            "voice" => ("sendVoice", "voice"),
            "video" => ("sendVideo", "video"),
            _ => ("sendDocument", "document"),
        };
        let mut form = multipart::Form::new()
            .text("chat_id", draft.conversation.chat_id.to_string())
            .part(field, part);
        if let Some(topic) = draft.conversation.topic_id {
            form = form.text("message_thread_id", topic.to_string());
        }
        if let Some(reply) = draft.reply_to_message_id {
            form = form.text(
                "reply_parameters",
                json!({"message_id":reply,"allow_sending_without_reply":true}).to_string(),
            );
        }
        if let Some(caption) = draft.text.as_deref() {
            form = form.text("caption", caption.to_owned());
        }
        self.call_multipart(token, method, form, transfer, total)
            .await
    }

    async fn call_multipart<T: DeserializeOwned>(
        &self,
        token: &str,
        method: &str,
        form: multipart::Form,
        transfer: Option<TransferControl>,
        total: u64,
    ) -> AppResult<T> {
        let operation = async {
            let response = self
                .client
                .post(self.endpoint(token, method))
                .multipart(form)
                .send()
                .await?;
            let status = response.status();
            let envelope: TelegramEnvelope<T> = response.json().await?;
            if envelope.ok {
                envelope
                    .result
                    .ok_or_else(|| AppError::Other("Telegram 响应缺少 result".into()))
            } else {
                Err(AppError::Telegram {
                    code: envelope.error_code.unwrap_or(status.as_u16() as i64),
                    description: envelope.description.unwrap_or_else(|| "未知错误".into()),
                    retry_after: envelope.parameters.and_then(|p| p.retry_after),
                })
            }
        };
        if let Some(control) = transfer {
            tokio::select! {
                biased;
                _ = control.cancellation().cancelled() => Err(AppError::TransferCancelled {
                    uncertain: total > 0 && control.transferred() >= total,
                }),
                result = operation => {
                    if control.is_cancelled() {
                        Err(AppError::TransferCancelled {
                            uncertain: total > 0 && control.transferred() >= total,
                        })
                    } else {
                        result
                    }
                }
            }
        } else {
            operation.await
        }
    }

    pub async fn download_file(
        &self,
        token: &str,
        file_id: &str,
        destination: &Path,
        transfer: TransferControl,
    ) -> AppResult<()> {
        // Expose a cancellable "preparing" state before Telegram returns file metadata
        // or the download response headers. Weak networks can otherwise look frozen.
        transfer.start(0);
        let get_file_payload = json!({"file_id":file_id});
        let get_file = self.call(token, "getFile", &get_file_payload);
        let get_file_result = tokio::select! {
            biased;
            _ = transfer.cancellation().cancelled() => {
                return Err(AppError::TransferCancelled { uncertain: false });
            }
            result = get_file => result
        };
        let info: Value = match get_file_result {
            Err(AppError::Telegram {
                code: 400,
                description,
                ..
            }) if description.to_ascii_lowercase().contains("file is too big") => {
                return Err(AppError::Other("文件超过 Telegram 20 MB 下载限制".into()));
            }
            result => result?,
        };
        let expected_size = info["file_size"].as_u64().unwrap_or(0);
        if expected_size > 20 * 1024 * 1024 {
            return Err(AppError::Other("文件超过 Telegram 20 MB 下载限制".into()));
        }
        let path = info["file_path"]
            .as_str()
            .ok_or_else(|| AppError::Other("Telegram 未返回文件路径".into()))?;
        if transfer.is_cancelled() {
            return Err(AppError::TransferCancelled { uncertain: false });
        }
        let request = self.client.get(self.file_endpoint(token, path)).send();
        let response = tokio::select! {
            biased;
            _ = transfer.cancellation().cancelled() => {
                return Err(AppError::TransferCancelled { uncertain: false });
            }
            response = request => response?
        };
        if response.status() != StatusCode::OK {
            return Err(AppError::Other(format!(
                "文件下载失败（HTTP {}）",
                response.status().as_u16()
            )));
        }
        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let total = expected_size.max(response.content_length().unwrap_or(0));
        if total > 20 * 1024 * 1024 {
            return Err(AppError::Other("文件超过 Telegram 20 MB 下载限制".into()));
        }
        ensure_available_space(destination, total)?;
        transfer.start(total);
        let file_name = destination
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("attachment");
        let temporary =
            destination.with_file_name(format!(".{}.{}.part", file_name, uuid::Uuid::new_v4()));
        let operation = async {
            let mut output = tokio::fs::File::create(&temporary).await?;
            let mut stream = response.bytes_stream();
            let mut received = 0u64;
            loop {
                let next = tokio::select! {
                    biased;
                    _ = transfer.cancellation().cancelled() => {
                        return Err(AppError::TransferCancelled { uncertain: false });
                    }
                    next = stream.next() => next
                };
                let Some(chunk) = next else { break };
                let chunk = chunk?;
                received += chunk.len() as u64;
                if received > 20 * 1024 * 1024 {
                    return Err(AppError::Other("文件超过 Telegram 20 MB 下载限制".into()));
                }
                output.write_all(&chunk).await?;
                transfer.advance(chunk.len() as u64, total);
            }
            output.flush().await?;
            output.sync_all().await?;
            drop(output);
            if expected_size > 0 && received != expected_size {
                return Err(AppError::Other("Telegram 文件下载不完整".into()));
            }
            tokio::fs::rename(&temporary, destination).await?;
            Ok(())
        }
        .await;
        if operation.is_err() {
            let _ = tokio::fs::remove_file(&temporary).await;
        }
        operation
    }
}

fn configured_proxy_url() -> Option<String> {
    std::env::var("TELEFRAME_HTTP_PROXY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            option_env!("TELEFRAME_HTTP_PROXY")
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
        })
}

pub fn classify_status(error: &AppError) -> (&'static str, String, Option<u64>) {
    match error {
        AppError::Telegram {
            code: 401,
            description,
            ..
        } => ("unauthorized", description.clone(), None),
        AppError::Telegram {
            code: 403,
            description,
            ..
        } => ("forbidden", description.clone(), None),
        AppError::Telegram {
            code: 409,
            description,
            ..
        } => ("polling_conflict", description.clone(), None),
        AppError::Telegram {
            code: 429,
            description,
            retry_after,
        } => ("offline", description.clone(), *retry_after),
        AppError::Network(e) => (
            "offline",
            if e.is_timeout() {
                "连接 Telegram 超时".into()
            } else {
                "无法连接 Telegram".into()
            },
            None,
        ),
        _ => ("offline", error.to_string(), None),
    }
}

pub fn classify_error_kind(error: &AppError) -> &'static str {
    match error {
        AppError::Telegram { code: 401, .. } => "unauthorized",
        AppError::Telegram { code: 403, .. } => "forbidden",
        AppError::Telegram { code: 409, .. } => "polling_conflict",
        AppError::Telegram { code: 429, .. } => "rate_limited",
        AppError::Telegram { code, .. } if *code >= 500 => "telegram_server",
        AppError::Telegram { .. } => "telegram_api",
        AppError::Network(error) if error.is_timeout() => "timeout",
        AppError::Network(_) => "network",
        AppError::MissingCredential => "missing_credential",
        _ => "internal",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::Arc,
        thread,
        time::Duration as StdDuration,
    };
    use tokio_util::sync::CancellationToken;

    fn mock_json_response(
        status: &'static str,
        body: String,
        delay: StdDuration,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(StdDuration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 512];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        request.extend_from_slice(&chunk[..n]);
                        if request.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            thread::sleep(delay);
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.flush();
        });
        (format!("http://{address}"), server)
    }

    #[test]
    fn token_shape_is_checked() {
        assert!(TelegramClient::validate_token("123456:abcdefghijklmnopqrstuvwxyz").is_ok());
        assert!(TelegramClient::validate_token("not-a-token").is_err());
    }

    #[tokio::test]
    async fn polling_preserves_out_of_order_batches() {
        let body = r#"{"ok":true,"result":[{"update_id":3},{"update_id":1},{"update_id":2}]}"#;
        let (base_url, server) = mock_json_response("200 OK", body.into(), StdDuration::ZERO);
        let client = TelegramClient::with_base_url(base_url).unwrap();
        let updates = client
            .get_updates("123456:abcdefghijklmnopqrstuvwxyz", Some(10))
            .await
            .unwrap();
        assert_eq!(
            updates
                .into_iter()
                .map(|update| update.update_id)
                .collect::<Vec<_>>(),
            vec![3, 1, 2]
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn polling_classifies_telegram_failures_and_retry_after() {
        for (code, expected_status, expected_kind, retry_after) in [
            (401, "unauthorized", "unauthorized", None),
            (403, "forbidden", "forbidden", None),
            (409, "polling_conflict", "polling_conflict", None),
            (429, "offline", "rate_limited", Some(13)),
            (500, "offline", "telegram_server", None),
        ] {
            let parameters = retry_after
                .map(|delay| format!(r#", "parameters":{{"retry_after":{delay}}}"#))
                .unwrap_or_default();
            let body = format!(
                r#"{{"ok":false,"error_code":{code},"description":"mock failure"{parameters}}}"#
            );
            let status_line = if code >= 500 {
                "500 Internal Server Error"
            } else {
                "400 Bad Request"
            };
            let (base_url, server) = mock_json_response(status_line, body, StdDuration::ZERO);
            let client = TelegramClient::with_base_url(base_url).unwrap();
            let error = client
                .get_updates("123456:abcdefghijklmnopqrstuvwxyz", None)
                .await
                .unwrap_err();
            let (status, _, observed_retry_after) = classify_status(&error);
            assert_eq!(status, expected_status);
            assert_eq!(classify_error_kind(&error), expected_kind);
            assert_eq!(observed_retry_after, retry_after);
            server.join().unwrap();
        }
    }

    #[tokio::test]
    async fn polling_classifies_timeout_without_exposing_request_url() {
        let body = r#"{"ok":true,"result":[]}"#.to_owned();
        let (base_url, server) = mock_json_response("200 OK", body, StdDuration::from_millis(250));
        let client =
            TelegramClient::with_base_url_and_timeout(base_url, Duration::from_millis(50)).unwrap();
        let error = client
            .get_updates("123456:abcdefghijklmnopqrstuvwxyz", None)
            .await
            .unwrap_err();
        assert_eq!(classify_error_kind(&error), "timeout");
        assert!(!error
            .to_string()
            .contains("123456:abcdefghijklmnopqrstuvwxyz"));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn polling_classifies_dns_or_connection_failure_as_network() {
        let client = TelegramClient::with_base_url_and_timeout(
            "http://teleframe.invalid".into(),
            Duration::from_millis(500),
        )
        .unwrap();
        let error = client
            .get_updates("123456:abcdefghijklmnopqrstuvwxyz", None)
            .await
            .unwrap_err();
        assert!(matches!(classify_error_kind(&error), "network" | "timeout"));
        assert!(!error
            .to_string()
            .contains("123456:abcdefghijklmnopqrstuvwxyz"));
    }

    #[tokio::test]
    async fn cancelled_upload_stops_before_request_completion() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), vec![7u8; 512 * 1024]).unwrap();
        let cancellation = tokio_util::sync::CancellationToken::new();
        cancellation.cancel();
        let control = TransferControl::new(cancellation, |_, _| {});
        let client = TelegramClient::with_base_url("http://127.0.0.1:9".into()).unwrap();
        let draft = MessageDraft {
            conversation: crate::models::ConversationKey {
                bot_id: "bot".into(),
                chat_id: 1,
                topic_id: None,
            },
            kind: "document".into(),
            text: None,
            file_path: Some(file.path().to_string_lossy().into_owned()),
            reply_to_message_id: None,
        };

        let result = client
            .send("123456:abcdefghijklmnopqrstuvwxyz", &draft, Some(control))
            .await;

        assert!(matches!(
            result,
            Err(AppError::TransferCancelled { uncertain: false })
        ));
    }

    #[tokio::test]
    async fn get_me_uses_the_configured_api_base() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(StdDuration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 512];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        request.extend_from_slice(&chunk[..n]);
                        if request.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let body = r#"{"ok":true,"result":{"id":42,"is_bot":true,"first_name":"Desk","username":"desk_bot"}}"#;
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
            stream.flush().unwrap();
        });
        let client = TelegramClient::with_base_url(format!("http://{}", address)).unwrap();
        let user = client
            .get_me("123456:abcdefghijklmnopqrstuvwxyz")
            .await
            .unwrap();
        assert_eq!(user.id, 42);
        assert_eq!(user.username.as_deref(), Some("desk_bot"));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn download_reports_completion_and_renames_the_partial_file() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let payload = vec![9u8; 384 * 1024];
        let served_payload = payload.clone();
        let server = thread::spawn(move || {
            for response_index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(StdDuration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 512];
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            request.extend_from_slice(&chunk[..n]);
                            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                if response_index == 0 {
                    let body = format!(
                        r#"{{"ok":true,"result":{{"file_size":{},"file_path":"docs/test.bin"}}}}"#,
                        served_payload.len()
                    );
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
                } else {
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", served_payload.len()).unwrap();
                    stream.write_all(&served_payload).unwrap();
                }
                stream.flush().unwrap();
            }
        });
        let client = TelegramClient::with_base_url(format!("http://{}", address)).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("download.bin");
        let progress = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = progress.clone();
        let control = TransferControl::new(CancellationToken::new(), move |done, total| {
            observed.lock().unwrap().push((done, total));
        });

        client
            .download_file(
                "123456:abcdefghijklmnopqrstuvwxyz",
                "remote-file",
                &destination,
                control,
            )
            .await
            .unwrap();

        assert_eq!(std::fs::read(&destination).unwrap(), payload);
        assert_eq!(
            progress.lock().unwrap().last().copied(),
            Some((payload.len() as u64, payload.len() as u64))
        );
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
        server.join().unwrap();
    }

    #[tokio::test]
    async fn download_normalizes_telegram_file_too_big_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(StdDuration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 512];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        request.extend_from_slice(&chunk[..n]);
                        if request.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let body =
                r#"{"ok":false,"error_code":400,"description":"Bad Request: file is too big"}"#;
            write!(stream, "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            stream.flush().unwrap();
        });
        let client = TelegramClient::with_base_url(format!("http://{}", address)).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let control = TransferControl::new(CancellationToken::new(), |_, _| {});

        let error = client
            .download_file(
                "123456:abcdefghijklmnopqrstuvwxyz",
                "oversized-file",
                &directory.path().join("download.bin"),
                control,
            )
            .await
            .unwrap_err();

        assert_eq!(error.to_string(), "文件超过 Telegram 20 MB 下载限制");
        server.join().unwrap();
    }

    #[tokio::test]
    async fn download_can_be_cancelled_while_preparing_metadata() {
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let progress = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = progress.clone();
        let control = TransferControl::new(cancellation, move |done, total| {
            observed.lock().unwrap().push((done, total));
        });
        let client = TelegramClient::with_base_url("http://127.0.0.1:9".into()).unwrap();
        let directory = tempfile::tempdir().unwrap();

        let result = client
            .download_file(
                "123456:abcdefghijklmnopqrstuvwxyz",
                "remote-file",
                &directory.path().join("download.bin"),
                control,
            )
            .await;

        assert!(matches!(
            result,
            Err(AppError::TransferCancelled { uncertain: false })
        ));
        assert_eq!(*progress.lock().unwrap(), vec![(0, 0)]);
    }
}
