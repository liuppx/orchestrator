# Orchestrator

用一个控制台管理机器、服务、定时任务和智能体实例。中心部署 [Rust Backend](backend/README.md) 和 [React Web](web/)，每台受管服务器运行一个 [Machine Hub](hub/README.md)。

## 本地快速开始

以下命令启动控制台。需要联调机器时，另见 [Hub 本地开发](hub/README.md#本地开发)。

准备 Rust 稳定版（已用 1.97.1 验证）和 C 编译工具链、Node.js 22.12+、npm，以及已经运行并创建好数据库和账号的 PostgreSQL。前端首次启动时会检测并安装缺少的 npm 依赖。

```bash
test -f backend/.env || cp backend/.env.template backend/.env
```

编辑 `backend/.env`，填写已有数据库的 `HUB_DATABASE_URL` 和随机生成的 `HUB_SESSION_SECRET`。钱包身份与通行证还需要按[配置说明](docs/operations/configuration.md)设置身份信任目录和 Node 应用。已有配置可以沿用。

在第一个终端启动后端。启动时会连接配置的 PostgreSQL、自动应用尚未执行的数据库迁移，然后开始监听。数据库地址、数据库和账号仍需提前配置。

```bash
cd backend
cargo run --locked
```

在第二个终端启动前端。

```bash
cd web
npm run dev
```

打开 <http://127.0.0.1:5174/>。前端将 `/api` 请求代理到 <http://127.0.0.1:3900>。可访问[后端就绪检查](http://127.0.0.1:3900/api/v1/public/ready)确认数据库连接和迁移版本。在对应终端按 `Ctrl+C` 停止服务。

[文档入口](docs/README.md) · [核心概念](docs/architecture/核心概念.md) · [后端开发与测试](backend/README.md)
