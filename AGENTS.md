# TeleFrame Agent Handoff

This file is the durable handoff for agents working in this repository. Read it before changing code.

## Product boundary

TeleFrame is a local-first, single-user Telegram Bot inbox built with Tauri 2, React/TypeScript, Rust, and SQLite.

- Official artifacts currently target Windows and Android. Windows NSIS, Android ARM64, and Android x86_64 APKs have been built in this workspace. The API 35 x86_64 emulator smoke matrix and token-backed notification/deep-link flow pass; physical-device attachment and lifecycle coverage still require completion.
- There is no application server, account system, team collaboration, or device synchronization.
- Android only promises live reception while the app process is running.
- A Bot token must have only one active `getUpdates` consumer. A Telegram 409 stops that Bot worker.
- Telegram retains pending updates for no longer than about 24 hours. Do not present offline recovery as guaranteed history synchronization.
- Standard Bot API conversations do not expose recipient read receipts. `sent` means Telegram accepted the request and returned a Message; never render it as “read” or as a double checkmark.

## Repository map

```text
src/App.tsx                 Main responsive UI and event synchronization
src/api.ts                 Typed Tauri IPC client
src/types.ts               Frontend domain types
src/demo.ts                Browser preview fixtures
src/App.test.tsx           Frontend regression tests
src-tauri/src/commands.rs  Whitelisted IPC commands
src-tauri/src/state.rs     Per-Bot polling workers and application events
src-tauri/src/telegram.rs  Telegram Bot API transport and error classification
src-tauri/src/db.rs        SQLite schema, queries, ingestion, FTS, backup
src-tauri/src/models.rs    Rust IPC and Telegram models
src-tauri/src/error.rs     Redacted application errors
src-tauri/src/lib.rs       Tauri setup, plugins, tray, command registration
```

`LOCAL_DEVELOPMENT_PLAN.md` contains the detailed local roadmap and is intentionally ignored by Git. It may not exist in a fresh clone; this file therefore contains the essential priorities as well.

## Security invariants

These are non-negotiable:

1. Bot tokens live in the native credential store only. Never add a token column to SQLite.
2. Never return a token to the WebView after `add_bot` completes.
3. Never log a Telegram request URL: the Bot API URL contains the token.
4. Keep network error Display text generic. The wrapped `reqwest::Error` can retain its source internally, but it must not reach UI, DB, logs, or diagnostics verbatim.
5. Backups exclude tokens by default.
6. Tauri capabilities stay minimal; do not grant generic frontend filesystem or network access.
7. An Update must be committed transactionally before `last_update_id` advances.
8. Keep `(bot_id, update_id)` uniqueness and message uniqueness so replay remains safe.
9. Never automatically retry a message with `uncertain` delivery state.
10. Preserve `deleteWebhook(drop_pending_updates=false)` unless the user explicitly chooses to discard pending updates.

## Current state

Last locally verified on 2026-08-20:

- Windows NSIS release build succeeds.
- Android ARM64 release compilation, Gradle lint/package, APK v2/v3 test signing, and APK structure checks succeed. Android x86_64 release packaging and runtime smoke tests also succeed.
- `TeleFrame_API35` boots under Emulator 37.1.11 after disabling the host's crashing netsimd Wi-Fi/UWB UI features in the user-level emulator overrides. Wi-Fi remains connected and validated. `npm.cmd run test:android:smoke` covers upgrade install, permission persistence, Home/resume, force-stop/restart, network disable/recovery, the system Content URI provider, and crash-log scanning.
- A real Bot update has been verified end-to-end on the API 35 emulator: background receipt produced a system notification, tapping it routed to the correct conversation/message, and both conversation and Bot unread badges cleared. Notification routes also close open settings/add-Bot overlays. The local emulator currently needs the test-only `TELEFRAME_HTTP_PROXY=http://10.0.2.2:10808` build setting to reach Telegram; do not ship that proxy in release artifacts.
- Rust library tests: 42 passing.
- Frontend tests: 11 passing.
- Ordered transactional schema migrations currently reach v5 and create a recovery copy before upgrading an existing database. v5 adds persisted connection-health timestamps/error kinds/retry deadlines.
- Unread state uses a last-read message rowid high-water mark; the frontend only advances it when the active conversation is rendered, visible, focused, and scrolled to the bottom.
- Pagination uses opaque versioned composite cursors, including coverage for more than 300 identical timestamps.
- Uploads and downloads stream with byte progress and cancellation. Downloads expose a cancellable preparing state before Telegram returns metadata or response headers. Disk space is checked before staging/downloading with a 16 MiB reserve; downloads use partial files plus atomic rename, and cache clearing refuses to race active transfers.
- Token-backed Android emulator verification has received text, multiline Unicode/emoji, photo, voice, a normal document, an oversized document, and a real H.264/AAC video selected through the system Content URI picker. Unread clearing, upgrade persistence, cancellable download preparation, partial-file cleanup, the 20 MB error normalization, Android MediaStore/system URI opening, and Content URI video upload are verified. Real Content URI upload cancellation and physical-device lifecycle/deep-link checks remain.
- Android API 35 emulator media acceptance covers image failure retry followed by inline decode, full-screen lightbox, audio decode/playback, playback-position restoration after virtualized remount, preparation deduplication, and cache clearing while image/audio preview leases are active. A generated 6-second H.264 Baseline/AAC-LC MP4 uploads with its readable original filename. Chromium reaches `c2.goldfish.h264.decoder`, but this emulator fails to bind the decoder output surface (`BAD_INDEX`); TeleFrame falls back cleanly and the same exported Content URI plays in Google Photos. Do not claim inline video playback-position restoration on this emulator; repeat it on a physical device.
- The mobile composer exposes file/photo/video/audio attachment kinds instead of treating every paperclip selection as a document. Android/desktop staging uses a UUID directory plus the sanitized original basename so Telegram and the UI do not expose an internal UUID prefix.
- Cache directories are isolated and LRU-limited, and backup import validates integrity/version before explicit merge or replace restore.
- Sending is serialized per conversation, honors Telegram `retry_after`, exposes failed retry, and requires explicit confirmation for uncertain retry.
- Bot setup emits token-free `bot_add_progress` string events and applies a 25-second total timeout to `getMe` plus `getWebhookInfo`; failures must return to an actionable UI state instead of leaving the modal busy indefinitely.
- Tokens use the platform-native keyring through `tauri-plugin-keyring-store`. Android explicitly bridges Tao's live Activity VM/context into `ndk-context` during Tauri setup, registers the keyring plugin, probes the backend before showing the UI, and performs token writes on a blocking worker with a 20-second timeout plus write/read verification. Do not remove this bridge while `android-native-keyring-store` still depends on `ndk-context`.
- Outgoing sent messages use a single checkmark with an explicit tooltip that no read receipt is available.
- Windows close requests hide the window to tray; tray Quit stops workers and checkpoints SQLite before exiting.
- Potentially expensive list/search/cache/storage/backup IPC work is dispatched to blocking workers so it does not occupy Tauri async runtime threads. The SQLite connection is still serialized by one mutex; a dedicated DB actor remains a future scalability option.
- Polling backoff is interruptible. Foreground/network-resume signals wake offline workers, users can request an immediate reconnect, successful polls reset exponential backoff, Telegram `retry_after` is honored, and generation-checked worker cleanup prevents an old task from unregistering its replacement.
- Mock Bot API coverage includes out-of-order batches, restart offset recovery, 401/403/409/429/5xx, DNS/connection failure, and timeouts. Offset advancement is monotonic even when a returned batch is out of order.
- The API 35 emulator has upgraded its existing v4 database to v5 without losing the configured Bot or local messages. The connection-health details and immediate reconnect control render correctly; reconnect returned the Bot to online and recorded the latest successful connection time.
- GitHub Actions run `32336321044` verified the frontend and split Android ARM64 jobs remotely on 2026-08-20. Its Rust/Windows job stopped before compilation because the token-pattern guard propagated `git grep`'s expected no-match exit code; the workflow now explicitly treats that result as success.
- Third-party production license reports are generated for npm, Windows Rust, and Android Rust dependencies. CI rejects stale reports, unapproved licenses, high/critical npm advisories, and Android APKs missing the packaged legal resources. The Windows NSIS and Android ARM64 APK were rebuilt locally with those resources on 2026-08-20. The new APK was formally signed and reverified after the legal-resource change.
- Local Android release-key generation and signing wrappers are present. Signing checks the package/version/ARM64 library, rejects the known emulator proxy, performs 16 KiB alignment, verifies the certificate, and writes an ignored SHA-256 manifest under `release-artifacts/android`. A clean ARM64 `0.1.0` APK has been rebuilt without the emulator proxy and formally signed with RSA-4096; APK Signature Schemes v2/v3, 16 KiB alignment, package/version, and the generated SHA-256 manifest pass. The pinned public signing-certificate SHA-256 is `21209985EAAA112C9658E78B73303658E384B0FB2717CED13C4F1C5F730DE1CE`. The user reports that physical-device installation and a higher-version same-key upgrade both pass; broader physical-device attachment, notification, and lifecycle evidence is not yet recorded.
- Apache-2.0 is declared consistently in the root license, npm package metadata, and Rust package metadata. Privacy, security reporting, changelog, and release-checklist documents are present for the first public release.

The generated installer and build directories are ignored and must not be treated as source artifacts.

## Highest-priority work

Work in this order unless the user explicitly reprioritizes:

1. Finish the remaining token-backed physical-device evidence: real Content URI upload cancellation, notification deep links, and process-death/network recovery. Formal APK installation and same-key upgrade are user-reported as passing.
2. Prepare the `v0.1.0` draft release with the locally signed ARM64 APK and SHA-256 manifest. Keep the Android private key local unless protected CI signing is deliberately adopted; Windows Authenticode remains separate.
3. After the first manual release is stable, choose GitHub Releases or another HTTPS update host, then add Tauri Updater signing, metadata publication, rollback documentation, and release upgrade tests.
4. Replace the remaining single SQLite mutex with a dedicated database actor if profiling shows lock contention under polling plus large imports/searches.
5. Add diagnostic log rotation, redacted diagnostic bundle export, raw Update retention, and scheduled integrity/optimize maintenance.
6. Add drafts, labels/archive/mute, accessibility, localization, and broader sample-backed video codec coverage as product priorities permit.

## Known implementation traps

- Schema migrations are ordered, but v1 remains the historical schema snapshot. New changes must be appended as a new migration and include rollback/repeat/upgrade tests.
- `conversations.unread_count` remains a maintained cache for compatibility; the last-read rowid is the source of truth and count queries derive from it.
- Backup restore now uses explicit columns. Every schema migration must update backup validation/import lists and test older compatible backups.
- Windows Tauri Android packaging needs Developer Mode for its generated native-library symlink. A manual local build copied the already-built `.so` before Gradle; CI uses Linux and should exercise the normal command.
- `npm run build` invokes `scripts/prepare-android.mjs`. When an Android project exists, it adds an idempotent `MainActivity.onNewIntent` override so a notification route survives a paused WebView and can be consumed after resume. Keep this hook because `src-tauri/gen` is intentionally not committed.
- Android notifications created through the native Rust notification Builder currently omit the plugin's `sourceJson`; their PendingIntent still carries `NotificationId`. `take_notification_route` therefore resolves the stable ID against local conversations and refuses hash collisions. Do not remove this fallback until the upstream plugin preserves native Builder extras.
- Never replace the Tauri Android native build with a bare `cargo build --target ...`. It does not inject the mobile release configuration/frontend bundle and can produce an installable APK that tries `http://localhost:1420`. The native library must first be produced by `tauri android build` (it is valid even if the subsequent Windows symlink step fails), then the Windows-only fallback may copy that library before running Gradle.
- The locally signed Android APK uses a debug certificate and is not a releasable artifact.
- `TelegramClient` supports an explicit `TELEFRAME_HTTP_PROXY` runtime or compile-time value for local networks that cannot reach Telegram directly. The API client does not automatically inherit Android's system proxy. Never bake a developer proxy into release artifacts or log the proxy URL.
- Incoming update types are intentionally restricted by `allowed_updates`. Add new types only with parser, storage, UI fallback, and tests.
- The SQLite connection is protected by one synchronous mutex. Large imports, searches, or maintenance may block async command execution; move heavy operations to a dedicated blocking worker or DB actor.
- Cache eviction is filesystem-mtime based. Inline preview/player files now hold in-process leases and are skipped by manual clearing and LRU enforcement; keep lease acquisition/release paired when adding new preview surfaces. Files handed to an external desktop application do not have a durable cross-process lease, so revisit that boundary before adding automatic background eviction.

## Build and verification

On Windows use `npm.cmd` because PowerShell execution policy may block `npm.ps1`.

```powershell
npm.cmd install
npm.cmd test -- --run
npm.cmd run build

$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --lib

npm.cmd run tauri -- build --bundles nsis
```

Android initialization and build require Android Studio, JDK, SDK, NDK, and Rust Android targets:

```powershell
rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android
npm.cmd run tauri -- android init
npm.cmd run tauri -- android build --apk
npm.cmd run test:android:smoke
```

Do not claim Android completion until both compilation and device lifecycle tests pass.

## Required test habits

- Every DB migration needs fresh-install, upgrade, repeat-run, and failure-rollback tests.
- Every polling change needs duplicate, out-of-order, restart, 401, 403, 409, 429, 5xx, and timeout coverage using the configurable Bot API base URL.
- Every unread change needs foreground/background, active/inactive conversation, event-order, and concurrent-arrival tests.
- Pagination tests must include more than 100 rows with identical timestamps.
- Backup tests must include corrupted files, wrong schema versions, malicious structures, merge conflicts, and interrupted restore.
- Sending tests must prove same-conversation ordering, cross-conversation parallelism, rate-limit behavior, and no automatic retry after uncertain delivery.
- Run proportional release builds after platform-specific changes; unit tests alone are not enough for tray, notifications, credentials, file pickers, and installers.

## Change discipline

- Preserve user data and unrelated working-tree changes.
- Prefer small migrations and reviewable patches over schema rewrites.
- Keep IPC inputs and outputs typed and cursor-paginated.
- Update Rust models and TypeScript types together.
- When adding an app event, document its payload and handle event ordering/idempotency in the frontend.
- Keep unsupported Telegram message types as placeholders while preserving raw Update JSON.
- Update README limitations whenever behavior or platform guarantees change.
- Never commit signing keys, Bot tokens, local databases, generated installers, `src-tauri/target`, `src-tauri/gen`, or `LOCAL_DEVELOPMENT_PLAN.md`.

## Definition of done

A task is complete only when implementation, migrations, tests, and user-facing behavior agree; formatting and builds pass; token redaction is preserved; old data upgrades safely; and the affected target platform has been verified at the appropriate level.
