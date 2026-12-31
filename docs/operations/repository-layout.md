# 仓库结构

控制台由 Web 和 Backend 组成。每台受管服务器部署一个 Hub。Rust 项目在仓库根目录组成 [Cargo 工作区](../../Cargo.toml)，共用一个 `Cargo.lock`。Web 继续使用自己的 npm 工程。

## 按职责查找代码

| 目录 | 负责内容 | 入口 |
| --- | --- | --- |
| `web/` | React 控制台 | [路由与导航](../../web/src/shell/)、[业务页面](../../web/src/apps/)、[公共 API 与登录](../../web/src/platform/) |
| `backend/` | 中心 HTTP 服务、身份、机器授权、命令队列、worker 和 PostgreSQL | [开发说明](../../backend/README.md)、[入口](../../backend/src/main.rs)、[机器接口](../../backend/src/hubs.rs) |
| `hub/` | 受管机器上的常驻进程、服务操作、运行时和本机 SQLite | [开发说明](../../hub/README.md)、[入口](../../hub/src/main.rs)、[运维清单模板](../../hub/operations.toml.template) |
| `crates/shared/` | 两端共享的协议校验、配置解析、受控进程和本地文件操作 | [共享库](../../crates/shared/src/lib.rs)、[协议校验](../../crates/shared/src/protocol.rs) |
| `tools/release/` | 校验制品、安装、升级和失败回退 | [发布工具](../../tools/release/src/main.rs)、[测试](../../tools/release/tests/release.rs) |
| `agents/` | 被管理的智能体实现与资源 | [OpenClaw](../../agents/openclaw/)、[自定义智能体](../../agents/custom/)、[Nanobot](../../agents/nanobot/) |
| `scripts/` 和 `deploy/` | 构建、启停、验收、系统服务模板 | [打包](../../scripts/package.sh)、[运维说明](service-release.md) |

## 开发边界

- 在 Backend 维护钱包登录、权限、命令签发和审计。中心数据库变更追加到 [backend/sql](../../backend/sql/)。
- 在 Hub 维护主机采集、指令执行和服务适配。机器日志与未上报事件由 [Hub SQLite](../../hub/sql/hub_client.sql) 保存。Hub 和 Backend 各自依赖共享库，双方通过 HTTPS 通信。
- 调整协议时同步核对 [JSON Schema](../protocols/hub-v1.schema.json)、[OpenAPI](../openapi/orchestrator.json)、协议校验以及[跨进程测试](../../backend/tests/postgres.rs)。
- 新的 Web 业务页面放在 `web/src/apps/`，复用 `platform/` 的 API、身份和类型定义，导航由 `shell/` 维护。
- 源码使用 [backend/.env.template](../../backend/.env.template)。发布包从源码导出时各自扁平化为 `orchestrator-service/` 和 `orchestrator-hub-service/`，直接包含 `.env.template`、`bin/`、`scripts/` 与 `version`。Hub 的制品单元名为 `orchestrator-hub-service`，部署模块名为 `orchestrator-hub`。Backend 包额外包含 `agents/`，Hub 包额外包含 `operations.toml.template`。源码目录保持不变，生产配置使用包根的 `.env`。

## 辅助目录和本机数据

`data/` 与 `examples/` 保存示例数据，`docs/archive/` 保留历史资料。Rust 默认输出到根目录 `target/`，显式传入 `--target-dir` 时以命令为准。Web 输出到 `web/dist/`。源码模式默认在 `runtime/` 下按需创建控制面状态、机器凭证、SQLite 和实例目录。该目录由 Git 忽略，禁止整目录当作缓存清理。生产配置使用发布目录外的持久化路径。运行数据、构建结果和真实凭证不提交 Git，保留策略见[运行时数据规划](../architecture/data-structure.md)。
