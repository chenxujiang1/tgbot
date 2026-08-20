use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    models::{
        Attachment, BotInfo, ChatMessage, Conversation, ConversationKey, Page, PollOutcome,
        TelegramUpdate, UnreadCountChanged,
    },
};

#[derive(Clone)]
pub struct Database(Arc<Mutex<Connection>>);

impl Database {
    pub fn open(path: &Path) -> AppResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path)?;
        migrate_database(&mut conn, path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        Ok(Self(Arc::new(Mutex::new(conn))))
    }

    fn conn(&self) -> AppResult<std::sync::MutexGuard<'_, Connection>> {
        self.0
            .lock()
            .map_err(|_| AppError::Other("数据库锁已损坏".into()))
    }

    #[cfg(any(target_os = "android", test))]
    pub fn notification_route(
        &self,
        id: i32,
    ) -> AppResult<Option<crate::models::NotificationRoute>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare("SELECT bot_id, id FROM conversations")?;
        let mut rows = stmt.query([])?;
        let mut matched = None;
        while let Some(row) = rows.next()? {
            let bot_id: String = row.get(0)?;
            let conversation_id: String = row.get(1)?;
            if crate::models::notification_id(&conversation_id) != id {
                continue;
            }
            // Stable 31-bit notification IDs can theoretically collide. Refuse an
            // ambiguous route instead of opening the wrong customer's conversation.
            if matched.is_some() {
                return Ok(None);
            }
            matched = Some(crate::models::NotificationRoute {
                bot_id,
                conversation_id,
            });
        }
        Ok(matched)
    }

    pub fn add_bot(&self, bot: &BotInfo) -> AppResult<()> {
        self.conn()?.execute(
            "INSERT INTO bots (id, telegram_bot_id, username, display_name, enabled, status, status_message, webhook_url)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(telegram_bot_id) DO UPDATE SET username=excluded.username, display_name=excluded.display_name,
               status=excluded.status, status_message=excluded.status_message, webhook_url=excluded.webhook_url",
            params![bot.id, bot.telegram_bot_id, bot.username, bot.display_name, bot.enabled, bot.status, bot.status_message, bot.webhook_url],
        )?;
        Ok(())
    }

    pub fn list_bots(&self) -> AppResult<Vec<BotInfo>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT b.id,b.telegram_bot_id,b.username,b.display_name,b.enabled,b.status,b.status_message,
                    b.last_connected_at,b.last_error_at,b.last_error_kind,b.next_retry_at,b.webhook_url,
                    COALESCE((SELECT SUM((SELECT COUNT(*) FROM messages m
                                          WHERE m.conversation_id=c.id AND m.direction='incoming'
                                            AND m.rowid>c.last_read_message_rowid))
                              FROM conversations c WHERE c.bot_id=b.id),0)
             FROM bots b ORDER BY b.created_at")?;
        let bots = stmt
            .query_map([], |r| {
                Ok(BotInfo {
                    id: r.get(0)?,
                    telegram_bot_id: r.get(1)?,
                    username: r.get(2)?,
                    display_name: r.get(3)?,
                    enabled: r.get(4)?,
                    status: r.get(5)?,
                    status_message: r.get(6)?,
                    last_connected_at: r.get(7)?,
                    last_error_at: r.get(8)?,
                    last_error_kind: r.get(9)?,
                    next_retry_at: r.get(10)?,
                    webhook_url: r.get(11)?,
                    unread_count: r.get(12)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(bots)
    }

    pub fn get_bot(&self, bot_id: &str) -> AppResult<BotInfo> {
        self.list_bots()?
            .into_iter()
            .find(|b| b.id == bot_id)
            .ok_or_else(|| AppError::BotNotFound(bot_id.into()))
    }

    pub fn set_bot_enabled(&self, bot_id: &str, enabled: bool) -> AppResult<()> {
        let changed = self.conn()?.execute(
            "UPDATE bots SET enabled=?2 WHERE id=?1",
            params![bot_id, enabled],
        )?;
        if changed == 0 {
            return Err(AppError::BotNotFound(bot_id.into()));
        }
        Ok(())
    }

    pub fn set_bot_status(
        &self,
        bot_id: &str,
        status: &str,
        message: Option<&str>,
    ) -> AppResult<()> {
        self.conn()?.execute(
            "UPDATE bots SET status=?2,status_message=?3,next_retry_at=NULL WHERE id=?1",
            params![bot_id, status, message],
        )?;
        Ok(())
    }

    pub fn record_bot_connected(&self, bot_id: &str) -> AppResult<()> {
        self.conn()?.execute(
            "UPDATE bots
             SET status='online',status_message=NULL,last_connected_at=unixepoch(),next_retry_at=NULL
             WHERE id=?1",
            [bot_id],
        )?;
        Ok(())
    }

    pub fn record_bot_error(
        &self,
        bot_id: &str,
        status: &str,
        message: &str,
        error_kind: &str,
        retry_after_seconds: Option<u64>,
    ) -> AppResult<()> {
        let next_retry_at = retry_after_seconds.map(|delay| {
            chrono::Utc::now()
                .timestamp()
                .saturating_add(i64::try_from(delay).unwrap_or(i64::MAX))
        });
        self.conn()?.execute(
            "UPDATE bots
             SET status=?2,status_message=?3,last_error_at=unixepoch(),last_error_kind=?4,next_retry_at=?5
             WHERE id=?1",
            params![bot_id, status, message, error_kind, next_retry_at],
        )?;
        Ok(())
    }

    pub fn set_webhook(&self, bot_id: &str, url: Option<&str>) -> AppResult<()> {
        self.conn()?.execute(
            "UPDATE bots SET webhook_url=?2 WHERE id=?1",
            params![bot_id, url],
        )?;
        Ok(())
    }

    pub fn last_update_id(&self, bot_id: &str) -> AppResult<Option<i64>> {
        Ok(self
            .conn()?
            .query_row(
                "SELECT last_update_id FROM bots WHERE id=?1",
                [bot_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten())
    }

    pub fn remove_bot(&self, bot_id: &str, delete_data: bool) -> AppResult<()> {
        let conn = self.conn()?;
        if delete_data {
            conn.execute("DELETE FROM bots WHERE id=?1", [bot_id])?;
        } else {
            conn.execute(
                "UPDATE bots SET enabled=0,status='stopped' WHERE id=?1",
                [bot_id],
            )?;
        }
        Ok(())
    }

    pub fn list_conversations(
        &self,
        bot_id: &str,
        filter: &str,
        cursor: Option<&str>,
    ) -> AppResult<Page<Conversation>> {
        let cursor = decode_cursor::<ConversationCursor>(cursor)?;
        let chat_filter = match filter {
            "private" => Some("private"),
            "group" => Some("group"),
            "channel" => Some("channel"),
            _ => None,
        };
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id,bot_id,chat_id,topic_id,chat_type,title,username,last_message_preview,last_message_at,
                    (SELECT COUNT(*) FROM messages m WHERE m.conversation_id=conversations.id
                     AND m.direction='incoming' AND m.rowid>conversations.last_read_message_rowid),pinned
             FROM conversations WHERE bot_id=?1
             AND (?2 IS NULL OR chat_type=?2 OR (?2='group' AND chat_type='supergroup'))
             AND (?3=0 OR pinned<?4 OR
                  (pinned=?4 AND COALESCE(last_message_at,0)<?5) OR
                  (pinned=?4 AND COALESCE(last_message_at,0)=?5 AND id<?6))
             ORDER BY pinned DESC,COALESCE(last_message_at,0) DESC,id DESC LIMIT 101")?;
        let has_cursor = i64::from(cursor.is_some());
        let cursor_pinned = cursor.as_ref().is_some_and(|value| value.pinned);
        let cursor_time = cursor
            .as_ref()
            .map(|value| value.last_message_at)
            .unwrap_or(i64::MAX);
        let cursor_id = cursor.as_ref().map(|value| value.id.as_str()).unwrap_or("");
        let mut items = stmt
            .query_map(
                params![
                    bot_id,
                    chat_filter,
                    has_cursor,
                    cursor_pinned,
                    cursor_time,
                    cursor_id
                ],
                conversation_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let next_cursor = if items.len() > 100 {
            items.pop();
            items
                .last()
                .map(|conversation| {
                    encode_cursor(&ConversationCursor {
                        version: 1,
                        pinned: conversation.pinned,
                        last_message_at: conversation.last_message_at.unwrap_or(0),
                        id: conversation.id.clone(),
                    })
                })
                .transpose()?
        } else {
            None
        };
        Ok(Page { items, next_cursor })
    }

    pub fn list_messages(
        &self,
        key: &ConversationKey,
        cursor: Option<&str>,
    ) -> AppResult<Page<ChatMessage>> {
        let conversation_id = conversation_id(&key.bot_id, key.chat_id, key.topic_id);
        let cursor = decode_cursor::<MessageCursor>(cursor)?;
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id,conversation_id,telegram_message_id,direction,sender_name,kind,text,sent_at,edited_at,
                    reply_to_message_id,delivery_state,error_message,rowid
             FROM messages WHERE conversation_id=?1
             AND (?2=0 OR sent_at<?3 OR (sent_at=?3 AND rowid<?4))
             ORDER BY sent_at DESC,rowid DESC LIMIT 101")?;
        let has_cursor = i64::from(cursor.is_some());
        let cursor_time = cursor
            .as_ref()
            .map(|value| value.sent_at)
            .unwrap_or(i64::MAX);
        let cursor_rowid = cursor.as_ref().map(|value| value.rowid).unwrap_or(i64::MAX);
        let mut rows = stmt
            .query_map(
                params![conversation_id, has_cursor, cursor_time, cursor_rowid],
                |row| Ok((message_row(row)?, row.get::<_, i64>(12)?)),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let next_cursor = if rows.len() > 100 {
            rows.pop();
            rows.last()
                .map(|(message, rowid)| {
                    encode_cursor(&MessageCursor {
                        version: 1,
                        sent_at: message.sent_at,
                        rowid: *rowid,
                    })
                })
                .transpose()?
        } else {
            None
        };
        let mut items = Vec::new();
        for (mut message, _) in rows {
            message.attachments = attachments_for(&conn, &message.id)?;
            items.push(message);
        }
        Ok(Page { items, next_cursor })
    }

    pub fn mark_read(
        &self,
        key: &ConversationKey,
        through_message_id: &str,
    ) -> AppResult<UnreadCountChanged> {
        let conversation_id = conversation_id(&key.bot_id, key.chat_id, key.topic_id);
        {
            let mut conn = self.conn()?;
            let tx = conn.transaction()?;
            let target_rowid = tx
                .query_row(
                    "SELECT rowid FROM messages
                     WHERE id=?1 AND conversation_id=?2 AND direction='incoming'",
                    params![through_message_id, conversation_id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
                .ok_or_else(|| AppError::Other("找不到要标记为已读的消息".into()))?;
            tx.execute(
                "UPDATE conversations
                 SET last_read_message_rowid=MAX(last_read_message_rowid,?2),read_at=unixepoch(),
                     unread_count=(SELECT COUNT(*) FROM messages m
                                   WHERE m.conversation_id=?1 AND m.direction='incoming' AND m.rowid>?2)
                 WHERE id=?1 AND bot_id=?3",
                params![conversation_id, target_rowid, key.bot_id],
            )?;
            tx.commit()?;
        }
        self.unread_counts(&key.bot_id, &conversation_id)
    }

    pub fn unread_counts(
        &self,
        bot_id: &str,
        conversation_id: &str,
    ) -> AppResult<UnreadCountChanged> {
        let conn = self.conn()?;
        let conversation_unread_count = conn
            .query_row(
                "SELECT COUNT(*) FROM messages m JOIN conversations c ON c.id=m.conversation_id
                 WHERE c.id=?1 AND c.bot_id=?2 AND m.direction='incoming'
                   AND m.rowid>c.last_read_message_rowid",
                params![conversation_id, bot_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let bot_unread_count = conn.query_row(
            "SELECT COUNT(*) FROM messages m JOIN conversations c ON c.id=m.conversation_id
             WHERE c.bot_id=?1 AND m.direction='incoming' AND m.rowid>c.last_read_message_rowid",
            [bot_id],
            |r| r.get(0),
        )?;
        Ok(UnreadCountChanged {
            bot_id: bot_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            conversation_unread_count,
            bot_unread_count,
        })
    }

    pub fn search_messages(
        &self,
        bot_id: &str,
        query: &str,
        cursor: Option<&str>,
    ) -> AppResult<Page<ChatMessage>> {
        let cursor = decode_cursor::<SearchCursor>(cursor)?;
        let safe = format!("\"{}\"", query.replace('"', "\"\""));
        let safe_like = query
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let conn = self.conn()?;
        let use_like = query.chars().count() < 3;
        let sql = if use_like {
            "SELECT m.id,m.conversation_id,m.telegram_message_id,m.direction,m.sender_name,m.kind,m.text,m.sent_at,m.edited_at,
                    m.reply_to_message_id,m.delivery_state,m.error_message,0.0,m.rowid
             FROM message_search s JOIN messages m ON m.id=s.message_id
             WHERE s.bot_id=?1 AND s.content LIKE '%'||?2||'%' ESCAPE '\\'
             AND (?3=0 OR m.sent_at<?5 OR (m.sent_at=?5 AND m.rowid<?6))
             ORDER BY m.sent_at DESC,m.rowid DESC LIMIT 101"
        } else {
            "SELECT m.id,m.conversation_id,m.telegram_message_id,m.direction,m.sender_name,m.kind,m.text,m.sent_at,m.edited_at,
                    m.reply_to_message_id,m.delivery_state,m.error_message,bm25(message_search),m.rowid
             FROM message_search s JOIN messages m ON m.id=s.message_id
             WHERE s.bot_id=?1 AND message_search MATCH ?2
             AND (?3=0 OR bm25(message_search)>?4 OR
                  (bm25(message_search)=?4 AND m.sent_at<?5) OR
                  (bm25(message_search)=?4 AND m.sent_at=?5 AND m.rowid<?6))
             ORDER BY bm25(message_search),m.sent_at DESC,m.rowid DESC LIMIT 101"
        };
        let mut stmt = conn.prepare(sql)?;
        let has_cursor = i64::from(cursor.is_some());
        let cursor_rank = cursor.as_ref().map(|value| value.rank).unwrap_or(0.0);
        let cursor_time = cursor
            .as_ref()
            .map(|value| value.sent_at)
            .unwrap_or(i64::MAX);
        let cursor_rowid = cursor.as_ref().map(|value| value.rowid).unwrap_or(i64::MAX);
        let mut rows = stmt
            .query_map(
                params![
                    bot_id,
                    if use_like { &safe_like } else { &safe },
                    has_cursor,
                    cursor_rank,
                    cursor_time,
                    cursor_rowid
                ],
                |row| {
                    Ok((
                        message_row(row)?,
                        row.get::<_, f64>(12)?,
                        row.get::<_, i64>(13)?,
                    ))
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let next_cursor = if rows.len() > 100 {
            rows.pop();
            rows.last()
                .map(|(message, rank, rowid)| {
                    encode_cursor(&SearchCursor {
                        version: 1,
                        rank: *rank,
                        sent_at: message.sent_at,
                        rowid: *rowid,
                    })
                })
                .transpose()?
        } else {
            None
        };
        let mut items = Vec::new();
        for (mut m, _, _) in rows {
            m.attachments = attachments_for(&conn, &m.id)?;
            items.push(m);
        }
        Ok(Page { items, next_cursor })
    }

    pub fn ingest_update(
        &self,
        bot_id: &str,
        update: &TelegramUpdate,
        raw: &str,
    ) -> AppResult<Option<PollOutcome>> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO updates(bot_id,update_id,raw_json) VALUES(?1,?2,?3)",
            params![bot_id, update.update_id, raw],
        )?;
        if inserted == 0 {
            tx.execute(
                "UPDATE bots SET last_update_id=MAX(COALESCE(last_update_id,0),?2) WHERE id=?1",
                params![bot_id, update.update_id],
            )?;
            tx.commit()?;
            return Ok(None);
        }
        let (value, edited) = if let Some(v) = &update.message {
            (Some(v), false)
        } else if let Some(v) = &update.edited_message {
            (Some(v), true)
        } else if let Some(v) = &update.channel_post {
            (Some(v), false)
        } else if let Some(v) = &update.edited_channel_post {
            (Some(v), true)
        } else {
            (None, false)
        };
        let outcome = if let Some(v) = value {
            Some(ingest_message(&tx, bot_id, v, edited, raw)?)
        } else {
            None
        };
        tx.execute(
            "UPDATE bots SET last_update_id=MAX(COALESCE(last_update_id,0),?2) WHERE id=?1",
            params![bot_id, update.update_id],
        )?;
        tx.commit()?;
        Ok(outcome)
    }

    pub fn create_outgoing(&self, draft: &crate::models::MessageDraft) -> AppResult<ChatMessage> {
        let key = &draft.conversation;
        let kind = &draft.kind;
        let text = draft.text.as_deref();
        let reply = draft.reply_to_message_id;
        let id = Uuid::new_v4().to_string();
        let conversation_id = conversation_id(&key.bot_id, key.chat_id, key.topic_id);
        let now = chrono::Utc::now().timestamp();
        let conn = self.conn()?;
        conn.execute("INSERT INTO messages(id,bot_id,conversation_id,chat_id,topic_id,direction,kind,text,sent_at,reply_to_message_id,delivery_state)
                      VALUES(?1,?2,?3,?4,?5,'outgoing',?6,?7,?8,?9,'pending')",params![id,key.bot_id,conversation_id,key.chat_id,key.topic_id,kind,text,now,reply])?;
        let draft_json = serde_json::to_string(draft)?;
        conn.execute("INSERT INTO outbox(id,bot_id,conversation_id,draft_json,state,created_at) VALUES(?1,?2,?3,?4,'pending',?5)",params![id,key.bot_id,conversation_id,draft_json,now])?;
        let preview = text
            .map(str::to_owned)
            .unwrap_or_else(|| format!("[{}]", kind));
        conn.execute(
            "UPDATE conversations SET last_message_preview=?2,last_message_at=?3 WHERE id=?1",
            params![conversation_id, preview, now],
        )?;
        Ok(ChatMessage {
            id,
            conversation_id,
            telegram_message_id: None,
            direction: "outgoing".into(),
            sender_name: None,
            kind: kind.into(),
            text: text.map(str::to_owned),
            sent_at: now,
            edited_at: None,
            reply_to_message_id: reply,
            delivery_state: "pending".into(),
            error_message: None,
            attachments: vec![],
        })
    }

    pub fn add_outgoing_attachment(
        &self,
        message_id: &str,
        kind: &str,
        path: &str,
    ) -> AppResult<Attachment> {
        let id = Uuid::new_v4().to_string();
        let p = Path::new(path);
        let metadata = std::fs::metadata(p)?;
        let name = p.file_name().and_then(|v| v.to_str()).map(str::to_owned);
        let mime = mime_guess::from_path(p).first().map(|m| m.to_string());
        self.conn()?.execute("INSERT INTO attachments(id,message_id,kind,file_name,mime_type,file_size,local_path,download_state) VALUES(?1,?2,?3,?4,?5,?6,?7,'ready')",params![id,message_id,kind,name,mime,metadata.len() as i64,path])?;
        Ok(Attachment {
            id,
            kind: kind.into(),
            file_name: name,
            mime_type: mime,
            file_size: Some(metadata.len() as i64),
            local_path: Some(path.into()),
            download_state: "ready".into(),
        })
    }

    pub fn prepare_retry(
        &self,
        local_id: &str,
        confirm_uncertain: bool,
    ) -> AppResult<crate::models::MessageDraft> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let (raw, state): (String, String) = tx
            .query_row(
                "SELECT draft_json,state FROM outbox WHERE id=?1",
                [local_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| AppError::Other("找不到待发送消息".into()))?;
        match state.as_str() {
            "failed" => {}
            "uncertain" if confirm_uncertain => {}
            "uncertain" => {
                return Err(AppError::Other(
                    "发送结果不确定，必须明确确认后才能重发".into(),
                ));
            }
            "pending" => return Err(AppError::Other("消息正在发送或排队中".into())),
            "sent" => return Err(AppError::Other("已发送消息不能重试".into())),
            _ => return Err(AppError::Other("消息当前状态不允许重试".into())),
        }
        tx.execute(
            "UPDATE outbox SET state='pending',error_message=NULL,retry_count=retry_count+1 WHERE id=?1",
            [local_id],
        )?;
        tx.execute(
            "UPDATE messages SET delivery_state='pending',error_message=NULL WHERE id=?1",
            [local_id],
        )?;
        tx.commit()?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn complete_outgoing(
        &self,
        local_id: &str,
        telegram_message_id: Option<i64>,
        sent_at: Option<i64>,
        state: &str,
        error: Option<&str>,
    ) -> AppResult<ChatMessage> {
        let conn = self.conn()?;
        conn.execute("UPDATE messages SET telegram_message_id=COALESCE(?2,telegram_message_id),sent_at=COALESCE(?3,sent_at),delivery_state=?4,error_message=?5 WHERE id=?1",params![local_id,telegram_message_id,sent_at,state,error])?;
        conn.execute(
            "UPDATE outbox SET state=?2,error_message=?3 WHERE id=?1",
            params![local_id, state, error],
        )?;
        let mut message=conn.query_row("SELECT id,conversation_id,telegram_message_id,direction,sender_name,kind,text,sent_at,edited_at,reply_to_message_id,delivery_state,error_message FROM messages WHERE id=?1",[local_id],message_row)?;
        message.attachments = attachments_for(&conn, local_id)?;
        Ok(message)
    }

    pub fn attachment(&self, id: &str) -> AppResult<Attachment> {
        self.conn()?.query_row("SELECT id,kind,file_name,mime_type,file_size,local_path,download_state FROM attachments WHERE id=?1",[id],attachment_row).optional()?.ok_or_else(||AppError::Other("找不到附件".into()))
    }

    pub fn attachment_remote(
        &self,
        id: &str,
    ) -> AppResult<(String, String, String, Option<String>)> {
        self.conn()?.query_row(
            "SELECT m.bot_id,a.telegram_file_id,a.kind,a.file_name FROM attachments a JOIN messages m ON m.id=a.message_id WHERE a.id=?1",
            [id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))
            .optional()?.ok_or_else(||AppError::Other("附件没有可下载的 Telegram 文件".into()))
    }

    pub fn set_attachment_local(&self, id: &str, path: &str, state: &str) -> AppResult<()> {
        self.conn()?.execute(
            "UPDATE attachments SET local_path=?2,download_state=?3 WHERE id=?1",
            params![id, path, state],
        )?;
        Ok(())
    }

    pub fn set_attachment_state(&self, id: &str, state: &str) -> AppResult<()> {
        self.conn()?.execute(
            "UPDATE attachments SET download_state=?2 WHERE id=?1",
            params![id, state],
        )?;
        Ok(())
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub fn checkpoint(&self) -> AppResult<()> {
        self.conn()?
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    pub fn media_cache_limit(&self) -> AppResult<u64> {
        let value: String = self.conn()?.query_row(
            "SELECT value FROM app_settings WHERE key='media_cache_limit_bytes'",
            [],
            |row| row.get(0),
        )?;
        value
            .parse::<u64>()
            .map_err(|_| AppError::Other("媒体缓存上限配置无效".into()))
    }

    pub fn set_media_cache_limit(&self, bytes: u64) -> AppResult<()> {
        const MINIMUM: u64 = 64 * 1024 * 1024;
        const MAXIMUM: u64 = 20 * 1024 * 1024 * 1024;
        if !(MINIMUM..=MAXIMUM).contains(&bytes) {
            return Err(AppError::Other(
                "媒体缓存上限必须在 64 MB 到 20 GB 之间".into(),
            ));
        }
        self.conn()?.execute(
            "INSERT INTO app_settings(key,value) VALUES('media_cache_limit_bytes',?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [bytes.to_string()],
        )?;
        Ok(())
    }

    pub fn storage_size(&self) -> AppResult<u64> {
        let conn = self.conn()?;
        let page_count: u64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
        let page_size: u64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0))?;
        Ok(page_count.saturating_mul(page_size))
    }

    pub fn export_to(&self, path: &Path) -> AppResult<()> {
        let source = self.conn()?;
        let mut destination = Connection::open(path)?;
        let backup = rusqlite::backup::Backup::new(&source, &mut destination)?;
        backup.run_to_completion(8, std::time::Duration::from_millis(20), None)?;
        Ok(())
    }

    pub fn import_from(&self, path: &Path, mode: &str) -> AppResult<()> {
        if !matches!(mode, "merge" | "replace") {
            return Err(AppError::Other("不支持的备份恢复模式".into()));
        }
        let conn = self.conn()?;
        conn.execute(
            "ATTACH DATABASE ?1 AS imported",
            [path.to_string_lossy().as_ref()],
        )?;
        let operation = (|| -> AppResult<()> {
            let integrity: String =
                conn.query_row("PRAGMA imported.integrity_check", [], |row| row.get(0))?;
            if integrity != "ok" {
                return Err(AppError::Other("备份数据库完整性检查失败".into()));
            }
            let required_tables: i64 = conn.query_row(
                "SELECT COUNT(*) FROM imported.sqlite_master
                 WHERE type IN ('table','view') AND name IN
                       ('schema_migrations','bots','updates','conversations','actors','messages','attachments','outbox','message_search')",
                [],
                |row| row.get(0),
            )?;
            if required_tables != 9 {
                return Err(AppError::Other("所选文件不是有效的 TeleFrame 备份".into()));
            }
            let imported_version: i64 = conn.query_row(
                "SELECT COALESCE(MAX(version),0) FROM imported.schema_migrations",
                [],
                |row| row.get(0),
            )?;
            if !(1..=LATEST_SCHEMA_VERSION).contains(&imported_version) {
                return Err(AppError::Other(format!(
                    "备份 schema 版本 {} 不受支持",
                    imported_version
                )));
            }
            conn.execute_batch("BEGIN IMMEDIATE;")?;
            if mode == "replace" {
                conn.execute_batch(
                    "DELETE FROM attachments;
                     DELETE FROM outbox;
                     DELETE FROM message_search;
                     DELETE FROM messages;
                     DELETE FROM actors;
                     DELETE FROM conversations;
                     DELETE FROM updates;
                     DELETE FROM bots;",
                )?;
            }
            conn.execute_batch("
          INSERT OR IGNORE INTO bots(id,telegram_bot_id,username,display_name,enabled,status,status_message,webhook_url,last_update_id,created_at)
            SELECT id,telegram_bot_id,username,display_name,enabled,status,status_message,webhook_url,last_update_id,created_at FROM imported.bots;
          UPDATE bots SET enabled=0,status='stopped';
          INSERT OR IGNORE INTO updates(bot_id,update_id,raw_json,received_at)
            SELECT bot_id,update_id,raw_json,received_at FROM imported.updates;
          INSERT OR IGNORE INTO conversations(id,bot_id,chat_id,topic_id,chat_type,title,username,last_message_preview,last_message_at,unread_count,pinned)
            SELECT id,bot_id,chat_id,topic_id,chat_type,title,username,last_message_preview,last_message_at,unread_count,pinned FROM imported.conversations;
          INSERT OR IGNORE INTO actors(id,bot_id,telegram_id,actor_type,display_name,username,raw_json)
            SELECT id,bot_id,telegram_id,actor_type,display_name,username,raw_json FROM imported.actors;
          INSERT OR IGNORE INTO messages(id,bot_id,conversation_id,chat_id,topic_id,telegram_message_id,direction,sender_name,kind,text,sent_at,edited_at,reply_to_message_id,delivery_state,error_message,raw_json)
            SELECT id,bot_id,conversation_id,chat_id,topic_id,telegram_message_id,direction,sender_name,kind,text,sent_at,edited_at,reply_to_message_id,delivery_state,error_message,raw_json FROM imported.messages;
          INSERT OR IGNORE INTO attachments(id,message_id,kind,telegram_file_id,file_unique_id,file_name,mime_type,file_size,local_path,download_state)
            SELECT id,message_id,kind,telegram_file_id,file_unique_id,file_name,mime_type,file_size,local_path,download_state FROM imported.attachments;
          UPDATE conversations
          SET last_read_message_rowid=COALESCE((
                SELECT MAX(m.rowid) FROM messages m
                WHERE m.conversation_id=conversations.id AND m.direction='incoming'
                  AND (SELECT COUNT(*) FROM messages newer
                       WHERE newer.conversation_id=m.conversation_id AND newer.direction='incoming'
                         AND newer.rowid>m.rowid)>=conversations.unread_count
              ),0);
          DELETE FROM message_search;
          INSERT INTO message_search(message_id,bot_id,content) SELECT id,bot_id,COALESCE(text,'') FROM messages;
          COMMIT;")?;
            Ok(())
        })();
        if operation.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        }
        let detached = conn.execute("DETACH DATABASE imported", []);
        operation?;
        detached?;
        Ok(())
    }
}

trait VersionedCursor {
    fn version(&self) -> u8;
}

#[derive(Debug, Serialize, Deserialize)]
struct ConversationCursor {
    version: u8,
    pinned: bool,
    last_message_at: i64,
    id: String,
}

impl VersionedCursor for ConversationCursor {
    fn version(&self) -> u8 {
        self.version
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct MessageCursor {
    version: u8,
    sent_at: i64,
    rowid: i64,
}

impl VersionedCursor for MessageCursor {
    fn version(&self) -> u8 {
        self.version
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct SearchCursor {
    version: u8,
    rank: f64,
    sent_at: i64,
    rowid: i64,
}

impl VersionedCursor for SearchCursor {
    fn version(&self) -> u8 {
        self.version
    }
}

fn encode_cursor<T: Serialize>(cursor: &T) -> AppResult<String> {
    Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(cursor)?))
}

fn decode_cursor<T>(cursor: Option<&str>) -> AppResult<Option<T>>
where
    T: DeserializeOwned + VersionedCursor,
{
    let Some(cursor) = cursor else {
        return Ok(None);
    };
    let bytes = URL_SAFE_NO_PAD
        .decode(cursor)
        .map_err(|_| AppError::Other("分页游标无效".into()))?;
    let value: T =
        serde_json::from_slice(&bytes).map_err(|_| AppError::Other("分页游标无效".into()))?;
    if value.version() != 1 {
        return Err(AppError::Other("分页游标版本不受支持".into()));
    }
    Ok(Some(value))
}

fn migrate_database(conn: &mut Connection, path: &Path) -> AppResult<()> {
    let current = current_schema_version(conn)?;
    if current > LATEST_SCHEMA_VERSION {
        return Err(AppError::Other(format!(
            "数据库版本 {} 高于当前应用支持的版本 {}",
            current, LATEST_SCHEMA_VERSION
        )));
    }
    if current > 0 {
        validate_schema(conn, current)?;
    }
    if current == LATEST_SCHEMA_VERSION {
        return Ok(());
    }

    let recovery_path = if current > 0 {
        Some(create_migration_backup(conn, path, current)?)
    } else {
        None
    };

    for migration in MIGRATIONS.iter().filter(|item| item.version > current) {
        if let Err(error) = apply_migration(conn, migration) {
            return Err(match recovery_path.as_ref() {
                Some(backup) => AppError::Other(format!(
                    "数据库升级到版本 {} 失败；升级前副本保存在 {}。原因：{}",
                    migration.version,
                    backup.display(),
                    error
                )),
                None => error,
            });
        }
    }
    Ok(())
}

fn apply_migration(conn: &mut Connection, migration: &Migration) -> AppResult<()> {
    let current = current_schema_version(conn)?;
    if migration.version != current + 1 {
        return Err(AppError::Other(format!(
            "数据库迁移顺序无效：当前版本 {}，尝试应用版本 {}",
            current, migration.version
        )));
    }
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations(
           version INTEGER PRIMARY KEY,
           applied_at INTEGER NOT NULL DEFAULT(unixepoch())
         );",
    )?;
    tx.execute_batch(migration.sql)?;
    tx.execute(
        "INSERT INTO schema_migrations(version) VALUES(?1)",
        [migration.version],
    )?;
    validate_schema(&tx, migration.version)?;
    tx.commit()?;
    Ok(())
}

fn current_schema_version(conn: &Connection) -> AppResult<i64> {
    if !table_exists(conn, "schema_migrations")? {
        let known_tables: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type IN ('table','view') AND name IN
                   ('bots','updates','conversations','actors','messages','attachments','outbox','message_search','app_settings')",
            [],
            |row| row.get(0),
        )?;
        if known_tables > 0 {
            return Err(AppError::Other(
                "数据库包含 TeleFrame 表，但缺少迁移版本记录，已拒绝自动修改".into(),
            ));
        }
        return Ok(0);
    }

    let mut statement = conn.prepare("SELECT version FROM schema_migrations ORDER BY version")?;
    let versions = statement
        .query_map([], |row| row.get::<_, i64>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for (index, version) in versions.iter().enumerate() {
        let expected = index as i64 + 1;
        if *version != expected {
            return Err(AppError::Other(format!(
                "数据库迁移记录不连续：期望版本 {}，实际为 {}",
                expected, version
            )));
        }
    }
    Ok(versions.last().copied().unwrap_or(0))
}

fn validate_schema(conn: &Connection, version: i64) -> AppResult<()> {
    for table in [
        "bots",
        "updates",
        "conversations",
        "actors",
        "messages",
        "attachments",
        "outbox",
        "message_search",
    ] {
        if !table_exists(conn, table)? {
            return Err(AppError::Other(format!(
                "数据库版本 {} 缺少必要表 {}",
                version, table
            )));
        }
    }
    if version >= 2 {
        for column in ["last_read_message_rowid", "read_at"] {
            if !column_exists(conn, "conversations", column)? {
                return Err(AppError::Other(format!(
                    "数据库版本 {} 缺少 conversations.{}",
                    version, column
                )));
            }
        }
    }
    if version >= 3 && !table_exists(conn, "app_settings")? {
        return Err(AppError::Other(format!(
            "数据库版本 {} 缺少必要表 app_settings",
            version
        )));
    }
    if version >= 5 {
        for column in [
            "last_connected_at",
            "last_error_at",
            "last_error_kind",
            "next_retry_at",
        ] {
            if !column_exists(conn, "bots", column)? {
                return Err(AppError::Other(format!(
                    "Database schema version {} is missing bots.{}",
                    version, column
                )));
            }
        }
    }
    Ok(())
}

fn table_exists(conn: &Connection, table: &str) -> AppResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name=?1 AND type IN ('table','view'))",
        [table],
        |row| row.get(0),
    )?)
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> AppResult<bool> {
    let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(columns.iter().any(|item| item == column))
}

fn create_migration_backup(conn: &Connection, path: &Path, version: i64) -> AppResult<PathBuf> {
    let parent = path
        .parent()
        .ok_or_else(|| AppError::Other("数据库路径缺少父目录".into()))?;
    let directory = parent.join("migration-backups");
    std::fs::create_dir_all(&directory)?;
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("teleframe");
    let backup_path = directory.join(format!("{}-pre-v{}-{}.db", stem, version, Uuid::new_v4()));
    let mut destination = Connection::open(&backup_path)?;
    let backup = rusqlite::backup::Backup::new(conn, &mut destination)?;
    backup.run_to_completion(8, std::time::Duration::from_millis(20), None)?;
    Ok(backup_path)
}

fn conversation_row(r: &Row<'_>) -> rusqlite::Result<Conversation> {
    Ok(Conversation {
        id: r.get(0)?,
        bot_id: r.get(1)?,
        chat_id: r.get(2)?,
        topic_id: r.get(3)?,
        chat_type: r.get(4)?,
        title: r.get(5)?,
        username: r.get(6)?,
        last_message_preview: r.get(7)?,
        last_message_at: r.get(8)?,
        unread_count: r.get(9)?,
        pinned: r.get(10)?,
    })
}
fn message_row(r: &Row<'_>) -> rusqlite::Result<ChatMessage> {
    Ok(ChatMessage {
        id: r.get(0)?,
        conversation_id: r.get(1)?,
        telegram_message_id: r.get(2)?,
        direction: r.get(3)?,
        sender_name: r.get(4)?,
        kind: r.get(5)?,
        text: r.get(6)?,
        sent_at: r.get(7)?,
        edited_at: r.get(8)?,
        reply_to_message_id: r.get(9)?,
        delivery_state: r.get(10)?,
        error_message: r.get(11)?,
        attachments: vec![],
    })
}
fn attachment_row(r: &Row<'_>) -> rusqlite::Result<Attachment> {
    Ok(Attachment {
        id: r.get(0)?,
        kind: r.get(1)?,
        file_name: r.get(2)?,
        mime_type: r.get(3)?,
        file_size: r.get(4)?,
        local_path: r.get(5)?,
        download_state: r.get(6)?,
    })
}
fn attachments_for(conn: &Connection, message_id: &str) -> AppResult<Vec<Attachment>> {
    let mut s=conn.prepare("SELECT id,kind,file_name,mime_type,file_size,local_path,download_state FROM attachments WHERE message_id=?1")?;
    let attachments = s
        .query_map([message_id], attachment_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(attachments)
}
pub fn conversation_id(bot_id: &str, chat_id: i64, topic_id: Option<i64>) -> String {
    format!("{}:{}:{}", bot_id, chat_id, topic_id.unwrap_or(0))
}

fn ingest_message(
    tx: &Transaction<'_>,
    bot_id: &str,
    v: &serde_json::Value,
    edited: bool,
    raw: &str,
) -> AppResult<PollOutcome> {
    let chat = &v["chat"];
    let chat_id = chat["id"]
        .as_i64()
        .ok_or_else(|| AppError::Other("消息缺少 chat.id".into()))?;
    let chat_type = chat["type"].as_str().unwrap_or("private");
    let from = v.get("from");
    let sender_chat = v.get("sender_chat");
    let sender_name = from
        .or(sender_chat)
        .map(display_name)
        .filter(|s| !s.is_empty());
    let title = chat["title"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| {
            from.map(display_name)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "未知会话".into())
        });
    let username = chat["username"]
        .as_str()
        .or_else(|| from.and_then(|f| f["username"].as_str()))
        .map(str::to_owned);
    let topic_id = v["message_thread_id"]
        .as_i64()
        .or_else(|| v["direct_messages_topic"]["topic_id"].as_i64());
    let cid = conversation_id(bot_id, chat_id, topic_id);
    let telegram_id = v["message_id"]
        .as_i64()
        .ok_or_else(|| AppError::Other("消息缺少 message_id".into()))?;
    let sent_at = v["date"]
        .as_i64()
        .unwrap_or_else(|| chrono::Utc::now().timestamp());
    let (kind, media) = detect_media(v);
    let text = v["text"]
        .as_str()
        .or_else(|| v["caption"].as_str())
        .map(str::to_owned);
    let preview = text.clone().unwrap_or_else(|| format!("[{}]", kind));
    tx.execute("INSERT INTO conversations(id,bot_id,chat_id,topic_id,chat_type,title,username,last_message_preview,last_message_at,unread_count)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,0)
                ON CONFLICT(id) DO UPDATE SET chat_type=excluded.chat_type,title=excluded.title,username=COALESCE(excluded.username,username),last_message_preview=excluded.last_message_preview,last_message_at=MAX(COALESCE(last_message_at,0),excluded.last_message_at)",params![cid,bot_id,chat_id,topic_id,chat_type,title,username,preview,sent_at])?;
    let existing: Option<String> = tx
        .query_row(
            "SELECT id FROM messages WHERE bot_id=?1 AND chat_id=?2 AND telegram_message_id=?3",
            params![bot_id, chat_id, telegram_id],
            |r| r.get(0),
        )
        .optional()?;
    let id = existing.unwrap_or_else(|| Uuid::new_v4().to_string());
    let is_new = !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE id=?1)",
        [&id],
        |r| r.get::<_, bool>(0),
    )?;
    tx.execute("INSERT INTO messages(id,bot_id,conversation_id,chat_id,topic_id,telegram_message_id,direction,sender_name,kind,text,sent_at,edited_at,reply_to_message_id,delivery_state,raw_json)
                VALUES(?1,?2,?3,?4,?5,?6,'incoming',?7,?8,?9,?10,?11,?12,'received',?13)
                ON CONFLICT(bot_id,chat_id,telegram_message_id) DO UPDATE SET text=excluded.text,kind=excluded.kind,edited_at=excluded.edited_at,raw_json=excluded.raw_json",
        params![id,bot_id,cid,chat_id,topic_id,telegram_id,sender_name,kind,text,sent_at,if edited{Some(chrono::Utc::now().timestamp())}else{None},v["reply_to_message"]["message_id"].as_i64(),raw])?;
    if is_new {
        tx.execute(
            "UPDATE conversations SET unread_count=unread_count+1 WHERE id=?1",
            [&cid],
        )?;
    }
    let unread_count = tx.query_row(
        "SELECT COUNT(*) FROM messages m JOIN conversations c ON c.id=m.conversation_id
         WHERE c.id=?1 AND m.direction='incoming' AND m.rowid>c.last_read_message_rowid",
        [&cid],
        |row| row.get(0),
    )?;
    tx.execute("DELETE FROM message_search WHERE message_id=?1", [&id])?;
    tx.execute(
        "INSERT INTO message_search(message_id,bot_id,content) VALUES(?1,?2,?3)",
        params![
            id,
            bot_id,
            format!("{} {} {}", title, text.clone().unwrap_or_default(), preview)
        ],
    )?;
    if let Some(m) = media {
        tx.execute("INSERT OR IGNORE INTO attachments(id,message_id,kind,telegram_file_id,file_unique_id,file_name,mime_type,file_size,download_state) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'remote')",params![Uuid::new_v4().to_string(),id,kind,m["file_id"].as_str(),m["file_unique_id"].as_str(),m["file_name"].as_str(),m["mime_type"].as_str(),m["file_size"].as_i64()])?;
    }
    let attachments = attachments_for(tx, &id)?;
    Ok(PollOutcome {
        message: ChatMessage {
            id: id.clone(),
            conversation_id: cid.clone(),
            telegram_message_id: Some(telegram_id),
            direction: "incoming".into(),
            sender_name,
            kind: kind.into(),
            text,
            sent_at,
            edited_at: if edited {
                Some(chrono::Utc::now().timestamp())
            } else {
                None
            },
            reply_to_message_id: v["reply_to_message"]["message_id"].as_i64(),
            delivery_state: "received".into(),
            error_message: None,
            attachments,
        },
        conversation: Conversation {
            id: cid,
            bot_id: bot_id.into(),
            chat_id,
            topic_id,
            chat_type: chat_type.into(),
            title,
            username,
            last_message_preview: Some(preview),
            last_message_at: Some(sent_at),
            unread_count,
            pinned: false,
        },
    })
}

fn display_name(v: &serde_json::Value) -> String {
    v["title"].as_str().map(str::to_owned).unwrap_or_else(|| {
        format!(
            "{} {}",
            v["first_name"].as_str().unwrap_or(""),
            v["last_name"].as_str().unwrap_or("")
        )
        .trim()
        .to_owned()
    })
}
fn detect_media(v: &serde_json::Value) -> (&'static str, Option<&serde_json::Value>) {
    if v.get("text").is_some() {
        return ("text", None);
    }
    if let Some(a) = v["photo"].as_array() {
        return ("photo", a.last());
    }
    for (key, kind) in [
        ("document", "document"),
        ("voice", "voice"),
        ("audio", "audio"),
        ("video", "video"),
        ("animation", "animation"),
        ("sticker", "sticker"),
    ] {
        if let Some(m) = v.get(key) {
            return (kind, Some(m));
        }
    }
    if v.get("caption").is_some() {
        ("text", None)
    } else if v.as_object().is_some_and(|o| {
        o.keys()
            .any(|k| k.ends_with("_chat_created") || k == "new_chat_members")
    }) {
        ("service", None)
    } else {
        ("unsupported", None)
    }
}

const LATEST_SCHEMA_VERSION: i64 = 5;

struct Migration {
    version: i64,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: SCHEMA_V1,
    },
    Migration {
        version: 2,
        sql: SCHEMA_V2,
    },
    Migration {
        version: 3,
        sql: SCHEMA_V3,
    },
    Migration {
        version: 4,
        sql: SCHEMA_V4,
    },
    Migration {
        version: 5,
        sql: SCHEMA_V5,
    },
];

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS bots(id TEXT PRIMARY KEY,telegram_bot_id INTEGER NOT NULL UNIQUE,username TEXT NOT NULL,display_name TEXT NOT NULL,enabled INTEGER NOT NULL DEFAULT 1,status TEXT NOT NULL DEFAULT 'stopped',status_message TEXT,webhook_url TEXT,last_update_id INTEGER,created_at INTEGER NOT NULL DEFAULT(unixepoch()));
CREATE TABLE IF NOT EXISTS updates(bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,update_id INTEGER NOT NULL,raw_json TEXT NOT NULL,received_at INTEGER NOT NULL DEFAULT(unixepoch()),PRIMARY KEY(bot_id,update_id));
CREATE TABLE IF NOT EXISTS conversations(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,chat_id INTEGER NOT NULL,topic_id INTEGER,chat_type TEXT NOT NULL,title TEXT NOT NULL,username TEXT,last_message_preview TEXT,last_message_at INTEGER,unread_count INTEGER NOT NULL DEFAULT 0,pinned INTEGER NOT NULL DEFAULT 0,UNIQUE(bot_id,chat_id,topic_id));
CREATE INDEX IF NOT EXISTS ix_conversations_bot_time ON conversations(bot_id,pinned DESC,last_message_at DESC);
CREATE TABLE IF NOT EXISTS actors(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,telegram_id INTEGER,actor_type TEXT NOT NULL,display_name TEXT NOT NULL,username TEXT,raw_json TEXT);
CREATE TABLE IF NOT EXISTS messages(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,chat_id INTEGER NOT NULL,topic_id INTEGER,telegram_message_id INTEGER,direction TEXT NOT NULL,sender_name TEXT,kind TEXT NOT NULL,text TEXT,sent_at INTEGER NOT NULL,edited_at INTEGER,reply_to_message_id INTEGER,delivery_state TEXT NOT NULL,error_message TEXT,raw_json TEXT,UNIQUE(bot_id,chat_id,telegram_message_id));
CREATE INDEX IF NOT EXISTS ix_messages_conversation_time ON messages(conversation_id,sent_at DESC);
CREATE TABLE IF NOT EXISTS attachments(id TEXT PRIMARY KEY,message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,kind TEXT NOT NULL,telegram_file_id TEXT,file_unique_id TEXT,file_name TEXT,mime_type TEXT,file_size INTEGER,local_path TEXT,download_state TEXT NOT NULL DEFAULT 'remote');
CREATE TABLE IF NOT EXISTS outbox(id TEXT PRIMARY KEY,bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,conversation_id TEXT NOT NULL,draft_json TEXT NOT NULL,state TEXT NOT NULL,error_message TEXT,created_at INTEGER NOT NULL,retry_count INTEGER NOT NULL DEFAULT 0);
CREATE VIRTUAL TABLE IF NOT EXISTS message_search USING fts5(message_id UNINDEXED,bot_id UNINDEXED,content,tokenize='unicode61');
"#;

const SCHEMA_V2: &str = r#"
ALTER TABLE conversations ADD COLUMN last_read_message_rowid INTEGER NOT NULL DEFAULT 0;
ALTER TABLE conversations ADD COLUMN read_at INTEGER;
UPDATE conversations
SET last_read_message_rowid=COALESCE((
      SELECT MAX(m.rowid)
      FROM messages m
      WHERE m.conversation_id=conversations.id AND m.direction='incoming'
        AND (SELECT COUNT(*) FROM messages newer
             WHERE newer.conversation_id=m.conversation_id AND newer.direction='incoming'
               AND newer.rowid>m.rowid)>=conversations.unread_count
    ),0),
    read_at=CASE WHEN unread_count=0 THEN unixepoch() ELSE NULL END;
CREATE INDEX ix_messages_conversation_direction_rowid
ON messages(conversation_id,direction);
"#;

const SCHEMA_V3: &str = r#"
CREATE TABLE app_settings(
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
INSERT INTO app_settings(key,value) VALUES('media_cache_limit_bytes','1073741824');
"#;

const SCHEMA_V4: &str = r#"
DROP TABLE message_search;
CREATE VIRTUAL TABLE message_search USING fts5(
  message_id UNINDEXED,
  bot_id UNINDEXED,
  content,
  tokenize='trigram'
);
INSERT INTO message_search(message_id,bot_id,content)
SELECT m.id,m.bot_id,COALESCE(c.title,'')||' '||COALESCE(c.username,'')||' '||COALESCE(m.text,'')
FROM messages m JOIN conversations c ON c.id=m.conversation_id;
"#;

const SCHEMA_V5: &str = r#"
ALTER TABLE bots ADD COLUMN last_connected_at INTEGER;
ALTER TABLE bots ADD COLUMN last_error_at INTEGER;
ALTER TABLE bots ADD COLUMN last_error_kind TEXT;
ALTER TABLE bots ADD COLUMN next_retry_at INTEGER;
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn test_bot() -> BotInfo {
        BotInfo {
            id: "b".into(),
            telegram_bot_id: 1,
            username: "b".into(),
            display_name: "B".into(),
            enabled: true,
            status: "online".into(),
            status_message: None,
            last_connected_at: None,
            last_error_at: None,
            last_error_kind: None,
            next_retry_at: None,
            webhook_url: None,
            unread_count: 0,
        }
    }

    fn incoming(update_id: i64, message_id: i64, date: i64, text: &str) -> String {
        format!(
            r#"{{"update_id":{update_id},"message":{{"message_id":{message_id},"date":{date},"chat":{{"id":3,"type":"private"}},"from":{{"id":3,"first_name":"A"}},"text":"{text}"}}}}"#
        )
    }

    #[test]
    fn conversation_keys_are_stable() {
        assert_eq!(conversation_id("b", -12, None), "b:-12:0");
        assert_eq!(conversation_id("b", -12, Some(7)), "b:-12:7");
    }

    #[test]
    fn notification_id_resolves_to_its_local_conversation() {
        let d = tempfile::tempdir().unwrap();
        let db = Database::open(&d.path().join("t.db")).unwrap();
        db.add_bot(&test_bot()).unwrap();
        let raw = incoming(9, 2, 10, "route");
        let update: TelegramUpdate = serde_json::from_str(&raw).unwrap();
        db.ingest_update("b", &update, &raw).unwrap();

        let expected = crate::models::NotificationRoute {
            bot_id: "b".into(),
            conversation_id: "b:3:0".into(),
        };
        assert_eq!(
            db.notification_route(crate::models::notification_id("b:3:0"))
                .unwrap(),
            Some(expected)
        );
        assert_eq!(db.notification_route(i32::MAX).unwrap(), None);
    }

    #[test]
    fn duplicate_updates_are_idempotent() {
        let d = tempfile::tempdir().unwrap();
        let db = Database::open(&d.path().join("t.db")).unwrap();
        let bot = test_bot();
        db.add_bot(&bot).unwrap();
        let raw = r#"{"update_id":9,"message":{"message_id":2,"date":10,"chat":{"id":3,"type":"private"},"from":{"id":3,"first_name":"A"},"text":"hi"}}"#;
        let u: TelegramUpdate = serde_json::from_str(raw).unwrap();
        assert!(db.ingest_update("b", &u, raw).unwrap().is_some());
        assert!(db.ingest_update("b", &u, raw).unwrap().is_none());
        assert_eq!(
            db.list_messages(
                &ConversationKey {
                    bot_id: "b".into(),
                    chat_id: 3,
                    topic_id: None
                },
                None
            )
            .unwrap()
            .items
            .len(),
            1
        );
        let key = ConversationKey {
            bot_id: "b".into(),
            chat_id: 3,
            topic_id: None,
        };
        let unread = db.unread_counts("b", "b:3:0").unwrap();
        assert_eq!(unread.conversation_unread_count, 1);
        assert_eq!(unread.bot_unread_count, 1);
        let message_id = db.list_messages(&key, None).unwrap().items[0].id.clone();
        let cleared = db.mark_read(&key, &message_id).unwrap();
        assert_eq!(cleared.conversation_unread_count, 0);
        assert_eq!(cleared.bot_unread_count, 0);
        assert_eq!(db.get_bot("b").unwrap().unread_count, 0);
    }

    #[test]
    fn out_of_order_batch_and_restart_keep_monotonic_offset() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("restart.db");
        {
            let db = Database::open(&path).unwrap();
            db.add_bot(&test_bot()).unwrap();
            for update_id in [3, 1, 2] {
                let raw = incoming(update_id, update_id, update_id, "batch");
                let update: TelegramUpdate = serde_json::from_str(&raw).unwrap();
                assert!(db.ingest_update("b", &update, &raw).unwrap().is_some());
            }
            assert_eq!(db.last_update_id("b").unwrap(), Some(3));
        }

        let reopened = Database::open(&path).unwrap();
        assert_eq!(reopened.last_update_id("b").unwrap(), Some(3));
        let replay_raw = incoming(2, 2, 2, "batch");
        let replay: TelegramUpdate = serde_json::from_str(&replay_raw).unwrap();
        assert!(reopened
            .ingest_update("b", &replay, &replay_raw)
            .unwrap()
            .is_none());
    }

    #[test]
    fn connection_health_metadata_survives_success() {
        let directory = tempfile::tempdir().unwrap();
        let db = Database::open(&directory.path().join("health.db")).unwrap();
        db.add_bot(&test_bot()).unwrap();
        db.record_bot_error("b", "offline", "timeout", "timeout", Some(12))
            .unwrap();
        let failed = db.get_bot("b").unwrap();
        assert_eq!(failed.last_error_kind.as_deref(), Some("timeout"));
        assert!(failed.last_error_at.is_some());
        assert!(failed.next_retry_at.unwrap() >= failed.last_error_at.unwrap() + 11);

        db.record_bot_connected("b").unwrap();
        let connected = db.get_bot("b").unwrap();
        assert_eq!(connected.status, "online");
        assert!(connected.last_connected_at.is_some());
        assert_eq!(connected.last_error_kind.as_deref(), Some("timeout"));
        assert_eq!(connected.next_retry_at, None);
    }
    #[test]
    fn backup_round_trip_keeps_metadata_without_enabling_bots() {
        let d = tempfile::tempdir().unwrap();
        let source = Database::open(&d.path().join("source.db")).unwrap();
        let bot = test_bot();
        source.add_bot(&bot).unwrap();
        let backup = d.path().join("backup.db");
        source.export_to(&backup).unwrap();
        let target = Database::open(&d.path().join("target.db")).unwrap();
        target.import_from(&backup, "merge").unwrap();
        let imported = target.get_bot("b").unwrap();
        assert!(!imported.enabled);
        assert_eq!(imported.status, "stopped");
    }

    #[test]
    fn fresh_install_and_repeat_open_reach_latest_schema() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fresh.db");
        drop(Database::open(&path).unwrap());
        drop(Database::open(&path).unwrap());
        let connection = Connection::open(path).unwrap();
        assert_eq!(
            current_schema_version(&connection).unwrap(),
            LATEST_SCHEMA_VERSION
        );
        assert!(column_exists(&connection, "conversations", "last_read_message_rowid").unwrap());
        for column in [
            "last_connected_at",
            "last_error_at",
            "last_error_kind",
            "next_retry_at",
        ] {
            assert!(column_exists(&connection, "bots", column).unwrap());
        }
    }

    #[test]
    fn v1_upgrade_preserves_unread_boundary_and_creates_recovery_copy() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("upgrade.db");
        {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch(&format!(
                    "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,applied_at INTEGER NOT NULL DEFAULT(unixepoch()));
                     INSERT INTO schema_migrations(version) VALUES(1);
                     {SCHEMA_V1}"
                ))
                .unwrap();
            connection.execute("INSERT INTO bots(id,telegram_bot_id,username,display_name) VALUES('b',1,'b','B')", []).unwrap();
            connection.execute("INSERT INTO conversations(id,bot_id,chat_id,chat_type,title,unread_count) VALUES('b:3:0','b',3,'private','A',2)", []).unwrap();
            for index in 1..=3 {
                connection.execute(
                    "INSERT INTO messages(id,bot_id,conversation_id,chat_id,telegram_message_id,direction,kind,text,sent_at,delivery_state)
                     VALUES(?1,'b','b:3:0',3,?2,'incoming','text',?3,?2,'received')",
                    params![format!("m{index}"), index, format!("message {index}")],
                ).unwrap();
            }
        }

        let db = Database::open(&path).unwrap();
        assert_eq!(
            current_schema_version(&db.conn().unwrap()).unwrap(),
            LATEST_SCHEMA_VERSION
        );
        let unread = db.unread_counts("b", "b:3:0").unwrap();
        assert_eq!(unread.conversation_unread_count, 2);
        let backups = std::fs::read_dir(directory.path().join("migration-backups"))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(backups.len(), 1);
    }

    #[test]
    fn failed_migration_rolls_back_its_schema_and_version() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rollback.db");
        let database = Database::open(&path).unwrap();
        let mut connection = database.conn().unwrap();
        let failing = Migration {
            version: LATEST_SCHEMA_VERSION + 1,
            sql: "ALTER TABLE conversations ADD COLUMN should_rollback INTEGER; INVALID SQL;",
        };
        assert!(apply_migration(&mut connection, &failing).is_err());
        assert_eq!(
            current_schema_version(&connection).unwrap(),
            LATEST_SCHEMA_VERSION
        );
        assert!(!column_exists(&connection, "conversations", "should_rollback").unwrap());
    }

    #[test]
    fn unversioned_teleframe_tables_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("damaged.db");
        Connection::open(&path)
            .unwrap()
            .execute("CREATE TABLE bots(id TEXT PRIMARY KEY)", [])
            .unwrap();
        assert!(Database::open(&path).is_err());
    }

    #[test]
    fn read_high_water_mark_does_not_clear_a_concurrent_arrival() {
        let directory = tempfile::tempdir().unwrap();
        let db = Database::open(&directory.path().join("read.db")).unwrap();
        db.add_bot(&test_bot()).unwrap();
        let first_raw = incoming(1, 1, 10, "first");
        let first: TelegramUpdate = serde_json::from_str(&first_raw).unwrap();
        let first_outcome = db.ingest_update("b", &first, &first_raw).unwrap().unwrap();
        let second_raw = incoming(2, 2, 11, "second");
        let second: TelegramUpdate = serde_json::from_str(&second_raw).unwrap();
        db.ingest_update("b", &second, &second_raw).unwrap();
        let key = ConversationKey {
            bot_id: "b".into(),
            chat_id: 3,
            topic_id: None,
        };
        let remaining = db.mark_read(&key, &first_outcome.message.id).unwrap();
        assert_eq!(remaining.conversation_unread_count, 1);
        assert_eq!(remaining.bot_unread_count, 1);
    }

    #[test]
    fn composite_cursors_do_not_skip_rows_with_identical_timestamps() {
        let directory = tempfile::tempdir().unwrap();
        let db = Database::open(&directory.path().join("pagination.db")).unwrap();
        db.add_bot(&test_bot()).unwrap();
        {
            let conn = db.conn().unwrap();
            for index in 0..305 {
                let conversation = format!("b:{}:0", index + 100);
                conn.execute(
                    "INSERT INTO conversations(id,bot_id,chat_id,chat_type,title,last_message_at)
                     VALUES(?1,'b',?2,'private',?3,100)",
                    params![conversation, index + 100, format!("Conversation {index}")],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO conversations(id,bot_id,chat_id,chat_type,title,last_message_at)
                 VALUES('b:3:0','b',3,'private','Messages',200)",
                [],
            )
            .unwrap();
            for index in 0..305 {
                let id = format!("message-{index}");
                conn.execute(
                    "INSERT INTO messages(id,bot_id,conversation_id,chat_id,telegram_message_id,direction,kind,text,sent_at,delivery_state)
                     VALUES(?1,'b','b:3:0',3,?2,'incoming','text','needle',300,'received')",
                    params![id, index],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO message_search(message_id,bot_id,content) VALUES(?1,'b','needle')",
                    [id],
                )
                .unwrap();
            }
        }

        let mut conversation_ids = HashSet::new();
        let mut cursor = None;
        loop {
            let page = db
                .list_conversations("b", "all", cursor.as_deref())
                .unwrap();
            for item in page.items {
                assert!(conversation_ids.insert(item.id));
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(conversation_ids.len(), 306);

        let key = ConversationKey {
            bot_id: "b".into(),
            chat_id: 3,
            topic_id: None,
        };
        let mut message_ids = HashSet::new();
        let mut cursor = None;
        loop {
            let page = db.list_messages(&key, cursor.as_deref()).unwrap();
            for item in page.items {
                assert!(message_ids.insert(item.id));
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(message_ids.len(), 305);

        let mut search_ids = HashSet::new();
        let mut cursor = None;
        loop {
            let page = db
                .search_messages("b", "needle", cursor.as_deref())
                .unwrap();
            for item in page.items {
                assert!(search_ids.insert(item.id));
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(search_ids.len(), 305);
    }

    #[test]
    fn malformed_or_unknown_cursor_is_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let db = Database::open(&directory.path().join("cursor.db")).unwrap();
        db.add_bot(&test_bot()).unwrap();
        assert!(db
            .list_conversations("b", "all", Some("not-base64"))
            .is_err());
        let unknown = encode_cursor(&ConversationCursor {
            version: 99,
            pinned: false,
            last_message_at: 0,
            id: String::new(),
        })
        .unwrap();
        assert!(db.list_conversations("b", "all", Some(&unknown)).is_err());
    }

    #[test]
    fn retry_requires_an_explicit_confirmation_for_uncertain_messages() {
        let directory = tempfile::tempdir().unwrap();
        let db = Database::open(&directory.path().join("retry.db")).unwrap();
        db.add_bot(&test_bot()).unwrap();
        db.conn()
            .unwrap()
            .execute(
                "INSERT INTO conversations(id,bot_id,chat_id,chat_type,title)
                 VALUES('b:3:0','b',3,'private','A')",
                [],
            )
            .unwrap();
        let draft = crate::models::MessageDraft {
            conversation: ConversationKey {
                bot_id: "b".into(),
                chat_id: 3,
                topic_id: None,
            },
            kind: "text".into(),
            text: Some("hello".into()),
            file_path: None,
            reply_to_message_id: None,
        };
        let message = db.create_outgoing(&draft).unwrap();
        db.complete_outgoing(&message.id, None, None, "uncertain", Some("timeout"))
            .unwrap();
        assert!(db.prepare_retry(&message.id, false).is_err());
        assert!(db.prepare_retry(&message.id, true).is_ok());
        db.complete_outgoing(&message.id, Some(8), Some(10), "sent", None)
            .unwrap();
        assert!(db.prepare_retry(&message.id, true).is_err());
    }

    #[test]
    fn chinese_search_supports_short_and_substring_queries() {
        let directory = tempfile::tempdir().unwrap();
        let db = Database::open(&directory.path().join("chinese.db")).unwrap();
        db.add_bot(&test_bot()).unwrap();
        let raw = incoming(1, 1, 10, "用户登录问题需要协助");
        let update: TelegramUpdate = serde_json::from_str(&raw).unwrap();
        db.ingest_update("b", &update, &raw).unwrap();

        assert_eq!(
            db.search_messages("b", "登录", None).unwrap().items.len(),
            1
        );
        assert_eq!(
            db.search_messages("b", "登录问题", None)
                .unwrap()
                .items
                .len(),
            1
        );
        assert!(db
            .search_messages("b", "不存在的内容", None)
            .unwrap()
            .items
            .is_empty());
    }

    #[test]
    fn backup_restore_rejects_invalid_modes_and_future_versions() {
        let directory = tempfile::tempdir().unwrap();
        let source_path = directory.path().join("source.db");
        let source = Database::open(&source_path).unwrap();
        source.add_bot(&test_bot()).unwrap();
        let backup = directory.path().join("backup.db");
        source.export_to(&backup).unwrap();
        let target = Database::open(&directory.path().join("target.db")).unwrap();
        assert!(target.import_from(&backup, "unknown").is_err());

        Connection::open(&backup)
            .unwrap()
            .execute(
                "INSERT INTO schema_migrations(version) VALUES(?1)",
                [LATEST_SCHEMA_VERSION + 1],
            )
            .unwrap();
        assert!(target.import_from(&backup, "merge").is_err());
    }

    #[test]
    fn replace_restore_removes_existing_rows() {
        let directory = tempfile::tempdir().unwrap();
        let source = Database::open(&directory.path().join("source.db")).unwrap();
        source.add_bot(&test_bot()).unwrap();
        let backup = directory.path().join("backup.db");
        source.export_to(&backup).unwrap();

        let target = Database::open(&directory.path().join("target.db")).unwrap();
        let mut other = test_bot();
        other.id = "other".into();
        other.telegram_bot_id = 2;
        other.username = "other".into();
        target.add_bot(&other).unwrap();
        target.import_from(&backup, "replace").unwrap();

        let bots = target.list_bots().unwrap();
        assert_eq!(bots.len(), 1);
        assert_eq!(bots[0].id, "b");
        assert!(!bots[0].enabled);
    }
}
