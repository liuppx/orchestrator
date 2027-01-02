# Orchestrator 控制面能力与接口

本文概述当前交付的控制面能力、主要 API 和生产边界。产品定位与领域关系见[系统架构](system-architecture.md)，生产机器与 Hub 的端到端目标架构见[生产机器控制面详细设计](生产机器控制面设计.md)，关键术语见[核心概念](核心概念.md)。[控制面技术设计](control-plane-design.md)保留 2026-10-31 的历史快照。

## 当前实现

- 用户可通过钱包身份或通行证身份建立登录会话。Runtime 实例按会话所属钱包隔离，机器操作另由配置的机器级钱包 allowlist 授权。
- Backend 维护 Hub 凭证、心跳、inventory、命令、事件和实例目录。Hub 通过 HTTPS 主动连接 Backend，并在本机执行类型明确的命令。
- OpenClaw Adapter 支持实例发现、创建、启动、停止、删除、模型配置、日志、诊断及 WhatsApp 配对。
- Codex CLI 与 Claude Code CLI Adapter 支持受限的一次性任务，可由 Hub 本地调度器按计划触发。创建 Runtime 实例时可指定符合该 Runtime 能力的在线 Hub，多台合格机器不会被静默选择。
- 机器运维支持活动目录和指定 systemd 单元发现。候选项只有确认纳管后才能执行本机授权的动作。`adopt_service` 和 `unmanage_service` 沿用机器命令 API，可由 `HUB_MACHINE_ADOPTERS` 中的按机器授权钱包或全局接入管理员执行。该授权只开放机器查看和服务纳管变更。机器启停、发布和任务命令仍需 `HUB_MACHINE_OPERATORS` 权限。
- 每台机器可用一个 Hub 同时启用服务清单、计划任务和多种运行时。机器运维工作台展示主机资源及一小时趋势、清单编号、探测时间与陈旧状态，并执行授权的服务操作、固定发布脚本、健康检查及手动或计划任务。
- Node Registry 的签名 `AgentRuntime` 制品可由生命周期 worker 验签后转成经过 schema 校验的 Hub 命令，安装到匹配 Runtime Adapter 的目标机器。现有 Compose 社区应用继续走受限的单节点部署链。
- 机器操作员可以为本机授权的脚本[在线发布任务](../operations/machine-operations.md#在线发布-hub-托管任务)。Backend 保存版本，Hub 通过心跳同步并在清单中回报应用版本。Hub 在运行前重新验证指纹。启用计划和立即运行各自需要独立确认。

- [任务中心](../operations/machine-operations.md#跨机器任务中心)按机器和任务展示系统 cron 报告与 Hub 实际执行，区分计划开关、预计下次时间和执行结果。[发布](../operations/machine-operations.md#6-发布和回退)按机器核对固定目标版本并进入单服务部署确认。
- [系统计划](../operations/machine-operations.md#系统计划发现和纳管)由 Hub 按本机配置只读发现，Backend 保存纳管关系，计划缺失时可触发告警。控制台不向发现的计划下发执行指令。
- Backend 在后台巡检[告警](../operations/machine-operations.md#告警处理与恢复)，记录处理与恢复状态。可为所有机器配置共享 Webhook，通知链接经登录后按当前钱包授权定位。
- PostgreSQL 保存控制面对象、任务状态、事件和审计元数据。Hub 本地状态与 Runtime 工作目录保存在各自的持久化路径。

功能细节和安全约束以[生产机器控制面详细设计](生产机器控制面设计.md)、[机器运维接入手册](../operations/machine-operations.md)及其对应代码和测试为准。

## 尚未完成的生产能力

- Nanobot、Hermes 和任意 MCP Server 没有可供控制台操作的通用 Runtime Adapter。支持 Codex、Claude Code、OpenClaw 不代表支持任意 Runtime。
- OpenClaw 的计划任务“运行一次”仍是诊断探针，Agent 定时 CLI 任务目前由 Codex 和 Claude Code Adapter 承载。
- Hub 已有脚本和 macOS LaunchAgent/systemd user 启动模板，但自动安装、滚动升级、回滚、版本兼容治理和完整远程多机验收仍未完成。
- 产品有钱包级资源隔离和机器级 allowlist，没有组织角色、细粒度 RBAC、审批流和多人会签界面。
- 尚未完成多渠道通知路由、备份恢复演练、密钥轮换管理界面、日志安全采集和多租户容量治理。
- AgentRuntime 市场制品的服务端链路已有实现，但 Project 侧操作流程和真实 Node Registry 联调仍需验收。Compose 应用部署仍是单节点形态，静态 host port、多 Project 路由和租户公网入口尚未完成。

上述能力在生产启用前应逐项经过对应环境验收。测试通过和接口存在不能替代预发布或生产环境验收证据。

## 主要接口范围

Web 调用 Backend API，不直连 Hub。机器操作按登录钱包和机器授权校验。

- `GET /api/v1/public/machine/enrollments` 查询接入权限和待接入记录。同路径 POST 为指定新机器 ID 签发一次性接入码。`POST /api/v1/public/machine/enrollments/{id}:revoke` 撤销本人签发的未用码。
- Hub 通过 `POST /api/v1/internal/hubs/{hub_id}/enroll` 兑换独立机器凭证。只在首次安装过程中使用，具体流程见[机器接入手册](../operations/machine-operations.md)。
- `GET /api/v1/public/machines` 返回最近心跳、资源采样、清单、服务观测状态和[当前告警](../operations/machine-operations.md#机器当前告警)。CPU、内存、根分区的缺失值表示未知。
- `GET /api/v1/public/machines/{hub_id}/resources` 返回最近一小时的分钟采样。执行历史见同级 `activity`。
- `POST /api/v1/public/machines/{hub_id}/commands` 需带 `target_instance_id`、`target_revision`、`operation` 和 `request_id`。确认版本来自目标条目，独立于每次轮询增长的 `inventory_revision`。过期或冲突返回 409，调用方应刷新并重新确认。相同请求重发可取回原命令回执。

Runtime 控制台主要使用以下公开接口族。

- `GET /api/v1/public/runtime/providers` 查询当前由 Hub 申报的 Runtime 能力。
- `GET /api/v1/public/runtime/instances` 查询当前用户可见实例目录和状态。
- `POST /api/v1/public/runtime/instances` 创建 OpenClaw 实例或受支持的 CLI 任务。
- `/api/v1/public/runtime/instances/{id}/actions/*` 更新实例期望状态、触发计划任务或删除实例。
- 日志、诊断、配对及运行历史路由按 Adapter 能力分别提供。

Hub 端使用带版本的机器协议，权威消息约束见[Hub v1 JSON Schema](../protocols/hub-v1.schema.json)。Project 应用生命周期接口见[Project 应用生命周期集成](../integrations/node-runtime-protocol.md)。HTTP 路由和请求结构见 [OpenAPI 契约](../openapi/orchestrator.json)。服务通过 Rust、Axum 和 SQLx 实现，运行时可访问 `/openapi.json`。

## 启动与运维

本地前后端启动命令见仓库根目录 [README](../../README.md)。生产安装、配置、启停和升级入口见[部署与运维](../operations/deployment.md)。运行数据用途、敏感度和备份边界见[数据结构与保留规划](data-structure.md)。
