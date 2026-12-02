# 独立 Rust 伤害引擎四端正式版

2026-12-02。引擎指纹 `5d0c8e3a6ad545ca`，冻结数据 `2026.08.13.13.24`，服务接口版本 3。

## 本版更新

- **新增 Windows x86_64 原生支持**：提供静态链接 CRT 的 `wfcore-server.exe`（无需额外安装 VC++ 运行库），并与 macOS arm64、Linux x86_64、Linux arm64 共同组成四端发行清单；顶层清单保持 `binary: wfcore-server`，向后兼容既有 Linux / macOS 插件更新通道。
- **机制校准与对拍修复**：
  - 修正重击震地径向基伤、伤害类型与专用震地触发率，修正重击紫卡双倍暴率系数；
  - 修正三把灵化武器自动搜索返回 422 的边界问题及双毒孢手枪爆头「狂躁」计数；
  - 补齐 Sampotes 独立震波乘区、Glaive 投掷组件、Harmony 异常结算等 23 把武器机制。
- **热路径无损提速**：优化配卡搜索与计算热路径内存分配，数值与排序零漂移，典型武器配卡求解提速约 18%–54%。

| 平台 | 运行包 |
| --- | --- |
| macOS arm64 | [portable-rust-darwin-arm64.zip](../../downloads/portable-rust-darwin-arm64.zip) |
| Linux arm64 | [portable-rust-linux-arm64.zip](../../downloads/portable-rust-linux-arm64.zip) |
| Linux x86_64 | [portable-rust-linux-x86_64.zip](../../downloads/portable-rust-linux-x86_64.zip) |
| Windows x86_64 | [portable-rust-windows-x86_64.zip](../../downloads/portable-rust-windows-x86_64.zip) |

四端均经隔离解包运行、六端点探针与二进制路径脱敏扫描（构建机绝对路径命中数为 0）。下载后可用 SHA-256 校验运行包。[发行清单](../../release-rust.json) · [SHA-256](../../downloads/SHA256SUMS) · [运行说明](../../rust/wfcore-server/README.md)
