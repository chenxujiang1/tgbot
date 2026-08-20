import { addPluginListener, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { Attachment, BotInfo, ChatMessage, Conversation, ConversationKey, MessageDraft, NotificationPermission, NotificationRoute, Page, StorageStats, TransferProgress, UnreadCountChanged } from "./types";

interface NotificationActionPayload {
  notification?: { extra?: Record<string, unknown> };
  extra?: Record<string, unknown>;
}

function notificationRoute(payload: NotificationActionPayload): NotificationRoute | undefined {
  const extra = payload.notification?.extra ?? payload.extra;
  const botId = extra?.botId;
  const conversationId = extra?.conversationId;
  return typeof botId === "string" && typeof conversationId === "string"
    ? { botId, conversationId }
    : undefined;
}

const isTauri = () => "__TAURI_INTERNALS__" in window;

export const api = {
  isTauri,
  addBot: (token: string) => invoke<BotInfo>("add_bot", { token }),
  listBots: () => invoke<BotInfo[]>("list_bots"),
  setBotEnabled: (botId: string, enabled: boolean) => invoke<void>("set_bot_enabled", { botId, enabled }),
  reconnectBot: (botId: string) => invoke<void>("reconnect_bot", { botId }),
  resumeConnections: () => invoke<void>("resume_connections"),
  removeBot: (botId: string, deleteData: boolean) => invoke<void>("remove_bot", { botId, deleteData }),
  resolveWebhookConflict: (botId: string) => invoke<void>("resolve_webhook_conflict", { botId }),
  listConversations: (botId: string, filter: string, cursor?: string) =>
    invoke<Page<Conversation>>("list_conversations", { botId, filter, cursor }),
  listMessages: (conversation: ConversationKey, cursor?: string) =>
    invoke<Page<ChatMessage>>("list_messages", { conversation, cursor }),
  sendMessage: (draft: MessageDraft) => invoke<ChatMessage>("send_message", { draft }),
  retryFailedMessage: (localId: string, confirmUncertain = false) =>
    invoke<ChatMessage>("retry_failed_message", { localId, confirmUncertain }),
  markRead: (conversation: ConversationKey, throughMessageId: string) =>
    invoke<UnreadCountChanged>("mark_conversation_read", { conversation, throughMessageId }),
  searchMessages: (botId: string, query: string, cursor?: string) =>
    invoke<Page<ChatMessage>>("search_messages", { botId, query, cursor }),
  chooseAttachment: (kind: MessageDraft["kind"]) => invoke<string | null>("choose_attachment", { kind }),
  prepareAttachment: (attachmentId: string) => invoke<Attachment>("prepare_attachment", { attachmentId }),
  acquireAttachmentPreview: (attachmentId: string, leaseId: string) =>
    invoke<void>("acquire_attachment_preview", { attachmentId, leaseId }),
  releaseAttachmentPreview: (leaseId: string) =>
    invoke<boolean>("release_attachment_preview", { leaseId }),
  openAttachment: (attachmentId: string) => invoke<void>("open_attachment", { attachmentId }),
  cancelTransfer: (transferId: string) => invoke<boolean>("cancel_transfer", { transferId }),
  clearMediaCache: () => invoke<number>("clear_media_cache"),
  storageStats: () => invoke<StorageStats>("storage_stats"),
  setMediaCacheLimit: (bytes: number) => invoke<number>("set_media_cache_limit", { bytes }),
  exportBackup: () => invoke<string | null>("export_backup"),
  importBackup: (mode: "merge" | "replace") => invoke<void>("import_backup", { mode }),
  setUiContext: (windowActive: boolean, activeConversationId?: string) =>
    invoke<void>("set_ui_context", { windowActive, activeConversationId }),
  notificationPermissionState: () => invoke<NotificationPermission>("notification_permission_state"),
  requestNotificationPermission: () => invoke<NotificationPermission>("request_notification_permission"),
  takeNotificationRoute: () => invoke<NotificationRoute | null>("take_notification_route"),
  async onNotificationAction(handler: (route: NotificationRoute) => void): Promise<UnlistenFn> {
    const listener = await addPluginListener<NotificationActionPayload>("notification", "actionPerformed", payload => {
      const route = notificationRoute(payload);
      if (route) handler(route);
    });
    return () => listener.unregister();
  },
  on<T>(event: string, handler: (payload: T) => void): Promise<UnlistenFn> {
    return listen<T>(event, e => handler(e.payload));
  }
};
