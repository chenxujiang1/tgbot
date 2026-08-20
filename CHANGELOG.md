# Changelog

本项目的重要变更记录在此文件中，版本号遵循语义化版本。

## [Unreleased]

## [0.1.0] - 2026-08-20

### Added

- Windows 与 Android 本地优先 Telegram Bot 收件箱。
- 多 Bot long polling、Webhook 冲突处理、连接健康状态和立即重连。
- 私聊、群组、频道及话题会话，游标分页、搜索、未读高水位和通知直达。
- 文本及常用媒体收发、引用回复、预览、系统打开、传输进度与取消。
- 逐会话发送队列、限流处理及失败/不确定发送状态。
- SQLite 事务迁移、幂等 Update、备份恢复、缓存上限和空间检查。
- Windows Credential Manager 与 Android 平台安全凭据库存储 Bot token。
- Windows 托盘运行和 Android 前台进程内通知。
- Android ARM64 正式签名、16 KiB 对齐、SHA-256 发布清单和本地签名脚本。
- Apache-2.0 项目许可证、第三方生产依赖报告和安装包内法律资源。

### Security

- token 不进入 SQLite、备份、前端持久化状态或诊断输出。
- Tauri 前端仅具有白名单 IPC 和最小 capability。
- 网络错误、Bot API URL 和发布签名流程保持凭据脱敏。
- CI 校验依赖许可证、npm 高危漏洞、Android 法律资源和发布敏感信息；开发工具链的 `nanoid` 固定到已修复的 3.3.18。
