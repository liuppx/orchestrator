# Machine Hub

每台受管服务器运行一个 `orchestrator-machine-hub`。它主动连接中心 Backend，上报机器资源和服务清单，领取经过授权的指令，并用本机 SQLite 记录执行状态。

## 本地开发

从本目录执行。仅编译、单元测试或查看帮助时无需启动 Backend 和 PostgreSQL。

```bash
cargo build --locked
cargo test --locked
cargo run --locked -- --help
```

联调前按[机器接入手册](../docs/operations/machine-operations.md)准备本机的身份和凭证。源码模式沿用仓库的 `backend/.env`，同名进程环境变量优先。设置 `HUB_ID`、`HUB_BACKEND_URL` 和本机状态目录。按需从[运维清单模板](operations.toml.template)创建受控清单，将其绝对路径填入 `HUB_OPERATIONS_FILE`。日常上报不需要中心数据库连接。

```bash
cargo run --locked -- --check
cargo run --locked
```

`--check` 只预检本机配置。常驻进程会领取指令和执行已启用的计划。开发时使用独立测试机器身份，避免与常驻 Hub 同机启动。

## 代码导航

| 位置 | 职责 |
| --- | --- |
| [main.rs](src/main.rs) | 命令行参数、初始化、同步循环和退出 |
| [client.rs](src/client.rs) | 心跳、清单、请求与就绪记录 |
| [enrollment.rs](src/enrollment.rs) | 接入码兑换和凭证落盘 |
| [singleton.rs](src/singleton.rs) | 每台主机的进程互斥 |
| [resources.rs](src/resources.rs) | 机器资源采样 |
| [discovery.rs](src/discovery.rs) | 服务发现和显式纳管 |
| [operations.rs](src/operations.rs) | 已授权的服务操作、任务和版本发布 |
| [commands.rs](src/commands.rs) | 命令执行、续租、超时和计划任务 |
| [runtimes.rs](src/runtimes.rs) | OpenClaw、Codex、Claude Code 适配及旧数据导入 |
| [journal.rs](src/journal.rs) 和 [hub_client.sql](sql/hub_client.sql) | 本机 SQLite、事件续传和中断恢复 |

中心端接收请求的代码在 [backend/src/hubs.rs](../backend/src/hubs.rs)。两端通过[共享校验逻辑](../crates/shared/src/protocol.rs)遵循 [Hub v1 契约](../docs/protocols/hub-v1.schema.json)。生产安装目录与源码布局的区别见[安装与升级](../docs/operations/service-release.md)。
