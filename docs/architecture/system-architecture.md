# Orchestrator 产品定位与领域架构

更新于 2026-12-29，面向在自有机器上运行服务、脚本任务和 Agent 的社区与小型平台团队。

## 产品定位

Orchestrator 是自有机器上的服务、任务和 Agent 运行时控制面。值班人员从中心 Web 控制台选择目标机器，核对其服务版本、运行状态和任务计划，执行授权操作，再查看机器侧的实际结果。Agent 是其中一类工作负载，MCP 是 Agent 可调用工具的连接协议。

生产机器的目标控制链是“控制台 → 中心 Backend → 每台机器上的 Hub → 本机服务适配器 → 机器上的服务”，结果沿 Hub 与 Backend 返回控制台。Web 不连接生产机器。Machine Hub 主动建立出站连接，Backend 将用户请求持久化为有权限、期限和审计信息的命令，再由 Hub 在本机验证能力并执行。普通服务默认不需要建立公网连接或安装独立的服务端 Agent。详细模块边界、信息模型、连接和失败处理见[生产机器控制面详细设计](生产机器控制面设计.md)。

首批生产试点走[机器运维接入流程](../operations/machine-operations.md)。机器上的 YeYing 服务和定时脚本由本地清单登记。Backend 按机器授权完整钱包地址，Machine Hub 在本机执行操作。Agent 实例仍按原有 owner 管理。两种授权互相独立。

建议的核心对象关系：

```text
Web Workbench -> Backend / Control Plane
                    ├── Organizations / Projects / Policies
                    └── Machine Registry
                         └── Machine Hub (one per managed machine)
                              ├── Operations Adapter → Service / Task
                              └── Runtime Adapter (Codex CLI, Claude Code CLI, OpenClaw, ...)
                                   └── Runtime Instance
                                        └── Workspace / Session / Task (when supported)
                                             └── Tools (including MCP servers)
```

- **Backend / Control Plane**：中心工作台和 API，管理身份/权限、Hub、实例目录、期望状态、命令、观测状态、事件、审计和调度策略。
- **Machine Hub**：安装在每台受管机器上的常驻服务，主动连接 Backend，负责本机 Runtime 发现、Adapter 调用、状态采集和离线事件缓存。Hub 不是 Browser 或 Backend 上的一个页面。
- **Machine / Hub Installation**：受管机器与安装在其上的常驻 Hub 是两个相连对象。Machine 是用户在工作台选择的主机对象，Hub Installation 是该机器上的控制代理进程及其凭证、版本和连接状态。每台受管机器默认一个活动 Hub。
- **Runtime Node**：Node Registry 或应用生命周期流程中的运行节点领域对象。它可能映射到某台 Machine，但不与 Machine Hub 进程等同。机器控制通信由 Hub 协议负责。
- **Runtime Provider**：Runtime API 返回给控制台的 Agent Runtime 能力目录。机器管理 Adapter 不显示成 Agent Provider。
- **Runtime Adapter**：运行在 Hub 内、面向 Agent Runtime 或系统运维的显式适配器和能力集合。Codex CLI、Claude Code CLI、OpenClaw 和 YeYing Operations 由不同 Adapter 管理。
- **YeYing Node / Node Registry**：社区应用制品的登记、审核、版本、签名和下载服务，不是 Agent Runtime 的运行主机。
- **Model Provider**：OpenAI、Anthropic 等推理服务及其凭证，与 Runtime Provider/Runtime 类型分开建模。
- **Runtime Instance**：受管机器上的 Agent Runtime 具体实例，拥有独立配置、目录、资源和生命周期。当前数据模型通过 Runtime Node 表示运行节点；目标模型应明确 Runtime Node 与 Machine 的映射关系。
- **Workload**：登记在机器上、可由本机 Adapter 检查和执行的服务或任务，包括 Agent Runtime 实例及业务服务。Hub 通过主机服务管理器、健康接口、显式清单或受限本地 Agent 适配工作负载。
- **Tool / MCP Server**：Agent 在运行期调用的外部能力。Orchestrator 可以登记其配置引用，但 MCP Server 本身不是 Runtime Provider。
- **Lifecycle Task**：部署、升级、启停和卸载等异步操作的请求、租约、重试与结果。
- **Runtime Event / Audit Event**：状态观测、操作者动作和执行结果的时间序列证据。

期望状态与观测状态必须分开保存。用户点击启动只表示 `desired_state=running`；只有 Hub Adapter 给出可验证的健康证据，才能把 `observed_state` 标记为 running。启动失败仍保留期望状态和错误证据，供重试、诊断与告警使用。

## 核心流程

1. **连接机器**：为每台机器注册 Hub 身份，校验凭证与 Hub 版本；Hub 主动连接 Backend 并上报心跳和初始 inventory。
2. **检测运行时**：Hub 内的 Runtime Adapter 报告版本、能力、约束和健康状态；未适配的 Runtime 只显示“未接入”，不允许伪装成可用。
3. **创建工作负载**：选择目标 Hub/Runtime Instance 与经过权限校验的配置引用；将不可变输入记录为命令或 Lifecycle Task。
4. **执行与收敛**：Backend 下发带幂等 ID、期望修订号、fencing attempt 和过期时间的类型化命令；Hub 执行并回报结果，控制面比较期望与观测状态。
5. **日常运维**：按状态筛选实例，查看最近事件、日志和健康检查；启停、升级、回滚等动作生成审计事件并返回可追踪的任务结果。
6. **故障恢复**：错误显示具体失败阶段、证据和下一步；可重试操作有幂等键、租约、退避和最大重试限制，破坏性操作需要确认与权限检查。

## 市场参考

Orchestrator 处于几个成熟类别的交叉处，不应照搬单一产品的全部信息架构。

| 产品 | 类别与强项 | 对 Orchestrator 的借鉴 | 不应混为一谈的边界 | 定价观察 |
|---|---|---|---|---|
| [Dify](https://docs.dify.ai/en/introduction) | Agent/LLM 应用开发平台，覆盖模型、知识、工具、工作流与应用运行 | 把配置、发布和运行态连起来；新手路径要从一个真实工作负载开始 | 重点是构建 AI 应用，不是多 Runtime 节点生命周期控制面 | 官方 Cloud 有 Free 及付费计划；自托管成本由用户基础设施承担。具体金额按官方页面实时核验 |
| [LangSmith](https://docs.smith.langchain.com/) | Agent 开发、评测、追踪和部署生态；LangGraph Deployment 管理 Agent 服务 | 以运行追踪、评估和可观测性提升生产排障效率 | 主要与 LangChain/LangGraph 生态关联，不是通用宿主机管理面 | 官方价格页展示 Free 与 Plus，Plus 页面显示 `$39/seat/month`，另有按用量收费项；价格可能变化 |
| [Portainer](https://docs.portainer.io/) | Docker、Kubernetes 与 Edge 的容器/基础设施管理 | 以环境/节点为运维主对象；明确节点连接状态和可执行能力 | 管理容器基础设施，不提供 Agent 领域对象、提示词或 Agent 评测 | Community 免费；Business/Enterprise 由节点规模和授权方案决定，见官方价格页 |
| [Temporal](https://docs.temporal.io/) | Durable execution 工作流引擎，擅长任务持久化、重试和故障恢复 | 任务需可恢复、幂等、可观察；worker 租约与持久化重试不可只依赖内存 | 是应用开发者使用的工作流执行平台，不是运行时管理 UI/产品 | Temporal Cloud 按 Actions 等用量计费；官方页面给出 `$50 / million Actions` 示例及新账户额度 |

### 能力对照

评级说明：完整表示产品主要职责覆盖该能力；部分表示可通过特定生态、插件或有限场景实现；不适用表示不是该产品核心职责。Orchestrator 列仅描述当前仓库实现，不代表目标规划。

| 用户关心的能力 | Orchestrator 当前 | Dify | LangSmith | Portainer | Temporal |
|---|---|---|---|---|---|
| Agent 应用/工作流构建 | 无 | 完整 | 部分 | 不适用 | 不适用 |
| Agent tracing / evaluation | 无 | 部分 | 完整 | 不适用 | 不适用 |
| Runtime/Node 生命周期管理 | 部分，已接入 Machine Hub、脚本服务和任务，另有单节点应用 worker | 部分：AI 应用运行 | 部分：LangGraph Deployment | 完整：容器/集群 | 部分：任务 worker |
| 异构 Agent Runtime adapter | 部分，已接入 OpenClaw、Codex CLI 和 Claude Code CLI，CLI 支持单独配置模型凭证 | 不适用 | 部分：LangGraph 生态 | 不适用：以容器环境为主 | 不适用 |
| 持久化任务、重试与 fencing | 部分：PostgreSQL 任务 lease/attempt 已实现，实际执行器为单节点 | 部分 | 部分 | 不适用 | 完整 |
| 发布制品校验 | 部分：Node release digest/checksum/Ed25519 验证已实现 | 部分 | 部分 | 部分：镜像/stack | 不适用 |
| MCP Server 作为 Agent 工具 | 不在控制面核心职责 | 完整/部分，取决于应用配置 | 部分 | 不适用 | 不适用 |

### 定位图

横轴表示主要管理对象从“应用定义”到“运行基础设施”，纵轴表示对 Agent 领域的专用程度。示意定位基于公开产品职责，是类别判断，不是第三方性能评测。

```text
                 Agent 专用程度高
                         ↑
     Dify              LangSmith
       \
        \          Orchestrator（目标位置）
         \                 |
应用定义 ──────────────────┼──────────────── 运行基础设施
                            |              Portainer
                            |       Temporal（横跨应用执行）
                         ↓
                 通用基础设施/执行
```

上图关注 Agent 运行时维度。现有 Machine Hub 还支持显式登记的脚本服务和任务。每台机器使用独立凭证和持久化状态，日常 Hub 无需访问 PostgreSQL。试点仍需验证非交互发布脚本、异常回退、凭证轮换和多机故障处理。

## 当前实现核对

- 每台受管服务器部署一个 Hub，服务清单和多个 Agent 适配器可同时启用。控制台的「机器运维」展示已授权机器的心跳、系统、资源趋势、清单版本、TCP 或 HTTP 探测、服务、计划和近期结果。单机适配器支持受限启停、健康检查、固定版本发布、手动任务与 cron / 间隔调度。制品校验和回退由本地发布流程负责。没有通用远程终端、批量升级或自动回滚。

- 已有 PostgreSQL 持久化模型：`RuntimeNode`、`AgentInstance`、版本化配置、生命周期任务、任务事件、审计事件与 Warehouse outbox；任务支持幂等、lease、attempt fencing 和 retry schedule。
- 已有 OpenClaw 本机进程创建、独立 profile/端口/工作目录、启停、删除、模型配置、日志、WhatsApp 配对及诊断；这些实例操作通过 Machine Hub Adapter 执行，Backend 只维护 owner/catalog 镜像；消息和交易工作台属于领域应用，不是 Runtime Provider。
- 已有 Node Registry 发布制品读取、checksum/digest、Ed25519 验签、受限 Compose 生成、健康探测和单节点升级回滚。
- 已有 Runtime Node 心跳 API、Machine Hub 服务端协议、本地 SQLite inbox/outbox 客户端，以及 OpenClaw 的本机状态 Adapter；Runtime API 和旧 Messenger `/agent` 的创建、删除、模型配置、启停、日志、诊断、配对及 inventory 回报已通过真实 Backend HTTP API 做端到端测试，DingTalk 凭证以目标 Hub 专属密文传递。生产 Hub 整体升级、组织级 RBAC 和远程多机验收仍需补齐。
- 已有实例部署形态（常驻服务 / 定时任务）、Hub 本地调度器（cron / 间隔，控制面失联会阻塞新调度，恢复后最多补最近一个时隙）、运行历史与控制台的启用 / 停用 / 运行一次；Codex CLI 与 Claude Code CLI 的 Hub Adapter 以一次性任务运行真实 CLI（沙箱 / 权限模式只允许安全值，bypass 模式在协议上不可表达），已对本机安装的 CLI 验证；市场 `AgentRuntime` 制品经同一套验签后转为 typed Hub 创建命令。模型供应商凭证可随任务下发：Backend 用该 Hub 的 Fernet 密钥加密，Hub 按各 CLI 真实读取方式注入（Codex 用实例私有 `CODEX_HOME`，Claude 用 `ANTHROPIC_API_KEY`），明文不进目录与日志；未提供时沿用机器现有登录。实例可放置到任一在线并申报了对应 Adapter 的 Hub：多台合格时要求显式选择目标机器，不静默挑选。OpenClaw 的定时”运行一次”目前只是诊断探针而非 Agent 任务。详见[市场驱动的异构 Agent 实例部署设计](../integrations/marketplace-runtime-deployment.md)。
- 运行时目录展示 Hub 已上报的 Agent Runtime 能力，运维适配器单独展示（未安装的 CLI 显示为 not-installed）；Nanobot、Hermes、MCP Server 没有可操作的通用 adapter。产品不可宣称已经支持”任意 runtime 纳管”。
- 现有控制台仍使用钱包登录和 owner 隔离，尚无组织/项目/RBAC 管理后台、多租户管理员、密钥轮换界面或正式审计浏览器。
- 生命周期任务 worker 已支持安全的首期签名应用部署，但静态端口、多 Project 路由、配额、告警和备份恢复仍是上线前事项。

## 重构原则与阶段

1. **稳定协议与服务端**：版本化 JSON Schema、Hub 凭证、长命令租约和本地 inbox/outbox 已实现。仍需明确协议兼容周期和多机批量 enrollment。
2. **交付与恢复**：受控 Machine Hub 启停、凭证文件轮换、网络故障恢复和临时数据库端到端验收已有测试。仍需多发行版安装、自动升级和真实 production host 演练。
3. **Agent 工作负载**：OpenClaw、Codex CLI、Claude Code CLI 已由对应 Adapter 执行。能力缺失时会返回 unsupported。市场制品与 Runtime Instance 的通用发布兼容性需继续逐个产品验证。
4. **机器运维试点**：Machine Hub 已支持显式登记的 YeYing 服务和本机任务。Backend 用钱包 allowlist 做机器级授权，控制台可执行清单内的固定版本发布。首发不包含 SSH shell、批量升级、日志回传或自动回滚。因现有 YeYing upgrade.sh 会处理整份模块清单，需要在 deployer 侧提供单模块入口后才适合接入线上发布按钮。
5. **生产推广**：在首台机器、单个只读清单和 canary 服务上完成业务验证后，再逐步增加写操作及受限单模块发布。后续补组织级 RBAC、审批与回滚、日志安全采集、告警、凭证管理界面、灾备演练及多节点压力测试。

## 来源与置信度

- 产品职责：各产品官方文档，高置信；功能交叉部分按官方公开描述做归纳，中置信。
- 价格：各产品官方 pricing 页面，高置信为页面当前显示值；币种、套餐和用量计费会变，不视为长期价格承诺。
- 市场位置：产品类别定位，基于官方职责的分析判断，中置信；不是市场份额研究，也未覆盖所有 Agent 平台。
- 仓库现状：本仓库 API、SQLx 查询与 SQL 迁移、worker、adapter 与测试，高置信。

官方价格来源：[Dify Cloud](https://dify.ai/pricing)、[LangSmith](https://www.langchain.com/pricing)、[Portainer](https://www.portainer.io/pricing)、[Temporal Cloud](https://temporal.io/pricing)。
