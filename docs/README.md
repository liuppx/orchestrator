# Orchestrator 文档

本文是 Orchestrator 仓库文档入口，帮助社区团队、值班人员和集成开发者按任务找到当前说明。Orchestrator 面向自有机器上的服务、计划任务和 Agent Runtime，提供统一的控制面。本文档覆盖产品边界、已实现能力、跨服务集成和运维流程。项目介绍和本地启动命令以仓库根目录 [README](../README.md) 为入口，领域概念从[核心概念](architecture/核心概念.md)开始。

## 推荐阅读路径

- 初次了解产品时，先读[系统架构与产品边界](architecture/system-architecture.md)，再读[控制面能力与接口](architecture/control-plane-overview.md)确认当前交付范围。
- 了解生产机器、Hub、本机服务和控制台如何形成控制闭环时，阅读[生产机器控制面详细设计](architecture/生产机器控制面设计.md)。
- 接入机器、管理服务或执行计划任务时，按[机器运维接入手册](operations/machine-operations.md)完成授权和节点配置，再按[Machine Hub staging 验收清单](operations/hub-staging-acceptance.md)验证。生产启停、升级和 worker 操作见[部署与运维](operations/deployment.md)。
- 开发控制面或排查持久化时，阅读[数据结构与保留边界](architecture/data-structure.md)和[Hub 架构决策](architecture/hub-architecture-adr.md)。[控制面技术设计](architecture/control-plane-design.md)保留 2026-10-31 的历史快照，用于理解设计背景。Hub v1 的机器可读契约在[协议 JSON Schema](protocols/hub-v1.schema.json)。
- 对接 YeYing Project 和 Node Registry 时，阅读[Project 应用生命周期集成](integrations/node-runtime-protocol.md)。市场制品与异构 Runtime 的设计和实现进度见[市场部署记录](integrations/marketplace-runtime-deployment.md)，其中 Project 侧流程、真实 Node Registry 联调和生产多机验收仍待完成。
- 查询配置来源时，以 `backend/.env.template` 及[配置说明](operations/configuration.md)为准。仓库各目录职责见[仓库结构说明](operations/repository-layout.md)。

## 文档目录

- [`architecture/`](architecture/) 说明项目概念、领域边界、当前能力、技术设计、数据结构和关键架构决策。
- [`integrations/`](integrations/) 说明与 YeYing Project、Node Registry 及市场制品的集成。
- [`operations/`](operations/) 提供配置、部署、机器接入、验收和排障手册。
- [`openapi/`](openapi/) 保存 [HTTP API 契约](openapi/orchestrator.json)。
- [`protocols/`](protocols/) 保存 Orchestrator 维护的跨组件机器可读协议。当前包括 Hub v1 JSON Schema。
- [`archive/legacy/`](archive/legacy/) 保存只用于追溯的历史文档，不作为当前操作依据。

### 架构

- [核心概念](architecture/核心概念.md)
- [系统架构与产品边界](architecture/system-architecture.md)
- [生产机器控制面详细设计](architecture/生产机器控制面设计.md)
- [控制面能力与接口](architecture/control-plane-overview.md)
- [HTTP 接口兼容与升级顺序](openapi/README.md)
- [控制面技术设计历史快照（2026-10-31）](architecture/control-plane-design.md)
- [数据结构与保留边界](architecture/data-structure.md)
- [Hub 架构决策](architecture/hub-architecture-adr.md)

### 集成

- [Project 应用生命周期集成](integrations/node-runtime-protocol.md)，说明 Project 到 Orchestrator、生命周期 worker 和 Node Registry 的应用部署边界。
- [市场制品与异构 Runtime 集成设计和实现记录](integrations/marketplace-runtime-deployment.md)，Backend 与 Hub 链路已有实现，外部集成和生产验收仍有缺口。

### 运维

- [部署与运维](operations/deployment.md)
- [Backend、Hub 安装与单服务升级](operations/service-release.md)
- [机器运维接入](operations/machine-operations.md)
- [配置说明](operations/configuration.md)
- [Machine Hub staging 验收](operations/hub-staging-acceptance.md)
- [仓库结构说明](operations/repository-layout.md)
- [OpenClaw 经 Claude Code 连接 Router 手册](operations/openclaw-claude-router.md)

## 状态与权威来源

文档中的状态使用以下含义。当前实现表示已有代码或经过验证的操作步骤。已采纳待实施表示架构决策已确定，但有明确的实现或验收缺口。提案表示尚未实现且仍需评审。历史归档表示仅为回溯保留。

- 项目术语以[核心概念](architecture/核心概念.md)为准，系统边界以[系统架构](architecture/system-architecture.md)为准。
- 当前实现能力以[控制面能力与接口](architecture/control-plane-overview.md)、系统架构中的实现核对、实际代码和测试为准。[控制面技术设计](architecture/control-plane-design.md)是 2026-10-31 的历史快照，不作为当前实现状态的权威来源。协议字段以对应的机器可读契约为准。
- Hub v1 的消息结构以 [`hub-v1.schema.json`](protocols/hub-v1.schema.json) 为准。HTTP 路由和请求字段以 [OpenAPI 契约](openapi/orchestrator.json) 为准。Rust 服务在编译时嵌入这份文件，并通过 `/openapi.json` 提供相同内容。
- 数据库结构以 `backend/sql/` 迁移为准，数据用途和备份边界见[数据结构说明](architecture/data-structure.md)。
- Orchestrator 后端配置以 [`backend/.env.template`](../backend/.env.template) 为准，其他 Agent、脚本的配置以其目录内模板为准。
- 部署和故障处理步骤以 `operations/` 下对应手册及实际脚本为准。旧内容见 `archive/legacy/`，不能据此推断当前产品能力。

当前文档中，[Hub 架构决策](architecture/hub-architecture-adr.md)已采纳并部分实现，Hub 自动安装升级、完整版本治理和 RBAC 仍有缺口。[市场制品集成记录](integrations/marketplace-runtime-deployment.md)描述已交付的 Backend/Hub 能力及尚未完成的外部联调和生产验收。旧路径兼容入口包括 [`OpenClaw.md`](OpenClaw.md)、[`openclaw-cn-runbook.md`](openclaw-cn-runbook.md) 和 [`github机器人部署手册.md`](github机器人部署手册.md)。它们只保留迁移提示或指向 Agent 自有手册，当前产品入口始终是本索引和根 README。

## 文档维护

新增、移动、重命名或删除文档时，更新本索引、根 README 中的入口以及所有仓库内引用。一个专题只保留一个权威正文，其他位置应链接回正文。涉及实现状态时，依据代码、配置模板、测试和可验证操作结果标注状态，不能把目标行为写成已交付能力。新增文档前先确认目录职责，避免创建空目录或复制其他文档的完整内容。
