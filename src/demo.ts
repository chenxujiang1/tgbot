import type { BotInfo, ChatMessage, Conversation } from "./types";

export const demoBot: BotInfo = {
  id: "demo", telegramBotId: 10001, username: "support_demo_bot", displayName: "Support Bot",
  enabled: true, status: "online", unreadCount: 3
};

export const demoConversations: Conversation[] = [
  { id: "demo:100", botId: "demo", chatId: 100, chatType: "private", title: "Lin Chen", username: "linchen", lastMessagePreview: "好的，我把截图发给你", lastMessageAt: Date.now() / 1000 - 120, unreadCount: 2, pinned: true },
  { id: "demo:-200", botId: "demo", chatId: -200, chatType: "supergroup", title: "产品反馈群", lastMessagePreview: "新版本的登录问题已经解决了吗？", lastMessageAt: Date.now() / 1000 - 720, unreadCount: 1, pinned: false },
  { id: "demo:-300", botId: "demo", chatId: -300, chatType: "channel", title: "产品公告", lastMessagePreview: "Version 2.1 is now available", lastMessageAt: Date.now() / 1000 - 3600, unreadCount: 0, pinned: false }
];

export const demoMessages: ChatMessage[] = [
  { id: "1", conversationId: "demo:100", telegramMessageId: 1, direction: "incoming", senderName: "Lin Chen", kind: "text", text: "你好，我登录时遇到了问题。", sentAt: Date.now() / 1000 - 600, deliveryState: "received", attachments: [] },
  { id: "2", conversationId: "demo:100", telegramMessageId: 2, direction: "outgoing", kind: "text", text: "你好，请把错误页面截图发给我，我来帮你检查。", sentAt: Date.now() / 1000 - 420, deliveryState: "sent", attachments: [] },
  { id: "3", conversationId: "demo:100", telegramMessageId: 3, direction: "incoming", senderName: "Lin Chen", kind: "photo", text: "好的，我把截图发给你", sentAt: Date.now() / 1000 - 120, deliveryState: "received", attachments: [{ id: "a1", kind: "photo", fileName: "screenshot.jpg", fileSize: 248000, downloadState: "remote" }] }
];
