# TeleFrame Third-Party License Review

本文记录发布产物所含生产依赖的许可证审查方法和当前结论。它用于工程发布复核，不构成法律意见。

## Current result

审查日期：2026-08-20。

- npm 生产依赖共 7 个，仅使用 MIT、ISC 或 Apache-2.0 OR MIT。
- Windows 与 Android Rust 依赖声明的许可证集合为 Apache-2.0、Apache-2.0 WITH LLVM-exception、BSD-3-Clause、CDLA-Permissive-2.0、ISC、MIT、MPL-2.0、Unicode-3.0 和 Zlib。
- 未发现 GPL、AGPL、LGPL、SSPL 或其他未批准许可证依赖。
- MPL-2.0 仅涉及 `cssparser`、`cssparser-macros`、`selectors`、`dtoa-short` 和 `option-ext`。TeleFrame 未修改这些依赖；平台报告保留其许可证全文、版本和源码仓库链接。
- 对两份 Rust 报告内的 crate 根目录及 npm 生产包根目录执行了 `NOTICE`/`NOTICES` 文件检查，未发现需要额外随包分发的独立 NOTICE 文件。

原始报告：

- `THIRD_PARTY_NPM_LICENSES.csv`
- `THIRD_PARTY_RUST_ANDROID_LICENSES.html`
- `THIRD_PARTY_RUST_WINDOWS_LICENSES.html`

## Regeneration

在仓库根目录执行：

```powershell
npm.cmd run licenses:npm
cargo install cargo-about --version 0.9.2 --locked --features cli
cargo about generate src-tauri/about.hbs --manifest-path src-tauri/Cargo.toml --target x86_64-pc-windows-msvc --locked --fail --output-file THIRD_PARTY_RUST_WINDOWS_LICENSES.html
cargo about generate src-tauri/about.hbs --manifest-path src-tauri/Cargo.toml --target aarch64-linux-android --locked --fail --output-file THIRD_PARTY_RUST_ANDROID_LICENSES.html
```

CI 会重新生成报告并比较文件哈希，从而阻止依赖变化后继续使用过期清单。新增许可证必须先人工确认义务，再加入 `src-tauri/about.toml` 或 npm 报告生成器的允许列表；不得只为让 CI 通过而放宽策略。

## Release checks

每次发布均应：

1. 重新生成三份报告并审查新增、移除或更换许可证的包。
2. 再次扫描生产依赖根目录中的 `NOTICE*` 文件；发现后评估并随产物保留。
3. 检查 MPL 或其他文件级 copyleft 依赖是否被修改；若修改，必须履行对应源码提供义务。
4. 确认安装包资源中包含项目 `LICENSE`、`PRIVACY.md` 和三份第三方报告。
