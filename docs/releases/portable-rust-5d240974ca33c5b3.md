# 独立 Rust 伤害引擎第一期清理版

2026-11-30。引擎指纹 `5d240974ca33c5b3`，冻结数据 `2026.08.13.13.24`，服务接口版本 3。

本次重打三个平台的运行包，移除编译产物中的构建机绝对路径，并为打包修订分配独立的引擎指纹。第一期评分算法和冻结数据沿用原发行版。[第一期机制说明](portable-rust-1db7b6b5a8695b87.md)

史特克灵化形态同一发超过 5 层时的胶团余量继续待验证，包含 5.4 和 6.0 多重工况。

| 平台 | 运行包 |
| --- | --- |
| macOS arm64 | [portable-rust-darwin-arm64.zip](../../downloads/portable-rust-darwin-arm64.zip) |
| Linux arm64 | [portable-rust-linux-arm64.zip](../../downloads/portable-rust-linux-arm64.zip) |
| Linux x86_64 | [portable-rust-linux-x86_64.zip](../../downloads/portable-rust-linux-x86_64.zip) |

三端从发行 ZIP 解包运行，包内路径扫描零命中，目标架构探针通过。下载后可用 SHA-256 校验运行包。[发行清单](../../release-rust.json) · [SHA-256](../../downloads/SHA256SUMS) · [运行说明](../../rust/wfcore-server/README.md)
