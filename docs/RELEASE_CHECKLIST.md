# TeleFrame Release Checklist

本清单适用于 GitHub 源码与 Android APK 发布。任何失败项都应在发布前解决或明确记录为已知限制。

## 1. Source and version

- [ ] 确认 `package.json` 与 `src-tauri/tauri.conf.json` 版本一致，并提高 Android `versionCode`。
- [ ] 更新 `CHANGELOG.md`，将目标版本从 `Unreleased` 固定到发布日期。
- [ ] 审查 `git status`，确认生成目录、数据库、日志、token、签名密钥和本地计划未被跟踪。
- [ ] 执行 `.\scripts\audit-release-secrets.cmd`，确认发布敏感信息审计通过。
- [ ] 执行 `npm.cmd audit --audit-level=high`，确认生产和开发依赖没有高危或严重漏洞。
- [ ] 确认 `LICENSE`、`PRIVACY.md`、`SECURITY.md` 和 README 与当前行为一致。
- [ ] 执行 `npm.cmd run licenses:npm:check`，并按 `docs/THIRD_PARTY_LICENSE_REVIEW.md` 重新生成/审查两份 `cargo-about` 平台报告。
- [ ] 确认没有新增未批准许可证、强 copyleft 依赖或额外 `NOTICE` 文件；确认二进制包内包含项目许可证、隐私说明和三份第三方许可证报告。

## 2. Verification

```powershell
npm.cmd install
npm.cmd test -- --run
npm.cmd run build
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --lib
```

- [ ] GitHub Actions 在目标提交上全部通过。
- [ ] 确认构建环境没有 `TELEFRAME_HTTP_PROXY`。
- [ ] 执行 Android ARM64 release 构建，不使用裸 `cargo build --target ...` 替代 Tauri Android 构建。
- [ ] 在 ARM64 真机验证安装、核心收发、Content URI 媒体、通知路由、进程恢复和网络恢复。
- [ ] 使用上一正式版本验证数据库迁移和同签名覆盖升级。

## 3. Android signing

```powershell
.\scripts\sign-android-release.cmd
```

- [ ] `apksigner` 的 v2/v3 验证通过。
- [ ] 16 KiB `zipalign` 验证通过。
- [ ] 包名为 `com.teleframe.inbox`，版本与发布版本一致。
- [ ] 证书 SHA-256 等于 `21209985EAAA112C9658E78B73303658E384B0FB2717CED13C4F1C5F730DE1CE`。
- [ ] APK SHA-256 与旁置 `.sha256` 文件一致。
- [ ] JKS、密码和临时签名文件未进入 Git 或发布附件。

## 4. GitHub release

- [ ] 将经过审查的源代码提交作为版本唯一来源。
- [ ] 在该提交创建带说明的版本标签，例如 `v0.1.0`。
- [ ] 创建 Draft Release 后再上传全部附件。
- [ ] 上传 ARM64 APK、`.sha256` 和面向用户的变更说明。
- [ ] 从 Draft Release 重新下载 APK，并再次核对文件哈希与签名证书。
- [ ] 确认安装说明、Telegram 固有限制和 Android 后台限制清晰可见。
- [ ] 附件完整后发布；如仓库已启用不可变 Release，发布后不要尝试替换附件。

## 5. Post-release

- [ ] 在干净设备上从公开下载地址完成一次安装。
- [ ] 检查 GitHub Actions、下载链接和校验说明。
- [ ] 保留构建日志、版本提交、标签、APK 哈希和证书指纹，不保留密码。
- [ ] 将发现的问题加入 `Unreleased`，不要静默替换已发布 APK。
