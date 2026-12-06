# 独立 Rust 伤害引擎四端正式版

2026-12-06。引擎指纹 `0f47133f4bf39278`，冻结数据 `2026.08.13.13.24`，服务接口版本 3。

## 本版更新

- **灵化进化全量补齐与扩展上下文预留**：
  - 补齐全部 67 项灵化进化分支适配器（816 个进化分支全覆盖），涵盖基础属性转换、形态门控、条件多重、弹匣增长与弹药恢复、穿透/充能/毒云及 Onos 连续爆头叠层；
  - 标准配卡求解 `/api/build` 默认与上限预算提升至 600 秒（600,000 次评分），并在请求中预留战甲与同伴配装扩展接口。
- **战斗与伤害模型校准**：
  - 补齐 16 把狙击枪开镜倍率与狙击连击计数，以及守望者 Prime 灵化仅爆头触发的冰冷范围伤害；
  - 修复枪械/固有异况对状态 DoT 基伤的缩放、祖代基础元素在合并前与 Mod 元素合元素（修复信条·冷冻光束枪爆炸+冰残留问题，同时保留赤毒·努寇微波枪等武器原生复合元素）；
  - 修正 `Longbow Sharpshot` 下一发增伤不再误放大状态 DoT，校准幻离子光束起转下限、寇恩霰弹枪族弹片起转、拉特昂剥皮尖刺范围削甲及灵化变形耗时。

| 平台 | 运行包 |
| --- | --- |
| macOS arm64 | [portable-rust-darwin-arm64.zip](../../downloads/portable-rust-darwin-arm64.zip) |
| Linux arm64 | [portable-rust-linux-arm64.zip](../../downloads/portable-rust-linux-arm64.zip) |
| Linux x86_64 | [portable-rust-linux-x86_64.zip](../../downloads/portable-rust-linux-x86_64.zip) |
| Windows x86_64 | [portable-rust-windows-x86_64.zip](../../downloads/portable-rust-windows-x86_64.zip) |

四端均经隔离解包运行、六端点探针与二进制路径脱敏扫描（构建机与开发机绝对路径命中数为 0）。下载后可用 SHA-256 校验运行包。[发行清单](../../release-rust.json) · [SHA-256](../../downloads/SHA256SUMS) · [运行说明](../../rust/wfcore-server/README.md)
