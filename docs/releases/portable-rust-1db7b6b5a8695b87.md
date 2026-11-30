# 独立 Rust 伤害引擎第一期

2026-11-30。引擎指纹 `1db7b6b5a8695b87`，冻结数据 `2026.08.13.13.24`。

## 单武器模拟

- 修正零持续时间异常对同一枪后续弹丸的 CO 加成，灵化充能在击杀目标时只计入实际命中的弹丸。
- 补齐磁力预叠层与破防电伤、史特克胶团生命周期，以及射线、寇恩起转、近战连击和 MOD 家族互斥规则。
- 按 WFSim 复核 Shedu 电池回充、侦察者完美装填和元素弹药优先级，并校准 Onos、Cedo 飞盘、Zenistar 圆盘、Buzlok 信标与毒气余跳的单靶回放。
- 史特克灵化形态同一发超过 5 层时的胶团余量继续待验证，包含 5.4 和 6.0 多重工况。当前两组工况均在 1.50 秒引爆 1 次、5 层。

## 下载与校验

| 平台 | 运行包 |
| --- | --- |
| macOS arm64 | [portable-rust-darwin-arm64.zip](../../downloads/portable-rust-darwin-arm64.zip) |
| Linux arm64 | [portable-rust-linux-arm64.zip](../../downloads/portable-rust-linux-arm64.zip) |
| Linux x86_64 | [portable-rust-linux-x86_64.zip](../../downloads/portable-rust-linux-x86_64.zip) |

三端验收均从发行 ZIP 启动服务，通过 24 条基线和 26 条专项 HTTP 请求。Shedu 在 −15% 射速的 180 秒对照中由对照版本（指纹 `e88417f716c3359d`）的 328 发增加到 383 发，新版无空仓回充。侦察者普通及完美装填分别为 5.00 秒和 1.10 秒。

[发行清单](../../release-rust.json) · [SHA-256](../../downloads/SHA256SUMS) · [运行说明](../../rust/wfcore-server/README.md)
