import { FormEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useVirtualizer } from "@tanstack/react-virtual";
import { convertFileSrc } from "@tauri-apps/api/core";
import {
  Archive, Bell, Bot, ChevronLeft, CircleAlert, Download, ExternalLink, FileText, Image,
  Maximize2, Menu, MessageCircle, MoreHorizontal, Music, Paperclip, Plus, RefreshCw,
  Search, Send, Settings, Trash2, Video, X
} from "lucide-react";
import { api } from "./api";
import { demoBot, demoConversations, demoMessages } from "./demo";
import type { Attachment, BotInfo, ChatMessage, Conversation, MessageDraft, NotificationPermission, NotificationRoute, StorageStats, TransferProgress, UnreadCountChanged } from "./types";

type MobilePane = "bots" | "conversations" | "chat";

export const isChatPaneVisible = (
  narrowLayout: boolean,
  mobilePane: MobilePane,
  showSettings: boolean
) => !showSettings && (!narrowLayout || mobilePane === "chat");

const statusLabels: Record<BotInfo["status"], string> = {
  stopped: "已停止", connecting: "连接中", online: "在线", webhook_conflict: "Webhook 冲突",
  unauthorized: "Token 无效", forbidden: "权限不足", polling_conflict: "多实例冲突", offline: "离线"
};

const timeText = (unix?: number) => {
  if (!unix) return "";
  const date = new Date(unix * 1000);
  const now = new Date();
  if (date.toDateString() === now.toDateString()) return date.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" });
  return date.toLocaleDateString("zh-CN", { month: "numeric", day: "numeric" });
};

const connectionErrorLabels: Record<string, string> = {
  unauthorized: "Token 无效",
  forbidden: "权限不足",
  polling_conflict: "多实例冲突",
  rate_limited: "Telegram 限流",
  telegram_server: "Telegram 服务异常",
  telegram_api: "Telegram API 错误",
  timeout: "连接超时",
  network: "网络不可用",
  missing_credential: "凭据缺失",
  internal: "内部错误"
};

export function connectionDetail(bot: BotInfo): string {
  const details: string[] = [];
  if (bot.lastErrorKind && bot.status !== "online") {
    details.push(connectionErrorLabels[bot.lastErrorKind] ?? bot.lastErrorKind);
  }
  if (bot.nextRetryAt) details.push(`计划重试 ${timeText(bot.nextRetryAt)}`);
  if (bot.lastConnectedAt) details.push(`最近连接 ${timeText(bot.lastConnectedAt)}`);
  return details.join(" · ");
}

const sizeText = (bytes: number) => bytes >= 1024 ** 3
  ? `${(bytes / 1024 ** 3).toFixed(1)} GB`
  : bytes >= 1024 ** 2
    ? `${(bytes / 1024 ** 2).toFixed(1)} MB`
    : `${(bytes / 1024).toFixed(bytes >= 1024 ? 1 : 0)} KB`;

function App() {
  const [bots, setBots] = useState<BotInfo[]>([]);
  const [activeBotId, setActiveBotId] = useState<string>();
  const [conversations, setConversations] = useState<Conversation[]>([]);
  const [activeConversation, setActiveConversation] = useState<Conversation>();
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [conversationCursor, setConversationCursor] = useState<string>();
  const [messageCursor, setMessageCursor] = useState<string>();
  const [loadingPage, setLoadingPage] = useState(false);
  const [messageMatches, setMessageMatches] = useState<ChatMessage[]>([]);
  const [filter, setFilter] = useState("all");
  const [query, setQuery] = useState("");
  const [draft, setDraft] = useState("");
  const [showAttachmentMenu, setShowAttachmentMenu] = useState(false);
  const [replyTo, setReplyTo] = useState<ChatMessage>();
  const [mobilePane, setMobilePane] = useState<MobilePane>("bots");
  const [showAdd, setShowAdd] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const [notice, setNotice] = useState<string>();
  const [loading, setLoading] = useState(false);
  const [windowActive, setWindowActive] = useState(() => document.visibilityState === "visible" && document.hasFocus());
  const [messageListAtBottom, setMessageListAtBottom] = useState(false);
  const [notificationPermission, setNotificationPermission] = useState<NotificationPermission>();
  const [pendingNotificationRoute, setPendingNotificationRoute] = useState<NotificationRoute>();
  const [transfers, setTransfers] = useState<Record<string, TransferProgress>>({});
  const [narrowLayout, setNarrowLayout] = useState(() => window.innerWidth <= 760);
  const messageListRef = useRef<HTMLDivElement>(null);
  const lastMarkedReadRef = useRef<string | undefined>(undefined);
  const chatPaneVisible = isChatPaneVisible(narrowLayout, mobilePane, showSettings);

  const messageVirtualizer = useVirtualizer({
    count: messages.length,
    getScrollElement: () => messageListRef.current,
    estimateSize: () => 72,
    initialRect: { width: 800, height: 600 },
    overscan: 12,
    getItemKey: index => messages[index]?.id ?? index
  });

  const activeBot = bots.find(b => b.id === activeBotId);
  const shouldVirtualizeMessages = messages.length > 40;
  const filteredConversations = useMemo(() => conversations.filter(c => {
    const matchesType = filter === "all" || c.chatType === filter || (filter === "group" && c.chatType === "supergroup");
    const needle = query.trim().toLowerCase();
    return matchesType && (!needle || `${c.title} ${c.username ?? ""} ${c.lastMessagePreview ?? ""}`.toLowerCase().includes(needle));
  }), [conversations, filter, query]);

  const refreshBots = async () => {
    if (!api.isTauri()) {
      setBots([demoBot]); setActiveBotId("demo"); return;
    }
    const value = await api.listBots();
    setBots(value);
    setActiveBotId(current => current && value.some(b => b.id === current) ? current : value[0]?.id);
  };

  useEffect(() => { refreshBots().catch(showError); }, []);

  useEffect(() => {
    if (!api.isTauri()) return;
    api.notificationPermissionState().then(setNotificationPermission).catch(showError);
    const cleanups = [api.onNotificationAction(openNotificationRoute)];
    consumeNotificationRoute();
    // A paused Android WebView can miss the notification plugin's one-shot event.
    // Native route reads are destructive and cheap when no notification is pending.
    const routePoll = window.setInterval(consumeNotificationRoute, 2_000);
    return () => {
      window.clearInterval(routePoll);
      cleanups.forEach(cleanup => cleanup.then(unlisten => unlisten()));
    };
  }, []);

  useEffect(() => {
    const resumeConnections = () => {
      if (api.isTauri()) void api.resumeConnections().catch(() => undefined);
    };
    const updateWindowActive = () => {
      const visible = document.visibilityState === "visible";
      const active = visible && document.hasFocus();
      setWindowActive(active);
      // Android WebView can become visible before it reports document focus.
      // Route consumption is idempotent because the native command removes the extra.
      if (visible) {
        consumeNotificationRoute();
        resumeConnections();
      }
    };
    document.addEventListener("visibilitychange", updateWindowActive);
    window.addEventListener("focus", updateWindowActive);
    window.addEventListener("blur", updateWindowActive);
    window.addEventListener("online", resumeConnections);
    return () => {
      document.removeEventListener("visibilitychange", updateWindowActive);
      window.removeEventListener("focus", updateWindowActive);
      window.removeEventListener("blur", updateWindowActive);
      window.removeEventListener("online", resumeConnections);
    };
  }, []);

  useEffect(() => {
    const updateLayout = () => setNarrowLayout(window.innerWidth <= 760);
    window.addEventListener("resize", updateLayout);
    return () => window.removeEventListener("resize", updateLayout);
  }, []);

  useEffect(() => {
    if (!activeBotId) { setConversations([]); setConversationCursor(undefined); return; }
    setActiveConversation(undefined); setMessages([]);
    if (!api.isTauri()) { setConversations(demoConversations); setConversationCursor(undefined); return; }
    api.listConversations(activeBotId, "all").then(p => {
      setConversations(p.items);
      setConversationCursor(p.nextCursor);
    }).catch(showError);
  }, [activeBotId]);

  useEffect(() => {
    if (!pendingNotificationRoute || pendingNotificationRoute.botId !== activeBotId) return;
    const conversation = conversations.find(item => item.id === pendingNotificationRoute.conversationId);
    if (!conversation) return;
    selectConversation(conversation);
    setPendingNotificationRoute(undefined);
  }, [pendingNotificationRoute, activeBotId, conversations]);

  useEffect(() => {
    if (!api.isTauri()) return;
    const viewingLatest = windowActive && chatPaneVisible && messageListAtBottom;
    const sync = () => api.setUiContext(
      viewingLatest,
      viewingLatest ? activeConversation?.id : undefined
    ).catch(() => undefined);
    void sync();
    const timer = windowActive ? window.setInterval(sync, 15_000) : undefined;
    return () => { if (timer !== undefined) window.clearInterval(timer); };
  }, [windowActive, chatPaneVisible, messageListAtBottom, activeConversation?.id]);

  useEffect(() => {
    if (!activeConversation) return;
    lastMarkedReadRef.current = undefined;
    setMessageListAtBottom(false);
    if (!api.isTauri()) {
      setMessages(demoMessages.map(m => ({ ...m, conversationId: activeConversation.id })));
      setMessageCursor(undefined);
      window.requestAnimationFrame(() => window.requestAnimationFrame(() => {
        const element = messageListRef.current;
        if (element) element.scrollTop = element.scrollHeight;
        setMessageListAtBottom(true);
        applyUnreadChange({
          botId: activeConversation.botId,
          conversationId: activeConversation.id,
          conversationUnreadCount: 0,
          botUnreadCount: Math.max(0, (bots.find(bot => bot.id === activeConversation.botId)?.unreadCount ?? 0) - activeConversation.unreadCount)
        });
      }));
      return;
    }
    api.listMessages(activeConversation).then(p => {
      setMessages([...p.items].reverse());
      setMessageCursor(p.nextCursor);
      window.requestAnimationFrame(() => window.requestAnimationFrame(() => {
        const element = messageListRef.current;
        if (element) {
          element.scrollTop = element.scrollHeight;
          setMessageListAtBottom(true);
        }
      }));
    }).catch(showError);
  }, [activeConversation?.id]);

  useEffect(() => {
    if (!api.isTauri() || !activeConversation || !windowActive || !chatPaneVisible || !messageListAtBottom) return;
    const latestIncoming = [...messages].reverse().find(message => message.direction === "incoming");
    if (!latestIncoming || lastMarkedReadRef.current === latestIncoming.id) return;
    lastMarkedReadRef.current = latestIncoming.id;
    api.markRead(activeConversation, latestIncoming.id).then(applyUnreadChange).catch(error => {
      if (lastMarkedReadRef.current === latestIncoming.id) lastMarkedReadRef.current = undefined;
      showError(error);
    });
  }, [activeConversation?.id, messages, windowActive, chatPaneVisible, messageListAtBottom]);

  useEffect(() => {
    if (!api.isTauri() || !activeBotId || query.trim().length < 2) { setMessageMatches([]); return; }
    const timer = window.setTimeout(() => api.searchMessages(activeBotId, query.trim()).then(p => setMessageMatches(p.items)).catch(showError), 250);
    return () => window.clearTimeout(timer);
  }, [activeBotId, query]);

  useEffect(() => {
    if (!api.isTauri()) return;
    const cleanups: Array<Promise<() => void>> = [
      api.on<BotInfo>("bot_status_changed", updated => setBots(old => old.map(b => b.id === updated.id ? updated : b))),
      api.on<Conversation>("conversation_updated", updated => {
        if (updated.botId !== activeBotId) return;
        setConversations(old => [updated, ...old.filter(c => c.id !== updated.id)]);
      }),
      api.on<ChatMessage>("message_received", message => {
        if (message.conversationId === activeConversation?.id) {
          setMessages(old => old.some(m => m.id === message.id) ? old : [...old, message]);
        }
      }),
      api.on<ChatMessage>("message_delivery_changed", message => setMessages(old => {
        if (old.some(item => item.id === message.id)) {
          return old.map(item => item.id === message.id ? message : item);
        }
        return message.conversationId === activeConversation?.id ? [...old, message] : old;
      })),
      api.on<TransferProgress>("transfer_progress", progress => {
        setTransfers(old => ({ ...old, [progress.transferId]: progress }));
        if (progress.state !== "running") {
          window.setTimeout(() => setTransfers(old => {
            if (old[progress.transferId]?.state === "running") return old;
            const next = { ...old };
            delete next[progress.transferId];
            return next;
          }), 3000);
        }
      }),
      api.on<UnreadCountChanged>("unread_count_changed", applyUnreadChange)
    ];
    return () => { cleanups.forEach(p => p.then(fn => fn())); };
  }, [activeBotId, activeConversation?.id]);

  function showError(error: unknown) {
    setNotice(error instanceof Error ? error.message : String(error));
  }

  function applyUnreadChange(change: UnreadCountChanged) {
    setConversations(old => old.map(item => item.id === change.conversationId
      ? { ...item, unreadCount: change.conversationUnreadCount }
      : item));
    setBots(old => old.map(bot => bot.id === change.botId
      ? { ...bot, unreadCount: change.botUnreadCount }
      : bot));
    setActiveConversation(current => current?.id === change.conversationId
      ? { ...current, unreadCount: change.conversationUnreadCount }
      : current);
  }

  async function submitMessage(event: FormEvent) {
    event.preventDefault();
    const text = draft.trim();
    if (!text || !activeConversation || loading) return;
    setDraft(""); setLoading(true);
    const local: ChatMessage = {
      id: crypto.randomUUID(), conversationId: activeConversation.id, direction: "outgoing", kind: "text", text,
      sentAt: Date.now() / 1000, replyToMessageId: replyTo?.telegramMessageId, deliveryState: "pending", attachments: []
    };
    setMessages(old => [...old, local]); setReplyTo(undefined);
    try {
      if (!api.isTauri()) {
        await new Promise(resolve => setTimeout(resolve, 450));
        setMessages(old => old.map(m => m.id === local.id ? { ...m, deliveryState: "sent" } : m));
      } else {
        const sent = await api.sendMessage({ conversation: activeConversation, kind: "text", text, replyToMessageId: local.replyToMessageId });
        setMessages(old => [...old.filter(m => m.id !== local.id), sent]);
      }
    } catch (error) {
      setMessages(old => old.map(m => m.id === local.id ? { ...m, deliveryState: "failed", errorMessage: String(error) } : m));
    } finally { setLoading(false); }
  }

  async function attach(kind: MessageDraft["kind"]) {
    if (!activeConversation || !api.isTauri()) { setNotice("附件选择仅在安装版中可用"); return; }
    try {
      const filePath = await api.chooseAttachment(kind);
      if (!filePath) return;
      const sent = await api.sendMessage({ conversation: activeConversation, kind, filePath });
      setMessages(old => old.some(item => item.id === sent.id)
        ? old.map(item => item.id === sent.id ? sent : item)
        : [...old, sent]);
    }
    catch (error) { showError(error); }
  }

  async function retryMessage(message: ChatMessage) {
    const confirmUncertain = message.deliveryState === "uncertain";
    if (confirmUncertain && !window.confirm("Telegram 可能已经收到这条消息。再次发送可能产生重复消息，确定仍要重发吗？")) return;
    setMessages(old => old.map(item => item.id === message.id
      ? { ...item, deliveryState: "pending", errorMessage: undefined }
      : item));
    try {
      const updated = await api.retryFailedMessage(message.id, confirmUncertain);
      setMessages(old => old.map(item => item.id === updated.id ? updated : item));
    } catch (error) {
      setMessages(old => old.map(item => item.id === message.id ? message : item));
      showError(error);
    }
  }

  async function cancelTransfer(transferId: string) {
    try {
      if (!await api.cancelTransfer(transferId)) setNotice("传输任务已经结束");
    } catch (error) { showError(error); }
  }

  function selectBot(id: string) { setActiveBotId(id); setMobilePane("conversations"); }
  function selectConversation(item: Conversation) {
    setShowAttachmentMenu(false);
    setActiveConversation(item);
    setMobilePane("chat");
  }

  function openNotificationRoute(route: NotificationRoute) {
    setShowAdd(false);
    setShowSettings(false);
    setPendingNotificationRoute(route);
    setActiveBotId(route.botId);
    setMobilePane("conversations");
  }

  function consumeNotificationRoute() {
    if (!api.isTauri()) return;
    api.takeNotificationRoute().then(route => route && openNotificationRoute(route)).catch(showError);
  }

  async function enableNotifications() {
    try {
      const permission = await api.requestNotificationPermission();
      setNotificationPermission(permission);
      if (permission === "denied") setNotice("系统已拒绝通知权限，请在 Android 的应用设置中为 TeleFrame 开启通知");
    } catch (error) { showError(error); }
  }

  function updateMessageListPosition() {
    const element = messageListRef.current;
    if (!element) return;
    setMessageListAtBottom(element.scrollHeight - element.scrollTop - element.clientHeight <= 24);
  }

  async function loadMoreConversations() {
    if (!activeBotId || !conversationCursor || loadingPage) return;
    setLoadingPage(true);
    try {
      const page = await api.listConversations(activeBotId, "all", conversationCursor);
      setConversations(old => [...old, ...page.items.filter(item => !old.some(existing => existing.id === item.id))]);
      setConversationCursor(page.nextCursor);
    } catch (error) { showError(error); } finally { setLoadingPage(false); }
  }

  async function loadOlderMessages() {
    if (!activeConversation || !messageCursor || loadingPage) return;
    const viewport = messageListRef.current;
    const previousHeight = viewport?.scrollHeight ?? 0;
    const previousTop = viewport?.scrollTop ?? 0;
    setLoadingPage(true);
    try {
      const page = await api.listMessages(activeConversation, messageCursor);
      const older = [...page.items].reverse();
      setMessages(old => [...older, ...old.filter(item => !older.some(previous => previous.id === item.id))]);
      setMessageCursor(page.nextCursor);
      window.requestAnimationFrame(() => window.requestAnimationFrame(() => {
        if (viewport) viewport.scrollTop = previousTop + viewport.scrollHeight - previousHeight;
      }));
    } catch (error) { showError(error); } finally { setLoadingPage(false); }
  }

  async function resolveWebhook() {
    if (!activeBot || !window.confirm("将删除此 Bot 当前配置的 Webhook，并切换为本机 long polling。是否继续？")) return;
    try { await api.resolveWebhookConflict(activeBot.id); await refreshBots(); } catch (error) { showError(error); }
  }

  async function reconnectActiveBot() {
    if (!activeBot) return;
    try {
      await api.reconnectBot(activeBot.id);
      setNotice("已发起立即重连");
    } catch (error) { showError(error); }
  }

  return <div className="app-shell">
    <aside className={`bot-rail pane-${mobilePane}`}>
      <div className="brand"><div className="brand-mark"><MessageCircle size={20} /></div><span>TeleFrame</span></div>
      <div className="rail-label">BOTS</div>
      <div className="bot-list">
        {bots.map(bot => <button className={`bot-item ${bot.id === activeBotId ? "active" : ""}`} key={bot.id} onClick={() => selectBot(bot.id)}>
          <span className="avatar bot-avatar"><Bot size={20} /></span>
          <span className="bot-copy"><strong>{bot.displayName}</strong><small>@{bot.username}</small></span>
          <i className={`status-dot ${bot.status}`} title={statusLabels[bot.status]} />
          {bot.unreadCount > 0 && <b className="badge">{bot.unreadCount}</b>}
        </button>)}
      </div>
      <button className="add-bot" onClick={() => setShowAdd(true)}><Plus size={18} /> 添加 Bot</button>
      <button className="settings-button" onClick={() => setShowSettings(true)}><Settings size={18} /><span>设置</span></button>
    </aside>

    <section className={`conversation-pane pane-${mobilePane}`}>
      <header className="pane-header">
        <button className="mobile-back" onClick={() => setMobilePane("bots")}><ChevronLeft /></button>
        <div><h1>{activeBot?.displayName ?? "选择 Bot"}</h1><p><span className={`status-dot ${activeBot?.status ?? "stopped"}`} /> {activeBot ? statusLabels[activeBot.status] : "未连接"}</p></div>
        <button className="icon-button" aria-label="菜单"><MoreHorizontal /></button>
      </header>
      {activeBot?.status === "webhook_conflict" && <div className="status-banner"><CircleAlert size={17}/><span>检测到 Webhook，当前不能拉取消息。</span><button onClick={resolveWebhook}>解除</button></div>}
      {activeBot?.status === "polling_conflict" && <div className="status-banner danger"><CircleAlert size={17}/><span>同一 token 正被另一个实例使用。</span></div>}
      {activeBot?.status === "offline" && <div className="status-banner"><CircleAlert size={17}/><span>{connectionDetail(activeBot) || activeBot.statusMessage || "连接暂时不可用"}</span><button onClick={reconnectActiveBot}>立即重连</button></div>}
      {bots.length > 0 && notificationPermission && notificationPermission !== "granted" && <div className="status-banner notification-banner"><Bell size={17}/><span>开启系统通知后，离开当前会话时可及时看到新消息。</span><button onClick={enableNotifications}>开启</button></div>}
      <div className="search-box"><Search size={17} /><input value={query} onChange={e => setQuery(e.target.value)} placeholder="搜索会话和消息" /></div>
      <div className="filters">
        {[['all','全部'],['private','私聊'],['group','群组'],['channel','频道']].map(([value,label]) => <button className={filter === value ? "active" : ""} onClick={() => setFilter(value)} key={value}>{label}</button>)}
      </div>
      <div className="conversation-list">
        {!activeBot && <Empty icon={<Bot />} title="还没有 Bot" copy="添加 Bot token 后开始接收消息" />}
        {activeBot && filteredConversations.length === 0 && <Empty icon={<Archive />} title="暂无会话" copy="用户向 Bot 发消息后会出现在这里" />}
        {filteredConversations.map(item => <button key={item.id} className={`conversation-item ${item.id === activeConversation?.id ? "active" : ""}`} onClick={() => selectConversation(item)}>
          <span className={`avatar chat-avatar ${item.chatType}`}>{item.title.slice(0, 1).toUpperCase()}</span>
          <span className="conversation-copy"><span><strong>{item.title}</strong><time>{timeText(item.lastMessageAt)}</time></span><span><small>{item.lastMessagePreview || "新会话"}</small>{item.unreadCount > 0 && <b className="badge">{item.unreadCount}</b>}</span></span>
        </button>)}
        {conversationCursor && <button className="load-more" onClick={loadMoreConversations} disabled={loadingPage}>{loadingPage ? "加载中…" : "加载更多会话"}</button>}
        {messageMatches.length > 0 && <div className="search-results"><b>消息结果</b>{messageMatches.map(message => {
          const conversation = conversations.find(c => c.id === message.conversationId);
          return <button key={message.id} disabled={!conversation} onClick={() => conversation && selectConversation(conversation)}><Search size={14}/><span>{message.text || `[${message.kind}]`}<small>{conversation?.title || "历史会话"} · {timeText(message.sentAt)}</small></span></button>;
        })}</div>}
      </div>
    </section>

    <main className={`chat-pane pane-${mobilePane}`}>
      {!activeConversation ? <Empty icon={<MessageCircle />} title="选择一个会话" copy="在左侧选择联系人、群组或频道开始回复" /> : <>
        <header className="chat-header">
          <button className="mobile-back" onClick={() => setMobilePane("conversations")}><ChevronLeft /></button>
          <span className={`avatar chat-avatar ${activeConversation.chatType}`}>{activeConversation.title.slice(0, 1)}</span>
          <div><h2>{activeConversation.title}</h2><p>{activeConversation.chatType === "private" ? `@${activeConversation.username ?? "Telegram 用户"}` : activeConversation.chatType}</p></div>
          <button className="icon-button"><MoreHorizontal /></button>
        </header>
        <div className="message-list" ref={messageListRef} onScroll={updateMessageListPosition}>
          {messageCursor && <button className="load-more message-page" onClick={loadOlderMessages} disabled={loadingPage}>{loadingPage ? "加载中…" : "加载更早消息"}</button>}
          <div className="day-divider"><span>今天</span></div>
          {!shouldVirtualizeMessages && messages.map(message => <MessageBubble key={message.id} message={message} transfers={transfers} onReply={() => setReplyTo(message)} onOpen={id => api.openAttachment(id).catch(showError)} onRetry={() => retryMessage(message)} onCancelTransfer={cancelTransfer} />)}
          {shouldVirtualizeMessages && <div className="message-virtual-space" style={{ height: `${messageVirtualizer.getTotalSize()}px` }}>
              {messageVirtualizer.getVirtualItems().map(row => {
                const message = messages[row.index];
                return <div
                  className="virtual-message"
                  data-index={row.index}
                  key={message.id}
                  ref={messageVirtualizer.measureElement}
                  style={{ transform: `translateY(${row.start}px)` }}
                ><MessageBubble message={message} transfers={transfers} onReply={() => setReplyTo(message)} onOpen={id => api.openAttachment(id).catch(showError)} onRetry={() => retryMessage(message)} onCancelTransfer={cancelTransfer} /></div>;
              })}
            </div>}
        </div>
        <form className="composer" onSubmit={submitMessage}>
          {replyTo && <div className="reply-preview"><span><b>回复 {replyTo.senderName ?? "自己"}</b>{replyTo.text || `[${replyTo.kind}]`}</span><button type="button" onClick={() => setReplyTo(undefined)}><X size={16}/></button></div>}
          {showAttachmentMenu && <div className="attachment-menu" role="menu" aria-label="选择附件类型">
            <button type="button" role="menuitem" onClick={() => { setShowAttachmentMenu(false); void attach("document"); }}><FileText />文件</button>
            <button type="button" role="menuitem" onClick={() => { setShowAttachmentMenu(false); void attach("photo"); }}><Image />图片</button>
            <button type="button" role="menuitem" onClick={() => { setShowAttachmentMenu(false); void attach("video"); }}><Video />视频</button>
            <button type="button" role="menuitem" onClick={() => { setShowAttachmentMenu(false); void attach("voice"); }}><Music />音频</button>
          </div>}
          <div className="compose-row">
            <button type="button" className="icon-button attach-main" title="选择附件" aria-label="选择附件" aria-expanded={showAttachmentMenu} onClick={() => setShowAttachmentMenu(value => !value)}><Paperclip /></button>
            <textarea value={draft} onChange={e => setDraft(e.target.value)} onKeyDown={e => { if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); e.currentTarget.form?.requestSubmit(); } }} placeholder="输入消息…" rows={1} />
            <div className="quick-attach"><button type="button" onClick={() => attach("photo")} title="图片"><Image /></button><button type="button" onClick={() => attach("video")} title="视频"><Video /></button></div>
            <button className="send-button" disabled={!draft.trim() || loading} aria-label="发送"><Send size={19} /></button>
          </div>
          <small>Enter 发送 · Shift + Enter 换行</small>
        </form>
      </>}
    </main>

    {showAdd && <AddBotModal onClose={() => setShowAdd(false)} onAdded={bot => { setBots(old => [...old.filter(b => b.id !== bot.id), bot]); setActiveBotId(bot.id); setShowAdd(false); }} />}
    {showSettings && <SettingsModal bots={bots} notificationPermission={notificationPermission} onEnableNotifications={enableNotifications} onBotsChanged={refreshBots} onClose={() => setShowSettings(false)} onNotice={setNotice} />}
    {notice && <div className="toast"><CircleAlert size={18}/><span>{notice}</span><button onClick={() => setNotice(undefined)}><X size={16}/></button></div>}
  </div>;
}

function Empty({ icon, title, copy }: { icon: React.ReactNode; title: string; copy: string }) {
  return <div className="empty-state"><div>{icon}</div><h3>{title}</h3><p>{copy}</p></div>;
}

export type MediaPreviewType = "image" | "video" | "audio";

export function mediaPreviewType(file: Attachment): MediaPreviewType | undefined {
  const mime = file.mimeType?.toLowerCase() ?? "";
  if (file.kind === "photo" || mime.startsWith("image/")) return "image";
  if (file.kind === "video" || file.kind === "animation" || mime.startsWith("video/")) return "video";
  if (file.kind === "voice" || file.kind === "audio" || mime.startsWith("audio/")) return "audio";
  return undefined;
}

const AUTO_IMAGE_PREVIEW_LIMIT = 5 * 1024 * 1024;
const autoPreviewAttempts = new Set<string>();
const preparedAttachments = new Map<string, Attachment>();
const previewPreparationPromises = new Map<string, Promise<Attachment>>();
const MEDIA_POSITION_STORAGE_KEY = "teleframe.media-positions.v1";
const MEDIA_POSITION_LIMIT = 200;

interface StoredMediaPosition {
  seconds: number;
  updatedAt: number;
}

function storedMediaPositions(): Record<string, StoredMediaPosition> {
  try {
    const value = JSON.parse(localStorage.getItem(MEDIA_POSITION_STORAGE_KEY) ?? "{}");
    return value && typeof value === "object" ? value as Record<string, StoredMediaPosition> : {};
  } catch {
    return {};
  }
}

export function mediaPlaybackPosition(attachmentId: string): number {
  const value = storedMediaPositions()[attachmentId]?.seconds;
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : 0;
}

export function rememberMediaPlaybackPosition(attachmentId: string, seconds: number): void {
  try {
    const positions = storedMediaPositions();
    if (!Number.isFinite(seconds) || seconds <= 0) {
      delete positions[attachmentId];
    } else {
      positions[attachmentId] = { seconds, updatedAt: Date.now() };
    }
    const entries = Object.entries(positions)
      .sort(([, left], [, right]) => right.updatedAt - left.updatedAt)
      .slice(0, MEDIA_POSITION_LIMIT);
    localStorage.setItem(MEDIA_POSITION_STORAGE_KEY, JSON.stringify(Object.fromEntries(entries)));
  } catch {
    // Playback position is best-effort and must never break media controls.
  }
}

export function prepareAttachmentOnce(
  attachmentId: string,
  force: boolean,
  loader: (id: string) => Promise<Attachment>
): Promise<Attachment> {
  const cached = preparedAttachments.get(attachmentId);
  if (!force && cached?.localPath) return Promise.resolve(cached);
  const pending = previewPreparationPromises.get(attachmentId);
  if (pending) return pending;
  const request = loader(attachmentId).then(attachment => {
    preparedAttachments.set(attachment.id, attachment);
    return attachment;
  }).finally(() => previewPreparationPromises.delete(attachmentId));
  previewPreparationPromises.set(attachmentId, request);
  return request;
}

interface MediaAttachmentProps {
  file: Attachment;
  transfer?: TransferProgress;
  onOpen: (id: string) => void;
  onCancelTransfer: (id: string) => void;
  prepare?: (id: string) => Promise<Attachment>;
  sourceForPath?: (path: string) => string;
}

export function MediaAttachment({
  file,
  transfer,
  onOpen,
  onCancelTransfer,
  prepare = api.prepareAttachment,
  sourceForPath = convertFileSrc
}: MediaAttachmentProps) {
  const [attachment, setAttachment] = useState(() => preparedAttachments.get(file.id) ?? file);
  const [preparing, setPreparing] = useState(false);
  const [previewError, setPreviewError] = useState<string>();
  const [mediaFailed, setMediaFailed] = useState(false);
  const [sourceRevision, setSourceRevision] = useState(0);
  const [lightboxOpen, setLightboxOpen] = useState(false);
  const mounted = useRef(true);
  const lastPositionWrite = useRef(0);
  const previewType = mediaPreviewType(attachment);
  const sourceBase = attachment.localPath ? sourceForPath(attachment.localPath) : undefined;
  const source = sourceBase
    ? `${sourceBase}${sourceBase.includes("?") ? "&" : "?"}teleframe-preview=${sourceRevision}`
    : undefined;
  const running = preparing || transfer?.state === "running";

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  useEffect(() => {
    if (file.localPath) preparedAttachments.set(file.id, file);
    if (file.localPath && file.localPath !== attachment.localPath) setAttachment(file);
  }, [file, attachment.localPath]);

  useEffect(() => {
    if (!attachment.localPath || !api.isTauri()) return;
    const leaseId = crypto.randomUUID();
    let disposed = false;
    let acquired = false;
    api.acquireAttachmentPreview(attachment.id, leaseId).then(() => {
      acquired = true;
      if (disposed) void api.releaseAttachmentPreview(leaseId).catch(() => undefined);
    }).catch(error => {
      if (!disposed && mounted.current) {
        preparedAttachments.delete(attachment.id);
        setPreviewError(error instanceof Error ? error.message : String(error));
        setMediaFailed(true);
      }
    });
    return () => {
      disposed = true;
      if (acquired) void api.releaseAttachmentPreview(leaseId).catch(() => undefined);
    };
  }, [attachment.id, attachment.localPath]);

  useEffect(() => {
    if (!lightboxOpen) return;
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key === "Escape") setLightboxOpen(false);
    };
    window.addEventListener("keydown", closeOnEscape);
    return () => window.removeEventListener("keydown", closeOnEscape);
  }, [lightboxOpen]);

  const loadPreview = useCallback(async (force = false) => {
    if ((!force && attachment.localPath) || running || !api.isTauri()) return;
    setPreviewError(undefined);
    setMediaFailed(false);
    setPreparing(true);
    try {
      const ready = await prepareAttachmentOnce(attachment.id, force, prepare);
      if (mounted.current) {
        setAttachment(ready);
        setPreviewError(undefined);
        setMediaFailed(false);
        setSourceRevision(value => value + 1);
      }
    } catch (error) {
      if (mounted.current) setPreviewError(error instanceof Error ? error.message : String(error));
    } finally {
      if (mounted.current) setPreparing(false);
    }
  }, [attachment.id, attachment.localPath, prepare, running]);

  useEffect(() => {
    const autoLoad = previewType === "image"
      && !source
      && api.isTauri()
      && (attachment.fileSize === undefined || attachment.fileSize <= AUTO_IMAGE_PREVIEW_LIMIT)
      && !autoPreviewAttempts.has(attachment.id);
    if (!autoLoad) return;
    autoPreviewAttempts.add(attachment.id);
    void loadPreview();
  }, [attachment.fileSize, attachment.id, loadPreview, previewType, source]);

  const defaultTitle = previewType
    ? ({ image: "图片", video: "视频", audio: "音频" } as const)[previewType]
    : attachment.kind;
  const title = attachment.fileName || defaultTitle;
  const detail = attachment.fileSize ? sizeText(attachment.fileSize) : undefined;
  const previewFailed = () => {
    setMediaFailed(true);
    setPreviewError("当前 WebView 无法预览此媒体格式，可重试或使用系统应用打开");
  };
  const restorePlaybackPosition = (event: React.SyntheticEvent<HTMLMediaElement>) => {
    const media = event.currentTarget;
    const remembered = mediaPlaybackPosition(attachment.id);
    if (remembered > 0 && Number.isFinite(media.duration) && remembered < media.duration - 1) {
      media.currentTime = remembered;
    }
  };
  const persistPlaybackPosition = (event: React.SyntheticEvent<HTMLMediaElement>, immediate = false) => {
    const now = Date.now();
    if (!immediate && now - lastPositionWrite.current < 2_000) return;
    lastPositionWrite.current = now;
    rememberMediaPlaybackPosition(attachment.id, event.currentTarget.currentTime);
  };
  const clearPlaybackPosition = () => rememberMediaPlaybackPosition(attachment.id, 0);

  if (!previewType) {
    return <div className="attachment-transfer">
      <button className="attachment" disabled={transfer?.state === "running"} onClick={() => onOpen(attachment.id)}>
        <FileText />
        <span><b>{title}</b><small>{detail || (attachment.downloadState === "remote" ? "点击下载" : "")}</small></span>
      </button>
      {transfer && <TransferStatus progress={transfer} onCancel={onCancelTransfer} />}
    </div>;
  }

  if (!source) {
    const Icon = previewType === "image" ? Image : previewType === "video" ? Video : Music;
    return <div className="attachment-transfer media-placeholder">
      <button className="attachment" disabled={running} onClick={() => void loadPreview()}>
        {running ? <Download className="media-loading" /> : <Icon />}
        <span><b>{title}</b><small>{running ? "正在准备预览…" : previewError ? "预览失败，点击重试" : `${detail ? `${detail} · ` : ""}点击加载预览`}</small></span>
      </button>
      {transfer && <TransferStatus progress={transfer} onCancel={onCancelTransfer} />}
      {previewError && <small className="media-error">{previewError}</small>}
    </div>;
  }

  return <div className={`attachment-transfer media-preview ${previewType}`} onDoubleClick={event => event.stopPropagation()}>
    {!mediaFailed && previewType === "image" && <button type="button" className="image-preview-button" onClick={() => setLightboxOpen(true)} aria-label={`查看大图：${title}`}>
      <img src={source} alt={title} loading="lazy" onError={previewFailed} />
      <span><Maximize2 /> 查看大图</span>
    </button>}
    {!mediaFailed && previewType === "video" && <video src={source} controls playsInline preload="metadata" onLoadedMetadata={restorePlaybackPosition} onTimeUpdate={persistPlaybackPosition} onPause={event => persistPlaybackPosition(event, true)} onEnded={clearPlaybackPosition} onError={previewFailed}>当前设备不支持视频预览。</video>}
    {!mediaFailed && previewType === "audio" && <div className="audio-preview"><Music /><div><b>{title}</b>{detail && <small>{detail}</small>}</div><audio src={source} controls preload="metadata" onLoadedMetadata={restorePlaybackPosition} onTimeUpdate={persistPlaybackPosition} onPause={event => persistPlaybackPosition(event, true)} onEnded={clearPlaybackPosition} onError={previewFailed}>当前设备不支持音频预览。</audio></div>}
    {mediaFailed && <div className="media-fallback">
      <CircleAlert />
      <span><b>无法在应用内预览</b><small>可能是缓存已清理，或当前设备不支持该媒体编码。</small></span>
      <div><button type="button" onClick={() => void loadPreview(true)}><RefreshCw /> 重试</button><button type="button" onClick={() => onOpen(attachment.id)}><ExternalLink /> 系统打开</button></div>
    </div>}
    <div className="media-meta">
      <span><b>{title}</b>{detail && <small>{detail}</small>}</span>
      <button type="button" onClick={() => onOpen(attachment.id)}><ExternalLink /> 系统打开</button>
    </div>
    {previewError && <small className="media-error">{previewError}</small>}
    {transfer && <TransferStatus progress={transfer} onCancel={onCancelTransfer} />}
    {lightboxOpen && previewType === "image" && createPortal(
      <div className="media-lightbox" role="dialog" aria-modal="true" aria-label={`图片预览：${title}`} onClick={() => setLightboxOpen(false)}>
        <button type="button" className="lightbox-close" aria-label="关闭图片预览" onClick={() => setLightboxOpen(false)}><X /></button>
        <img src={source} alt={title} onClick={event => event.stopPropagation()} />
        <button type="button" className="lightbox-open" onClick={event => { event.stopPropagation(); onOpen(attachment.id); }}><ExternalLink /> 使用系统应用打开</button>
      </div>,
      document.body
    )}
  </div>;
}

function MessageBubble({ message, transfers, onReply, onOpen, onRetry, onCancelTransfer }: { message: ChatMessage; transfers: Record<string, TransferProgress>; onReply: () => void; onOpen: (id: string) => void; onRetry: () => void; onCancelTransfer: (id: string) => void }) {
  const upload = transfers[`upload:${message.id}`];
  return <div className={`message-row ${message.direction}`}>
    <div className={`message-bubble ${message.deliveryState}`} onDoubleClick={onReply}>
      {message.direction === "incoming" && message.senderName && <b className="sender-name">{message.senderName}</b>}
      {message.attachments.map(file => {
        const download = transfers[`download:${file.id}`];
        return <MediaAttachment file={file} transfer={download} onOpen={onOpen} onCancelTransfer={onCancelTransfer} key={file.id} />;
      })}
      {upload && <TransferStatus progress={upload} onCancel={onCancelTransfer} />}
      {message.text && <p>{message.text}</p>}
      <footer><time>{timeText(message.sentAt)}</time>{message.editedAt && <span>已编辑</span>}{message.direction === "outgoing" && <span className={`delivery ${message.deliveryState}`} title={message.deliveryState === "sent" ? "已发送到 Telegram；Bot API 不提供对方已读回执" : undefined}>{message.deliveryState === "sent" ? "✓" : message.deliveryState === "pending" ? "…" : message.deliveryState === "uncertain" ? "?" : "!"}</span>}</footer>
      {(message.deliveryState === "failed" || message.deliveryState === "uncertain") && <div className="message-recovery"><small className="message-error">{message.errorMessage || (message.deliveryState === "uncertain" ? "发送结果不确定，请勿盲目重发" : "发送失败")}</small><button type="button" onClick={onRetry}>{message.deliveryState === "uncertain" ? "确认重发" : "重试"}</button></div>}
    </div>
  </div>;
}

export function TransferStatus({ progress, onCancel }: { progress: TransferProgress; onCancel: (id: string) => void }) {
  const percent = progress.totalBytes > 0
    ? Math.min(100, Math.round(progress.transferredBytes * 100 / progress.totalBytes))
    : 0;
  const label = progress.state === "running"
    ? `${progress.direction === "upload" ? "上传" : "下载"} ${progress.totalBytes > 0 ? `${percent}%` : "准备中"}`
    : progress.state === "completed" ? "传输完成"
      : progress.state === "cancelled" ? "已取消"
        : "传输失败";
  return <div className={`transfer-status ${progress.state}`}>
    <div><span>{label}</span><small>{sizeText(progress.transferredBytes)} / {progress.totalBytes > 0 ? sizeText(progress.totalBytes) : "未知"}</small></div>
    <progress max={progress.totalBytes || 1} value={progress.transferredBytes} aria-label={label} />
    {progress.state === "running" && <button type="button" onClick={() => onCancel(progress.transferId)}>取消</button>}
  </div>;
}

function AddBotModal({ onClose, onAdded }: { onClose: () => void; onAdded: (bot: BotInfo) => void }) {
  const [token, setToken] = useState(""); const [error, setError] = useState(""); const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState("将先验证 Bot 身份和 Webhook，再安全保存 Token");
  useEffect(() => {
    if (!api.isTauri()) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    api.on<string>("bot_add_progress", value => setProgress(value)).then(cleanup => {
      if (disposed) cleanup(); else unlisten = cleanup;
    });
    return () => { disposed = true; unlisten?.(); };
  }, []);
  async function submit(event: FormEvent) {
    event.preventDefault(); setError(""); setProgress("正在校验 Token 格式…"); setBusy(true);
    try {
      if (!api.isTauri()) throw new Error("浏览器预览模式不能连接 Telegram，请运行 Tauri 安装版");
      onAdded(await api.addBot(token.trim()));
    } catch (e) { setError(String(e)); setProgress("验证未完成，请检查提示后重试"); } finally { setBusy(false); }
  }
  return <div className="modal-backdrop" onMouseDown={e => e.target === e.currentTarget && onClose()}><form className="modal" onSubmit={submit}>
    <div className="modal-title"><div className="brand-mark"><Bot /></div><div><h2>添加 Telegram Bot</h2><p>Token 将安全保存在系统凭据库中</p></div><button type="button" onClick={onClose}><X /></button></div>
    <label>Bot Token<input autoFocus type="password" autoComplete="off" value={token} onChange={e => setToken(e.target.value)} placeholder="123456789:AAH…" /></label>
    <p className="field-help">{busy ? progress : "从 Telegram 的 @BotFather 获取。TeleFrame 不会把 token 写入聊天数据库或日志。"}</p>
    {error && <div className="form-error"><CircleAlert size={17}/>{error}</div>}
    <div className="modal-actions"><button type="button" className="secondary" onClick={onClose}>取消</button><button className="primary" disabled={!token.trim() || busy}>{busy ? "验证中…" : "验证并添加"}</button></div>
  </form></div>;
}

function SettingsModal({ bots, notificationPermission, onEnableNotifications, onBotsChanged, onClose, onNotice }: { bots: BotInfo[]; notificationPermission?: NotificationPermission; onEnableNotifications: () => Promise<void>; onBotsChanged: () => Promise<void>; onClose: () => void; onNotice: (v: string) => void }) {
  const [storage, setStorage] = useState<StorageStats>();
  const [reconnectingBotId, setReconnectingBotId] = useState<string>();
  const refreshStorage = () => api.isTauri() ? api.storageStats().then(setStorage).catch(error => onNotice(String(error))) : Promise.resolve();
  useEffect(() => { void refreshStorage(); }, []);
  async function run(action: () => Promise<unknown>, success: string) { try { await action(); onNotice(success); } catch (e) { onNotice(String(e)); } }
  async function toggle(bot: BotInfo) { await run(() => api.setBotEnabled(bot.id, !bot.enabled), bot.enabled ? "Bot 已停止" : "Bot 已启动"); await onBotsChanged(); }
  async function reconnect(bot: BotInfo) {
    setReconnectingBotId(bot.id);
    try {
      await api.reconnectBot(bot.id);
      onNotice("已发起立即重连");
      await onBotsChanged();
    } catch (error) { onNotice(String(error)); }
    finally { setReconnectingBotId(undefined); }
  }
  async function remove(bot: BotInfo) { if (!window.confirm(`删除 ${bot.displayName} 及其全部本地聊天记录？此操作不可恢复。`)) return; await run(() => api.removeBot(bot.id, true), "Bot 及本地数据已删除"); await onBotsChanged(); }
  async function changeCacheLimit(bytes: number) { await run(() => api.setMediaCacheLimit(bytes), "媒体缓存上限已更新"); await refreshStorage(); }
  async function clearCache() { await run(api.clearMediaCache, "媒体缓存已清理"); await refreshStorage(); }
  return <div className="modal-backdrop"><div className="modal settings-modal">
    <div className="modal-title"><div><h2>本地数据</h2><p>备份不包含 Bot token</p></div><button onClick={onClose}><X /></button></div>
    {bots.map(bot => <div className="setting-row bot-setting" key={bot.id}><Bot/><span><b>{bot.displayName}</b><small>@{bot.username} · {statusLabels[bot.status]}</small>{connectionDetail(bot) && <small>{connectionDetail(bot)}</small>}</span>{bot.enabled && (bot.status === "offline" || bot.status === "connecting") && <button className="reconnect" disabled={reconnectingBotId === bot.id} onClick={() => reconnect(bot)}><RefreshCw />{reconnectingBotId === bot.id ? "重连中" : "重连"}</button>}<button onClick={() => toggle(bot)}>{bot.enabled ? "停止" : "启动"}</button><button className="delete" onClick={() => remove(bot)}>删除</button></div>)}
    <button className="setting-row" onClick={onEnableNotifications} disabled={notificationPermission === "granted"}><Bell/><span><b>新消息通知</b><small>{notificationPermission === "granted" ? "已开启；当前正在查看的会话不会重复通知" : notificationPermission === "denied" ? "已被系统拒绝，请在系统应用设置中开启" : "点击后请求系统通知权限"}</small></span></button>
    <button className="setting-row" onClick={() => run(api.exportBackup, "备份已导出")}><Archive/><span><b>导出备份</b><small>导出消息、会话和设置</small></span></button>
    <button className="setting-row" onClick={() => run(() => api.importBackup("merge"), "备份已合并，请重启应用")}><Archive/><span><b>合并备份</b><small>保留当前数据并导入备份中的新记录</small></span></button>
    <button className="setting-row danger" onClick={() => window.confirm("覆盖恢复会清除当前聊天数据和本机 Bot 凭据，且不可撤销。是否继续？") && run(() => api.importBackup("replace"), "备份已覆盖恢复，请重新添加 Bot token 并重启应用")}><Archive/><span><b>覆盖恢复</b><small>清除当前数据后恢复；备份不包含 token</small></span></button>
    {storage && <label className="setting-row"><Settings/><span><b>媒体缓存上限</b><small>媒体 {sizeText(storage.mediaBytes)} · 数据库 {sizeText(storage.databaseBytes)} · 备份 {sizeText(storage.backupBytes)} · 待发送 {sizeText(storage.outboxBytes)}</small></span><select value={storage.cacheLimitBytes} onChange={event => changeCacheLimit(Number(event.target.value))}><option value={256 * 1024 ** 2}>256 MB</option><option value={1024 ** 3}>1 GB</option><option value={5 * 1024 ** 3}>5 GB</option></select></label>}
    <button className="setting-row danger" onClick={clearCache}><Trash2/><span><b>清理媒体缓存</b><small>不会删除消息、备份或待发送附件</small></span></button>
  </div></div>;
}

export default App;
