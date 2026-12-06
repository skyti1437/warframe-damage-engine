# wfcore-server

纯 Rust 独立服务。工作区发行版构建命令为 `python tools/build_rust_workspace.py --offline --server-only`。运行 `rust/target/release/wfcore-server --probe` 检查数据和目录，运行 `rust/target/release/wfcore-server --port 8765` 启动 HTTP 服务。Windows 的二进制带 `.exe` 后缀。

`--data-dir` 接受项目根或 `data` 目录。省略时从当前目录及可执行文件位置向上查找。默认监听 `127.0.0.1:8765`，`WF_SERVER_THREADS` 可覆盖两个 HTTP 工作线程的默认配置。健康指纹由加载的数据文件和内置兼容规则计算。

## 独立运行包

构建二进制后，从仓库根目录执行：

```sh
python tools/package_rust_bundle.py --verify
```

默认在临时目录生成本机平台的 `portable-rust-*.zip`。`--binary` 和 `--output` 可指定二进制及输出路径，`--metadata-out` 可生成含 SHA-256 和包大小的 JSON。运行包支持 `darwin-arm64`、`linux-x86_64`、`linux-arm64` 和 `windows-x86_64`。Windows MSVC 发行版静态链接 CRT，无需安装 VC++ Redistributable。发行构建入口会重映射源码、Cargo 缓存和构建目录路径。打包时会逐项检查内容并拒绝含构建机绝对路径的文件。`--verify` 会在同平台隔离解包，补齐数据并执行 `--probe`。

部署时解包并按 `manifest.json` 的 `upstreamFiles` 从固定上游提交取回 42 个数据文件，保留相对路径并逐个核对 `files` 中的 SHA-256。在解包目录中，Unix 上为 `wfcore-server` 设置 `0755` 权限并运行 `./wfcore-server --probe`，Windows PowerShell 中运行 `.\wfcore-server.exe --probe`。将 `--probe` 换成 `--port 8765` 可启动 HTTP 服务。运行进程只需要本机二进制和数据文件。

服务使用评分算法版本、冻结数据、内置规则和打包修订量计算 FNV-1a 指纹。本版本的摘要和评分指纹均为 `05668d046cd9a399`。`--probe`、`/api/health` 和 `/api/analyze` 使用同一个指纹。历史发行包的评分指纹为 `535ed49f5a51149d`。

寇恩系模拟的 `benchmarkTimeline.spool` 记录前 512 次开火的时间、基础弹丸数、有效多重、射速和弹耗。

Rust 在启动时应用快照修正、合并条目、计算公开标记并序列化目录。`--dump-catalog` 输出与 HTTP 共用的目录缓存，供禁止监听端口的环境对拍。`EngineData` 保留路径索引与战斗输入，后续计算路由可复用。

## 计算入口

`POST /api/simulate` 计算已装备配装。`POST /api/build` 从导出的卡池搜索配装，复用模拟的面板和事件回放，并返回所选卡片、容量、Forma 和评分。服务也提供 `GET /api/health` 和 `GET /api/catalog`。

- `POST /api/analyze` 验证紫卡词条及卡面倾向，将数值投影到目标倾向，并通过相同事件回放搜索无紫卡基线与实卡配装。硬度校准使用无紫卡基线的身体命中事件，评分汇总三个加权硬度节点。响应包含固定配装消融、词条推荐和负面评估。分析指纹来自本服务的健康端点，`contextHash` 按 Python 的规范 JSON 和 SHA-256 生成。
- `POST /api/trait-matrix` 使用配卡搜索的参考配装，按 Forma 槽位回放基线和逐槽消融，分别运行弱点和元素试算。进程缓存保留完整矩阵，`roll` 接受 `3+1-`、`2+1-` 或 `both`。

`--simulate-batch <JSON_PATH>` 和 `--build-batch <JSON_PATH>` 接受由 `{"id": "case", "body": {...}}` 条目组成的 JSON 数组。`--request-batch <JSON_PATH>` 每条另带 `method` 与 `path`，可在一个批次调用六个端点。GET 条目省略 `body`。标准输出按输入顺序给出每项的 `id`、`status` 和 `response`。每个请求体与 HTTP 使用相同的 128 KiB 上限和校验。显赫武器的战甲联动配卡仍依赖战甲计算器。

伯斯顿及伯斯顿 Prime 的末连发多重按 [WFSim 的运行时结算](https://github.com/magenie33/wfsim/blob/ab917a1745bec6cdd407148512e022af67ac7d47/engine/src/fight/resolve.rs#L550-L586)计算。镀层膛室的常驻多重作用于末连发追加的基础多重，击杀叠层按武器原有基础多重计算。

### 同伴连结

`/api/simulate` 和 `/api/build` 可在 `scenario.combatState` 中启用 `reinforcedBond`、`tenaciousBond`，两项均为布尔值，默认关闭。设为 `true` 表示战斗期间满足相应同伴条件。强固连结要求同伴最大护盾或含过载的当前护盾高于 1200，为主武器和副武器增加 60% 射速。坚韧连结要求同伴暴击率高于 50%，在其他暴击伤害加成结算后加 1.2 倍暴击乘数。两项可以同时启用。规则参照 [WFSim 的同伴连结场景](https://github.com/magenie33/wfsim/commit/fd6b14e7f58a871d36babc347fc8ea98bb500ea3)。

## 冻结的目录兼容规则

`compat/` 对应 Phase 1 提交 `53ae22f` 和导出版本 `2026.08.13.13.24`。这些规则随二进制编译。

- `weapon_metrics.json` 保存 `_metric_availability` 的无配装指标基线，按武器路径、开火模式及指标顺序排列。需要覆盖率或不可用时，记录基线、原因和覆盖率标志。
- `weapon_rules.json` 保存 `_weapon_build_issue` 的配卡例外、同一武器的架势优先级，以及显赫武器在 100% 强度下的目录修正及关联战甲展示。
- `incarnon_details.json` 保存 `_incarnon_options` 中依赖计算模型的效果说明和未建模提示。路线、名称与推荐项仍取自灵化导出、文本及默认策略。
- `mod_rules.json`、`arcane_rules.json`、`riven_rules.json` 和 `factions.json` 保存 Python 规则的卡片修正、支持表、套装及词条映射、赋能控制和派系回退值。`display.json` 保存公开的外部增益与哨兵展示信息。两套目录在 Python 测试中按全部 JSON 字段对拍。

配卡与模拟共享磁力破盾回放。`magnetic_weakness.json` 保留 WFSim `27f4b19fa3` 的原始武器弱点标量，来源与 Python 参考实现相同。更新快照或补丁时应重新对拍上述规则。

`fire_rate_spool.json` 保留 Python 参考的射速预热档案及其来源标识。寇恩系的弹丸起转、耗弹和停火衰减取自 WFSim `4c2346b2`，由共享的 `wfcore-lib` 回放。

`mod_families.json` 保存上游武器配卡仓 `86be5a08` 的原生 MOD 家族索引、原始文件路径及 SHA-256。固定配装与搜索共用此索引。

## HTTP 传输


每个进程最多接受 32 个活动连接，使用 8 个解析线程和最多 32 条待分派消息。每条 TCP 连接处理一个请求，在最终响应中发送 `Connection: close`。请求行与单个头行各限 8 KiB（含 CRLF），头区合计 32 KiB，最多 64 个头。正文上限为 128 KiB。传输空闲读写各限 5 秒，从接入到完整头限 10 秒，读正文和写最终响应各限 15 秒。

默认监听回环地址，本机客户端直接访问。绑定其他 IP 时，通过 `WF_SERVER_BEARER_TOKEN` 配置 32–256 字节可打印 ASCII 凭据。所有远端请求须带 `Authorization: Bearer <token>`，每进程每 60 秒接收最多 60 次请求（含认证失败）。远端部署应通过 TLS 代理或加密隧道传输凭据。

四个计算端点共用一个工位，无等待队列。工位占用时立即返回 HTTP 503 和 `error.code = engine_busy`。健康与目录由独立 HTTP 线程响应。ultra、fast、standard、deep 的总时限分别为 35、60、120、240 秒，真实评估配额分别为 80,000、300,000、600,000、1,200,000 次。标准档 `/api/build` 的默认时限和上限均为 600 秒，评估额度为 600,000 次。一次未缓存的面板或代理评分、一次实际执行的回放分支各消耗一次配额。硬度节点、路线重试与矩阵试算共用额度和截止时间。省略 profile 时使用 standard。公共分析仅接受两个布尔型 Incarnon 只读提示和有限正数 `_searchBudgetSeconds`，后者仅能缩短时限。已取得合法分析结果时返回带 `searchWork.limited` 的回执，耗尽预算且无可用结果时返回 `503 compute_budget_exhausted`。完整结果缓存仅收录 `limited == 0` 的回执。
