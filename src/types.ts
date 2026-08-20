export type BotStatus = "stopped" | "connecting" | "online" | "webhook_conflict" | "unauthorized" | "forbidden" | "polling_conflict" | "offline";
export type ChatType = "private" | "group" | "supergroup" | "channel";
export type MessageKind = "text" | "photo" | "document" | "voice" | "audio" | "video" | "animation" | "sticker" | "service" | "unsupported";
export type DeliveryState = "received" | "pending" | "sent" | "failed" | "uncertain";

export interface BotInfo {
  id: string;
  telegramBotId: number;
  username: string;
  displayName: string;
  enabled: boolean;
  status: BotStatus;
  statusMessage?: string;
  lastConnectedAt?: number;
  lastErrorAt?: number;
  lastErrorKind?: string;
  nextRetryAt?: number;
  webhookUrl?: string;
  unreadCount: number;
}

export interface ConversationKey {
  botId: string;
  chatId: number;
  topicId?: number;
}

export interface Conversation extends ConversationKey {
  id: string;
  chatType: ChatType;
  title: string;
  username?: string;
  lastMessagePreview?: string;
  lastMessageAt?: number;
  unreadCount: number;
  pinned: boolean;
}

export interface UnreadCountChanged {
  botId: string;
  conversationId: string;
  conversationUnreadCount: number;
  botUnreadCount: number;
}

export type NotificationPermission = "granted" | "denied" | "prompt" | "prompt-with-rationale";

export interface NotificationRoute {
  botId: string;
  conversationId: string;
}

export interface StorageStats {
  databaseBytes: number;
  mediaBytes: number;
  thumbnailBytes: number;
  backupBytes: number;
  outboxBytes: number;
  cacheLimitBytes: number;
}

export interface Attachment {
  id: string;
  kind: MessageKind;
  fileName?: string;
  mimeType?: string;
  fileSize?: number;
  localPath?: string;
  downloadState: "remote" | "downloading" | "ready" | "too_large" | "failed";
}

export interface ChatMessage {
  id: string;
  conversationId: string;
  telegramMessageId?: number;
  direction: "incoming" | "outgoing";
  senderName?: string;
  kind: MessageKind;
  text?: string;
  sentAt: number;
  editedAt?: number;
  replyToMessageId?: number;
  deliveryState: DeliveryState;
  errorMessage?: string;
  attachments: Attachment[];
}

export interface MessageDraft {
  conversation: ConversationKey;
  kind: "text" | "photo" | "document" | "voice" | "video";
  text?: string;
  filePath?: string;
  replyToMessageId?: number;
}

export interface TransferProgress {
  transferId: string;
  direction: "upload" | "download";
  messageId?: string;
  attachmentId?: string;
  transferredBytes: number;
  totalBytes: number;
  state: "running" | "completed" | "cancelled" | "failed";
}

export interface Page<T> { items: T[]; nextCursor?: string }
