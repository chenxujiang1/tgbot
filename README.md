# TeleFrame

TeleFrame 是一个纯本地、跨平台的 Telegram Bot 客服收件箱。它使用 Tauri 2、React、Rust 和 SQLite，在本机直接通过 Telegram Bot API 接收消息，不依赖自建服务器。

项目文档：[隐私说明](PRIVACY.md) · [安全策略](SECURITY.md) · [变更记录](CHANGELOG.md) · [发布检查清单](docs/RELEASE_CHECKLIST.md)

第三方许可证清单：[审查说明](docs/THIRD_PARTY_LICENSE_REVIEW.md) · [前端生产依赖](THIRD_PARTY_NPM_LICENSES.csv) · [Android Rust 依赖](THIRD_PARTY_RUST_ANDROID_LICENSES.html) · [Windows Rust 依赖](THIRD_PARTY_RUST_WINDOWS_LICENSES.html)

## 已实现能力

- 多 Bot token 验证、系统凭据库存储、启停和删除。
- 检测 Webhook 冲突，并在明确确认后切换到 long polling。
- long polling 使用可中断指数退避并完整遵循 Telegram `retry_after`；应用回到前台或网络恢复时会唤醒离线 worker，设置页也提供“立即重连”。
- Bot 状态保存最近成功连接、最近错误类别和计划重试时间；worker 使用代际注册，旧任务退出不会误删或重复启动新的消费者。
- 添加 Bot 时显示验证阶段，并对身份/Webhook 网络验证设置 25 秒总超时；设备必须能够直接访问 `api.telegram.org`。
- 私聊、群组、超级群组、频道及话题会话统一展示。
- 文本、图片、文件、语音、音频、视频、动画和贴纸的接收与规范化。
- 文本、图片、文件、语音、视频及引用回复发送；移动端附件菜单会按文件、图片、视频和音频分别调用系统选择器，并保留用户可读的原始文件名。
- SQLite WAL、顺序事务迁移、Update 幂等写入、事务性且单调递增的 offset 推进和稳定复合游标。
- 基于最后已读消息高水位的未读状态；仅在窗口可见、会话已渲染且用户位于底部时推进。
- pending、sent、failed、uncertain 发送状态、逐会话发送队列和 `retry_after` 处理；超时不会自动重发。
- 流式媒体上传/下载、实时字节进度和取消操作；写入前检查磁盘空间并保留 16 MB 安全余量，下载使用临时文件完成后原子替换。
- 图片可在消息内按比例预览并打开大图；视频/动画和语音/音频提供内嵌播放控件，同时保留“使用系统应用打开”。不超过 5 MB 的远程图片会在进入可见消息时自动准备，其他媒体由用户明确点击加载。
- 媒体准备请求会跨虚拟列表挂载去重；图片或设备解码失败时可明确重试并使用系统应用打开，音频/视频会在本机保存最近播放位置。正在预览或播放的缓存文件持有临时租约，手动清理与 LRU 淘汰不会在使用期间删除它。
- Android 下载从 Telegram 元数据准备阶段即可显示状态和取消；完成后通过 MediaStore 导出到 `Download/TeleFrame`，再以系统 `content://` URI 打开，避免暴露应用私有缓存路径。
- 20 MB/50 MB Telegram 限制提示、LRU 缓存上限和分目录空间统计；传输期间禁止并发清理媒体缓存。
- 备份导入前完整性/版本校验，以及明确的合并与覆盖恢复模式。
- FTS5 trigram 中英文搜索；短查询使用安全的子串回退。
- Windows 托盘常驻；Windows/Android 本地新消息通知、前台当前会话免打扰、按会话聚合及点击通知直达聊天。
- Android 前台运行模式及原生 Content URI 文件读取；Android 13 及以上由用户在应用内明确授予通知权限。
- 桌面三栏界面和 Android 响应式分层导航。

## 开发环境

Windows 需要：

1. Node.js 20 或更新版本。
2. Rust stable（项目当前固定为 1.97.1）。
3. Visual Studio 2022 Build Tools，安装“使用 C++ 的桌面开发”。
4. Microsoft Edge WebView2 Runtime。

安装依赖并检查：

```powershell
npm.cmd install
npm.cmd run build
npm.cmd test
cd src-tauri
cargo check --all-targets
cargo test --lib
```

开发运行：

```powershell
npm.cmd run tauri -- dev
```

生成 Windows 安装包：

```powershell
npm.cmd run tauri -- build --bundles nsis
```

## Android

Android 构建还需要 Android Studio、JDK 17、Android SDK、NDK，并配置 `JAVA_HOME`、`ANDROID_HOME` 和 `NDK_HOME`。首次初始化和构建：

```powershell
rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android
npm.cmd run tauri -- android init
npm.cmd run tauri -- android build --apk
npm.cmd run test:android:smoke
```

当前源码已在 Windows 上完成 ARM64 release APK 编译、内置前端资源和包结构校验。直接在 Windows 使用 Tauri Android 命令时需要启用 Windows 开发者模式，以便构建器创建符号链接；CI 的 Linux Android 构建不受此限制。不能使用裸 `cargo build --target ...` 替代 Tauri Android release 构建，否则 APK 可能错误访问 `http://localhost:1420`。正式发布仍需使用项目自己的 release keystore 签名，调试证书签名的 APK 只能用于本机验收。

本地正式签名使用 `scripts/sign-android-release.cmd`。脚本读取被 Git 忽略的 `.release-secrets/teleframe-release.jks`，检查包名、版本、ARM64 原生库及模拟器测试代理，依次完成 16 KiB `zipalign`、`apksigner` 签名、签名/证书复核并生成 SHA-256 清单。密码只由 `apksigner` 在终端交互读取。产物写入同样被忽略的 `release-artifacts/android`：

```powershell
.\scripts\sign-android-release.cmd
```

首次从调试证书切换到正式证书无法覆盖安装；请先导出本地备份，再卸载调试版并安装正式 APK。公开发布后的所有升级必须继续使用相同的应用签名密钥。

正式 Android 应用签名证书 SHA-256 为 `21209985EAAA112C9658E78B73303658E384B0FB2717CED13C4F1C5F730DE1CE`。发布前必须确认 `apksigner verify --print-certs` 返回相同指纹；该公开指纹可提交，私钥与密码不可提交。

下载 APK 后可先检查发布页提供的 SHA-256，再检查签名证书：

```powershell
Get-FileHash .\TeleFrame-0.1.0-android-arm64.apk -Algorithm SHA256
& "$env:ANDROID_HOME\build-tools\36.0.0\apksigner.bat" verify --verbose --print-certs .\TeleFrame-0.1.0-android-arm64.apk
```

哈希必须与同名 `.sha256` 文件一致，证书 SHA-256 必须与上方固定指纹一致。

Android 退到后台或进程被系统终止后不保证继续轮询；重新打开应用后会从 Telegram 尚未过期的更新队列继续同步。

新消息通知只针对应用进程仍在运行并已收到的消息；它不等同于常驻推送。正在前台查看当前会话最新位置时不会重复弹出通知，其他情况使用稳定通知 ID 按会话聚合，点击通知会打开对应 Bot 和会话（包括由通知冷启动应用的情况）。

媒体是否能在 WebView 内直接播放取决于设备的系统解码器。已使用真实 H.264/AAC MP4 验证 Android Content URI 选择、上传和系统应用播放；API 35 x86_64 模拟器的 goldfish H.264 解码器无法绑定 WebView 输出表面时，界面会明确回退到“系统打开”，不将解码失败误报为文件损坏。

## 数据与安全

- Windows 使用 Credential Manager；Android 使用平台原生安全存储。SQLite 中不保存明文 token。
- Android 启动时会初始化并探测 Keystore 上下文；保存 token 使用独立阻塞任务、20 秒超时和写后读回校验，因此系统凭据服务异常不会让“添加 Bot”永久停在验证中。
- token 只进入 Rust 命令一次，之后不会返回 WebView，也不写入日志或备份。
- 数据库位置由 Tauri 的应用数据目录决定；媒体位于应用缓存目录。
- 备份不含 token，恢复后的 Bot 默认停止，需要在当前设备重新添加 token。
- 同一个 token 不能同时由两个 TeleFrame 实例 long polling；检测到 Telegram 409 时该 worker 会停止。

## Telegram 固有限制

- Telegram Bot API 不提供收件人的消息已读回执；界面的单勾仅表示 Telegram 已接受发送请求，不表示对方已读。

- Bot API 不能拉取任意历史聊天，只能消费 Telegram 当前保留的 Update。
- `getUpdates` 和 Webhook 不能同时使用。
- Bot 不能主动联系从未与它交互过的用户。
- 群消息可见性受 BotFather Privacy Mode 影响，频道发送受管理员权限影响。
- 默认云端 Bot API 下载文件上限为 20 MB，一般发送文件上限为 50 MB。

## 目录

```text
src/                 React/TypeScript 界面、Tauri IPC 客户端和前端测试
src-tauri/src/db.rs  SQLite 模型、迁移、幂等写入、搜索和备份
src-tauri/src/telegram.rs  Bot API 客户端、发送和错误分类
src-tauri/src/state.rs     多 Bot worker 与状态事件
src-tauri/src/commands.rs  前端可调用的最小命令集合
```

GitHub Actions 会执行前端测试/构建、Rust 格式/Clippy/单元测试、Windows NSIS 构建和 Android ARM64 APK 构建。CI 产物默认不带正式发布签名，私钥不得提交到仓库。

## 许可证

TeleFrame 以 [Apache License 2.0](LICENSE) 发布。第三方依赖继续适用各自的许可证与归属要求。
