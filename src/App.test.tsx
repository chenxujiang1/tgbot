import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import App, { connectionDetail, isChatPaneVisible, MediaAttachment, mediaPlaybackPosition, mediaPreviewType, prepareAttachmentOnce, rememberMediaPlaybackPosition, TransferStatus } from "./App";
import type { Attachment } from "./types";

describe("chat pane visibility", () => {
  it("only treats the narrow chat pane as visible when it is actually on screen", () => {
    expect(isChatPaneVisible(true, "chat", false)).toBe(true);
    expect(isChatPaneVisible(true, "conversations", false)).toBe(false);
    expect(isChatPaneVisible(true, "bots", false)).toBe(false);
    expect(isChatPaneVisible(true, "chat", true)).toBe(false);
    expect(isChatPaneVisible(false, "conversations", false)).toBe(true);
  });
});

describe("connection health", () => {
  it("renders actionable retry and last-success metadata", () => {
    const detail = connectionDetail({
      id: "bot",
      telegramBotId: 1,
      username: "bot",
      displayName: "Bot",
      enabled: true,
      status: "offline",
      lastConnectedAt: 1_700_000_000,
      lastErrorKind: "timeout",
      nextRetryAt: 1_700_000_030,
      unreadCount: 0
    });
    expect(detail).toContain("连接超时");
    expect(detail).toContain("计划重试");
    expect(detail).toContain("最近连接");
  });
});

describe("media previews", () => {
  const readyPhoto: Attachment = {
    id: "photo-1",
    kind: "photo",
    fileName: "receipt.jpg",
    mimeType: "image/jpeg",
    fileSize: 2048,
    localPath: "C:\\TeleFrame\\media\\receipt.jpg",
    downloadState: "ready"
  };

  it("classifies image, video and audio attachments without treating documents as media", () => {
    expect(mediaPreviewType(readyPhoto)).toBe("image");
    expect(mediaPreviewType({ ...readyPhoto, kind: "video", mimeType: "video/mp4" })).toBe("video");
    expect(mediaPreviewType({ ...readyPhoto, kind: "voice", mimeType: "audio/ogg" })).toBe("audio");
    expect(mediaPreviewType({ ...readyPhoto, kind: "document", mimeType: "application/pdf" })).toBeUndefined();
  });

  it("renders an inline image and opens a dismissible large-image viewer", () => {
    render(<MediaAttachment
      file={readyPhoto}
      onOpen={vi.fn()}
      onCancelTransfer={vi.fn()}
      sourceForPath={() => "blob:teleframe-photo"}
    />);

    expect(screen.getByRole("img", { name: "receipt.jpg" })).toHaveAttribute("src", "blob:teleframe-photo?teleframe-preview=0");
    fireEvent.click(screen.getByRole("button", { name: "查看大图：receipt.jpg" }));
    expect(screen.getByRole("dialog", { name: "图片预览：receipt.jpg" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "关闭图片预览" }));
    expect(screen.queryByRole("dialog", { name: "图片预览：receipt.jpg" })).not.toBeInTheDocument();
  });

  it("stores playback position locally and clears it after completion", () => {
    localStorage.clear();
    rememberMediaPlaybackPosition("voice-1", 12.5);
    expect(mediaPlaybackPosition("voice-1")).toBe(12.5);
    rememberMediaPlaybackPosition("voice-1", 0);
    expect(mediaPlaybackPosition("voice-1")).toBe(0);
  });

  it("offers retry and system-open fallback when inline decoding fails", () => {
    render(<MediaAttachment
      file={readyPhoto}
      onOpen={vi.fn()}
      onCancelTransfer={vi.fn()}
      sourceForPath={() => "blob:broken-photo"}
    />);

    fireEvent.error(screen.getByRole("img", { name: "receipt.jpg" }));
    expect(screen.getByText("无法在应用内预览")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /重试/ })).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: /系统打开/ }).length).toBeGreaterThan(0);
  });

  it("deduplicates concurrent preparation across virtualized remounts", async () => {
    const attachment = { ...readyPhoto, id: "deduplicated-photo" };
    const loader = vi.fn(async () => attachment);
    const [first, second] = await Promise.all([
      prepareAttachmentOnce(attachment.id, false, loader),
      prepareAttachmentOnce(attachment.id, false, loader)
    ]);

    expect(loader).toHaveBeenCalledTimes(1);
    expect(first).toEqual(attachment);
    expect(second).toEqual(attachment);
  });
});

describe("TeleFrame workspace", () => {
  it("renders the local demo and opens a conversation", async () => {
    render(<App />);
    expect(screen.getByText("TeleFrame")).toBeInTheDocument();
    const conversation = (await screen.findByText("Lin Chen")).closest("button")!;
    fireEvent.click(conversation);
    expect(await screen.findByText("你好，我登录时遇到了问题。")).toBeInTheDocument();
    expect(screen.getByPlaceholderText("输入消息…")).toBeInTheDocument();
    await waitFor(() => expect(within(conversation).queryByText("2")).not.toBeInTheDocument());
    expect(screen.getByTitle("已发送到 Telegram；Bot API 不提供对方已读回执")).toHaveTextContent("✓");
    expect(screen.queryByText("✓✓")).not.toBeInTheDocument();
  });

  it("exposes every attachment type from the composer menu", async () => {
    render(<App />);
    fireEvent.click((await screen.findByText("Lin Chen")).closest("button")!);
    fireEvent.click(screen.getByRole("button", { name: "选择附件" }));
    const menu = screen.getByRole("menu", { name: "选择附件类型" });
    expect(within(menu).getByRole("menuitem", { name: /文件/ })).toBeInTheDocument();
    expect(within(menu).getByRole("menuitem", { name: /图片/ })).toBeInTheDocument();
    expect(within(menu).getByRole("menuitem", { name: /视频/ })).toBeInTheDocument();
    expect(within(menu).getByRole("menuitem", { name: /音频/ })).toBeInTheDocument();
  });

  it("filters channel conversations", async () => {
    render(<App />);
    await screen.findByText("产品反馈群");
    fireEvent.click(screen.getByRole("button", { name: "频道" }));
    expect(await screen.findByText("产品公告")).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByText("产品反馈群")).not.toBeInTheDocument());
  });

  it("shows byte progress and exposes explicit transfer cancellation", () => {
    const cancel = vi.fn();
    render(<TransferStatus progress={{
      transferId: "upload:message-1",
      direction: "upload",
      messageId: "message-1",
      transferredBytes: 512 * 1024,
      totalBytes: 1024 * 1024,
      state: "running"
    }} onCancel={cancel} />);

    expect(screen.getByText("上传 50%")).toBeInTheDocument();
    expect(screen.getByRole("progressbar")).toHaveAttribute("value", String(512 * 1024));
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    expect(cancel).toHaveBeenCalledWith("upload:message-1");
  });
});
