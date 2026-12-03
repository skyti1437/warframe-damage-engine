# 独立 Rust 伤害引擎四端正式版

2026-12-03。引擎指纹 `9bc35f7acbe6f2d9`，冻结数据 `2026.08.13.13.24`，服务接口版本 3。

## 本版更新

- **武器机制补齐（Track 1A）**：
  - 补齐 Battacor、Trumna 与 Trumna Prime 击杀充能副射，Simulor、Synoid Simulor 与 Mutalist Quanta 球体融合/奇点/手动引爆与 `orbRadial`，以及 Zymos 显式 `ideal-contact` 子孢子接触策略（默认 `off` 保持一致）；
  - 补齐 Stug 6.0 溢出回归覆盖，并在 `/api/simulate`、`/api/build`、`/api/analyze`、`/api/trait-matrix` 统一共享 `combatState` 白名单校验。
- **确定性多线程求解（Track 1B）**：
  - 基于 Rust 标准库实现零新增外部依赖的分片并行求解（`WF_OPTIMIZE_THREADS`，默认 1，支持 2/4），1/2/4 线程与单线程结果逐位一致；
  - 支持 `X-WF-Cancel-Token` 与 `DELETE /api/compute` 请求级取消传播。
- **安全加固与开源合规**：
  - 强化 HTTP 传输限流/头部与空闲超时控制、四档实测标定计算预算、回放事件限流与请求白名单；
  - 随包提供 `THIRD_PARTY_NOTICES.md`，三包声明 `AGPL-3.0-only`。

| 平台 | 运行包 |
| --- | --- |
| macOS arm64 | [portable-rust-darwin-arm64.zip](../../downloads/portable-rust-darwin-arm64.zip) |
| Linux arm64 | [portable-rust-linux-arm64.zip](../../downloads/portable-rust-linux-arm64.zip) |
| Linux x86_64 | [portable-rust-linux-x86_64.zip](../../downloads/portable-rust-linux-x86_64.zip) |
| Windows x86_64 | [portable-rust-windows-x86_64.zip](../../downloads/portable-rust-windows-x86_64.zip) |

四端均经隔离解包运行、六端点探针与二进制路径脱敏扫描（构建机与开发机绝对路径命中数为 0）。下载后可用 SHA-256 校验运行包。[发行清单](../../release-rust.json) · [SHA-256](../../downloads/SHA256SUMS) · [运行说明](../../rust/wfcore-server/README.md)
