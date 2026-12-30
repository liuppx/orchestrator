# Orchestrator Rust 后端

本地前后端启动见[快速开始](../README.md)。从仓库根目录或本目录启动时，服务读取同一份 `.env`，同名进程环境变量优先。生产安装、机器接入和独立进程的操作见[运维文档](../docs/operations/deployment.md)。

## 代码入口

- `src/main.rs` 和 `src/lib.rs` 负责中心服务启动、Axum 路由和请求校验。配置加载位于[共享库](../crates/shared/src/config.rs)。HTTP 路由定义来自[OpenAPI](../docs/openapi/orchestrator.json)，协议消息见[Hub v1](../docs/protocols/hub-v1.schema.json)。两份契约均在编译时嵌入，构建时需要完整仓库。
- `src/auth.rs` 管理钱包、通行证和签名会话。`src/catalog.rs`、`src/hubs.rs` 和 `src/tasks.rs` 管理实例、机器、指令和 Project 任务。`src/workspaces.rs` 对接独立业务智能体。
- 受管机器进程单独维护在 [hub/](../hub/README.md)。`src/workers/` 负责 Node 发布包验证、应用部署和 Warehouse 投递。
- `src/db.rs` 通过 SQLx 执行 `sql/0001_*.sql` 起的 PostgreSQL 迁移并复用历史版本表。Backend 每次启动时会在 PostgreSQL advisory lock 内自动应用未执行的迁移。新增变更需追加脚本并注册版本。PostgreSQL 服务、数据库和账号需由环境先准备好。机器本地记录由 [Hub SQLite](../hub/sql/hub_client.sql) 管理。

## 验证

在 `backend/` 目录执行以下命令，验证中心服务和 worker。默认构建产物位于仓库根目录的 `target/`。

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked --release --bins
```

对隔离的 PostgreSQL 测试库执行集成测试时，设置 `ORCHESTRATOR_TEST_DATABASE_URL`。测试创建独立 schema，结束时删除它。测试不读取开发环境的数据库连接。

```bash
ORCHESTRATOR_TEST_DATABASE_URL=postgresql://localhost/orchestrator_test cargo test --locked --test postgres -- --ignored
```

涉及机器的集成测试会自动构建并启动工作区中的 Hub。请在没有常驻 Hub 的测试机运行。在仓库根目录执行 `cargo test --workspace --locked` 验证所有 Rust 包。浏览器端到端测试在社区 tester 仓库的 `products/orchestrator/` 维护。
