# MySafePass 桌面端第三方组件声明

本项目以 MIT 许可证开源（见仓库 `LICENSE`）。第三方组件归各自作者所有，遵循各自许可证。
许可全文与组件清单随安装包分发，可在「关于 → 查看完整许可」离线阅读。

## 前端依赖

组件 — 版本 — 许可证 — 项目地址

1. @tauri-apps/api 2.12.4 — Apache-2.0 OR MIT — https://github.com/tauri-apps/tauri
2. @tauri-apps/plugin-opener 2.7.2 — Apache-2.0 OR MIT — https://github.com/tauri-apps/tauri-plugin-opener
3. jsqr 1.4.0 — Apache-2.0 — https://github.com/cozmo/jsQR
4. react 19.3.1 — MIT — https://react.dev
5. react-dom 19.3.1 — MIT — https://react.dev
6. scheduler 0.28.0 — MIT — https://react.dev

## Rust 直接依赖

组件 — 版本 — 许可证 — 项目地址

1. tauri 2 — Apache-2.0 OR MIT — https://github.com/tauri-apps/tauri
2. serde / serde_json 1 — MIT OR Apache-2.0 — https://github.com/serde-rs/serde
3. aes-gcm 0.10 — MIT OR Apache-2.0 — https://github.com/RustCrypto/AEADs
4. argon2 0.5 — MIT OR Apache-2.0 — https://github.com/RustCrypto/password-hashes
5. sha2 0.10 / sha1 0.10 — MIT OR Apache-2.0 — https://github.com/RustCrypto/hashes
6. rand 0.8 — MIT OR Apache-2.0 — https://github.com/rust-random/rand
7. base64 0.22 — MIT OR Apache-2.0 — https://github.com/marshallpierce/rust-base64
8. thiserror 2 — MIT OR Apache-2.0 — https://github.com/dtolnay/thiserror
9. uuid 1 — MIT OR Apache-2.0 — https://github.com/uuid-rs/uuid
10. chrono 0.4 — MIT OR Apache-2.0 — https://github.com/chronotope/chrono
11. reqwest 0.12 — MIT OR Apache-2.0 — https://github.com/seanmonstar/reqwest
12. quick-xml 0.37 — MIT OR Apache-2.0 — https://github.com/tafia/quick-xml
13. flate2 1 — MIT OR Apache-2.0 — https://github.com/rust-lang/flate2-rs
14. tokio 1 — MIT — https://github.com/tokio-rs/tokio
15. tauri-plugin-opener 2 / tauri-plugin-dialog 2 — Apache-2.0 OR MIT — https://github.com/tauri-apps/tauri
16. windows-sys 0.61（仅 Windows） — MIT OR Apache-2.0 — https://github.com/microsoft/windows-rs

## MPL-2.0 组件

下列组件经 Tauri / wry / tray-icon 间接引入，以未修改的原始 crate 形式使用。MPL-2.0 要求告知源码获取方式，故单列：

1. cssparser 0.37.0 — https://github.com/servo/rust-cssparser
2. cssparser-macros 0.7.1 — https://github.com/servo/rust-cssparser
3. dtoa-short 0.3.5 — https://github.com/upsuper/dtoa-short
4. option-ext 0.2.0 — https://github.com/soc/option-ext
5. selectors 0.38.0 — https://github.com/servo/stylo

源码亦可从 crates.io 对应版本页获取；MPL-2.0 全文见 `licenses/MPL-2.0.txt`。本项目自有代码不包含也不修改这些组件源文件，仅在遵守 MPL-2.0 的前提下与其链接使用。

## 其余传递依赖

其余传递 crate 均为 MIT、Apache-2.0、BSD、ISC、Zlib、Unicode-3.0、Unlicense、CC0 等宽松许可，随上述主依赖引入，完整依赖树见仓库 `Cargo.lock`。其中 LGPL 仅作为备选许可之一出现，本项目统一按 MIT 或 Apache-2.0 遵从，未选用 LGPL。构建期工具（Vite、TypeScript、@tauri-apps/cli、@types/* 等）不随安装包分发，不列入。

## 合规说明

- 运行时依赖均为宽松许可；MPL-2.0 组件以未修改原样链接使用，已在上文告知源码获取方式。
- MIT 许可依赖的版权声明与许可全文归各作者所有，保留在其上游发行物中；本项目未复制其源码，按 MIT 要求保留归属。
- 各依赖按许可证要求随安装包附带许可文本，保留版权与声明。
- 许可文本：Apache-2.0（Apache-2.0.txt）、MPL-2.0（MPL-2.0.txt）。
