# Orchestrator

用一个控制台管理机器、服务、定时任务和智能体实例。中心部署 [Rust Backend](backend/README.md) 和 [React Web](web/)，每台受管服务器运行一个 [Machine Hub](hub/README.md)。

## 本地快速开始

以下命令启动控制台。需要联调机器时，另见 [Hub 本地开发](hub/README.md#本地开发)。

准备 Rust 稳定版（已用 1.97.1 验证）和 C 编译工具链、Node.js 22.12+、npm 和 PostgreSQL。在仓库根目录初始化配置和前端依赖。

```bash
test -f backend/.env || cp backend/.env.template backend/.env
(cd web && npm install)
```

编辑 `backend/.env`，填写已有数据库的 `HUB_DATABASE_URL` 和随机生成的 `HUB_SESSION_SECRET`。钱包身份与通行证还需要按[配置说明](docs/operations/configuration.md)设置身份信任目录和 Node 应用。已有配置可以沿用。

在第一个终端启动后端。首次运行和升级后执行迁移，日常启动只需最后一条命令。

```bash
cd backend
cargo run --locked -- migrate
cargo run --locked
```

在第二个终端启动前端。

```bash
cd web
npm run dev
```

打开 <http://127.0.0.1:5174/>。前端将 `/api` 请求代理到 <http://127.0.0.1:3900>。可访问[后端就绪检查](http://127.0.0.1:3900/api/v1/public/ready)确认数据库连接和迁移版本。在对应终端按 `Ctrl+C` 停止服务。

[文档入口](docs/README.md) · [核心概念](docs/architecture/核心概念.md) · [后端开发与测试](backend/README.md)
