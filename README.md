# SDJKBOT 完整伤害模拟引擎

提供固定配装复算、紫卡评级和配卡搜索的本机伤害模拟服务。第一期纯 Rust 独立版标签为 `portable-rust-5d240974ca33c5b3`，引擎指纹为 `5d240974ca33c5b3`，冻结数据标记为 `2026.08.13.13.24`。[第一期发行说明](docs/releases/portable-rust-5d240974ca33c5b3.md)

## 安装

纯 Rust 独立版可为 **Linux x86_64、Linux arm64、macOS arm64 和 Windows x86_64** 构建运行包，运行服务无需 Python。已发布的 ZIP 和 SHA-256 见发行清单，Windows x86_64 可按独立服务运行说明从源码构建。安装时补齐 42 个冻结数据文件，Unix 上执行 `./wfcore-server --probe`，Windows PowerShell 中执行 `.\wfcore-server.exe --probe`。[已发布运行包](downloads/) · [发行清单](release-rust.json) · [SHA-256](downloads/SHA256SUMS) · [独立服务运行说明](rust/wfcore-server/README.md) · [源码构建](BUILD.md)

AstrBot 插件 v1.3.8 起从发行页获取 Rust 运行包。使用 Python 运行包的旧版插件仍从固定标签下载。内置估算模式使用插件本地资料。 [Rust 发行页](https://github.com/skyti1437/warframe-damage-engine/releases/latest) · [旧版 Python 3.12 清单](https://github.com/skyti1437/warframe-damage-engine/blob/portable-535ed49f5a51149d/release.json)

## 数据与许可证

- 本版本移植自 warframe-weapon-loadout-build 的固定提交，保留原作者及 WFSim 贡献者的声明。本机服务启动使用一个求解工位，加入配装候选复用和预算分配，并提供六组预计算工况。Python、Rust 及本机服务入口采用 AGPL-3.0-only。 [固定上游提交](https://github.com/superexboom/warframe-weapon-loadout-build/tree/d62e4ae56387e241d512dcf9176f3bfd3d426de7) [许可证](LICENSE) [第三方声明](THIRD_PARTY_NOTICES.md)
- 独立程序包包括服务、原生模块、预计算配置和得分。安装器从上述提交直接读取 `data/` 下的锁定文件。客户端导出表、官方文字和 Wiki 资料按各自来源及许可标注。Wiki 提供部分武器修正值和架势资料。 [上游数据与许可说明](https://github.com/superexboom/warframe-weapon-loadout-build/blob/d62e4ae56387e241d512dcf9176f3bfd3d426de7/THIRD_PARTY_NOTICES.md)
- 旧 WFSim 版和对应构建文件见 [固定提交 2419c5c](https://github.com/skyti1437/warframe-damage-engine/tree/2419c5c76a83aae34428fafc5da2eee21ec16093)。

本项目为非官方社区工具。Warframe 商标属于 Digital Extremes Ltd.
