# 部署与运维

首次部署和后续版本切换请按[Backend、Hub 安装与单服务升级](service-release.md)执行。接入现有机器、YeYing 服务和脚本任务，请按[机器运维试点](./machine-operations.md)执行。建议先上报只读清单，再逐项开放操作。仓库根目录的 README 只保留本地快速开始。

## 配置

在每个环境使用同一个配置路径。首次部署从对应版本目录创建：

```bash
test -f backend/.env || install -m 0600 backend/.env.template backend/.env
```

编辑 `backend/.env`，按当前环境填写配置。生产至少设置 `ROUTER_API_KEY`、`HUB_SESSION_SECRET` 和 `HUB_INTERNAL_TOKEN`；Runtime Node 运维及 Machine Hub 凭证/受控命令管理使用独立的 `HUB_ADMIN_TOKEN`。Hub 凭证由内部 API 签发、数据库仅存摘要；签发响应中的 token 只显示一次，部署者需立即注入 Hub 本机凭证库。当前管理员 API 尚无用户级 RBAC，只能在受控运维网络经 HTTPS 调用，不得暴露给普通工作台会话。生产环境还应设置 `HUB_PUBLIC_BASE_URL` 为控制台 HTTPS 地址，并配置独立的 `HUB_RUNTIME_DIR` 与 `HUB_INSTANCES_ROOT`。建议将 `HUB_SESSION_COOKIE_SECURE_MODE` 设为 `auto` 或 `always`。该文件包含凭证，应限制为服务账号可读且不要提交到版本库。

## 构建与依赖

在构建机从仓库根目录执行源码构建检查：

```bash
cargo build --workspace --release --bins --locked
(cd web && npm install && npm run build)
```

构建机使用 Rust 稳定版、C 工具链、Node.js 22+ 和 npm。构建目标的操作系统、架构和运行库需与部署主机一致。独立服务包在包根 `bin/` 提供原生可执行文件，源码构建产物在 `target/release/`。Backend 与 Hub 分包部署，均无需安装 Cargo。以下命令在服务包根目录执行，源码构建时将 `bin/` 换成 `target/release/`。

服务脚本会在启动时检测运维命令依赖，缺少 `jq`、`curl` 或 `ps` 时按系统包管理器安装。Backend 进程在接受 HTTP 请求前自动应用 PostgreSQL 中尚未执行的迁移，`starter.sh start` 会等到 readiness 成功再返回。PostgreSQL 服务、数据库、账号和网络访问仍需预先提供，启动不会创建数据库或生成生产凭证。运行服务的用户需要 root、免密 sudo 或 macOS Homebrew 权限，才能安装系统级缺失工具。

升级前保留上一版服务包，备份 PostgreSQL、服务包根目录的 `.env`、Hub 本机 SQLite、实例目录及本机密钥。服务进程停止后，下一次启动会检查 schema 并应用待执行迁移。迁移失败时 Backend 不会开始监听。保留原 schema 版本记录、Hub ID、凭证和本机状态路径。若需回退，先停止新进程并核对数据库版本，恢复匹配的服务包和备份。

如需由控制面管理 OpenClaw 实例，按环境准备 OpenClaw。

```bash
bash scripts/setup/openclaw_prepare.sh install
bash scripts/setup/openclaw_prepare.sh configure
bash scripts/setup/openclaw_prepare.sh patch
```

## 服务启停

Orchestrator 控制面以本机 Rust 二进制进程运行，由仓库脚本管理；不通过 Docker 镜像或 Compose 启动。生产启停命令如下。

```bash
bash scripts/starter.sh start
bash scripts/starter.sh restart
bash scripts/starter.sh stop
```

默认访问地址为 `http://127.0.0.1:3900/`。启动脚本从源码模式的 `backend/.env` 或扁平服务包根目录的 `.env` 读取配置；服务包要求设置外置的 `HUB_RUNTIME_DIR` 和 `HUB_INSTANCES_ROOT`。

## Machine Hub 协议联调

每台受管服务器部署一个 Hub。独立包构建、升级顺序、按机器签发凭证、组合适配器和系统级单元见[机器接入手册](machine-operations.md)。下列用户级服务和 LaunchAgent 是替代安装方式，选择其中一种即可。源码模式读取 `backend/.env`，扁平 Hub 包读取根目录 `.env`，从旧单元升级时把原来命令行启用的运行时写入 `HUB_RUNTIME_ADAPTERS`。

Hub 客户端提供模拟 Adapter 和 OpenClaw typed Adapter，状态库带单进程锁，且每次请求都会从 `0600` 凭证文件读取 token，因此可在保留旧凭证有效期内原子替换文件完成无停机轮换。当前仓库提供本地预检脚本及 systemd user / macOS LaunchAgent 模板；它们覆盖单机安装、启动、重启和日志查看，尚不包含自动升级/回滚、完整进程隔离或远程多机生产验收。真实 staging 验收步骤见[Machine Hub staging 验收](./hub-staging-acceptance.md)。先为机器 Hub 签发凭证，将 token 保存到独立 `0600` 文件，并在每台受管机器上配置 `HUB_ID`、`HUB_BACKEND_URL`、`HUB_CREDENTIAL_FILE`、可持久化的 `HUB_CLIENT_STATE_DB`；若启用 DingTalk 实例创建，需在 Hub 设置本机 `HUB_COMMAND_ENCRYPTION_KEY`，并在 Backend 的 `HUB_COMMAND_ENCRYPTION_KEYS` JSON map 中为该 Hub ID 配置同一 key。每台 Hub 应使用独立 key。日常 Hub 运行不需要 `HUB_DATABASE_URL`。中心 Backend 按各台机器的 `HUB_ID` 配置授权；非回环地址必须使用 HTTPS。安装服务包后检查本地配置。

```bash
scripts/run_machine_hub.sh --check
```

`.env` 由 runner 的服务工作目录加载。先编辑对应模板，把 `__REPO_ROOT__` 替换为仓库绝对路径；launchd 模板还需把 `__USER_HOME__` 替换为该 macOS 用户的 home 目录。确保服务用户的 `PATH` 能找到 `openclaw`、`ps` 和 `lsof`。当网关重写进程名时，Hub 会核对监听端口所属的 PID，并且仓库、`.env`、本机 Runtime 目录只允许可信用户访问。服务运行时同样会先执行本地预检，再启动 Hub；停掉本机常驻 Hub 后可用 `scripts/run_machine_hub.sh --once` 调试一个周期。

Linux systemd user service：

```bash
mkdir -p ~/.config/systemd/user
cp deploy/systemd/orchestrator-machine-hub.service ~/.config/systemd/user/
# 编辑刚复制的 unit，将 __REPO_ROOT__ 替换为仓库绝对路径
systemctl --user daemon-reload
systemctl --user enable --now orchestrator-machine-hub.service
systemctl --user status orchestrator-machine-hub.service
journalctl --user -u orchestrator-machine-hub.service -f
```

需要在用户未登录时也运行的机器，可按系统策略启用该用户的 lingering。停止/卸载：

```bash
systemctl --user disable --now orchestrator-machine-hub.service
rm ~/.config/systemd/user/orchestrator-machine-hub.service
systemctl --user daemon-reload
```

macOS LaunchAgent：

```bash
mkdir -p ~/Library/LaunchAgents ~/Library/Logs
cp deploy/launchd/com.yeying.orchestrator.machine-hub.plist ~/Library/LaunchAgents/
# 编辑 plist，将 __REPO_ROOT__ 和 __USER_HOME__ 替换为真实绝对路径
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.yeying.orchestrator.machine-hub.plist
launchctl print gui/$(id -u)/com.yeying.orchestrator.machine-hub
tail -f ~/Library/Logs/orchestrator-machine-hub.log
```

卸载 LaunchAgent：

```bash
launchctl bootout gui/$(id -u)/com.yeying.orchestrator.machine-hub
rm ~/Library/LaunchAgents/com.yeying.orchestrator.machine-hub.plist
```

Hub 收到 SIGTERM 或 SIGINT 后取消当前同步并退出。正在同步等待的脚本或 CLI 任务会终止。重启时必须复用同一份 SQLite 状态库，以便继续投递事件并将未完成的运行标记为 `unknown`。

OpenClaw Adapter 从 Hub 本机状态文件发现实例，并通过 Hub 执行 `create_instance`、`inspect_instance`、`start_instance`、`stop_instance`、`delete_instance`、`update_instance_model`、`get_instance_logs`、`diagnose_instance` 和 `pair_whatsapp`；restart 和任意命令仍不支持。运行时控制台及旧 Messenger `/agent` API 会由 Backend 校验用户实例所有权后，经 Hub command queue 下发并等待终态回报。DingTalk client secret 在数据库中只保存按目标 Hub key 加密的 Fernet 密文，Hub 解密后写入本地 Secret Store。日志结果在 Hub 侧脱敏、限长并使用相对路径；配对命令恢复不确定时报告 unknown，不会重复启动。Hub 离线或未上报能力时请求失败，不会回退到 Backend 直接操作进程。首次迁移已有实例时，在 Hub 临时配置旧数据源的 `HUB_DATABASE_URL`，执行：

```bash
bin/orchestrator-machine-hub --migrate-openclaw-state
```

该命令只复制实例元数据与本地密钥，不删除源数据库或运行目录。复制完成后从日常 Hub 配置中移除 `HUB_DATABASE_URL`。`--simulate` 仍只上报虚构实例用于协议联调；`--once` 可执行一轮同步后退出。Hub 本地 SQLite 数据包含 inbox/outbox cursor，不能删除或在重装后重建，否则可能无法续接 Backend 的事件 sequence。

Hub 每轮只领取一条命令。执行期间每隔约 15 秒续租一次，续租失败或达到指令截止时间时取消执行并记录 `unknown`。脚本或 CLI 任务自身超时时，Hub 先向进程组发送 SIGTERM，300 毫秒后用 SIGKILL 清理剩余进程。任务被取消时直接终止进程组。已脱离进程组的后代以及外部服务产生的副作用需要单独核实。

OpenClaw Gateway 是独立常驻进程。WhatsApp 配对命令返回的是进程启动结果，常驻 Hub 对配对进程的默认监控时限为 300 秒，可用 `HUB_OPENCLAW_COMMAND_TIMEOUT_SECONDS` 调整。超时后先发送 SIGTERM，3 秒后再发送 SIGKILL。Hub 退出后不再监控已启动的配对进程。生产环境应使用常驻模式，避免用 `--once` 发起配对。

## 健康检查

```bash
curl -sS http://127.0.0.1:3900/api/v1/public/health
curl -sS http://127.0.0.1:3900/api/v1/public/ready
curl -sS http://127.0.0.1:3900/api/v1/public/version
bash scripts/health-check.sh --level all
bash scripts/test.sh --suite smoke
```

## 打包发布

先提交本次变更，确认工作区干净并安装 `jq` 和 `tar`。下面以本地验证版本为例。正式发布时使用实际版本号、标签提交和对应的源码提交。打包脚本要求输出目录为空，且不会创建或推送标签。

```bash
output_dir=$(mktemp -d)
bash scripts/package.sh --ref HEAD --source-commit HEAD --version 0.1.0 --output-dir "$output_dir"
cat "$output_dir/release-manifest.json"
```

清单包含独立的 `orchestrator-service`、`orchestrator-hub-service` 和 `orchestrator-web`。每个服务包只带对应服务、配置模板、升级工具和所需脚本。真实配置、凭证、数据库和运行数据保留在部署主机。两种服务独立安装与升级，细节见[单服务升级手册](service-release.md)。

生产 Nginx 将 `/opt/deploy/static/orchestrator-web/current` 作为站点 root，并仅把 `/api/` 代理到 Orchestrator 服务端口。部署前先迁移并验证 Nginx 配置，再启用 `static-units.conf` 对应静态单元。

```nginx
server {
    root /opt/deploy/static/orchestrator-web/current;
    location ^~ /api/ {
        proxy_pass http://127.0.0.1:3900;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    }
    location / { try_files $uri $uri/ /index.html; }
}
```

### Web 自动升级

在运行 Nginx 的机器上，将以下一行加入 Deployer 的 `operator/upgrade/static-units.conf`，末列替换为该机可访问的实际站点源地址。已有同名条目时更新原行。先确认站点的 `/index.html` 与当前发布目录的入口一致。

```text
orchestrator orchestrator-web orchestrator-web https://orchestrator.example.com
```

服务清单 `upgrade-modules.conf` 只负责 Backend 和 Hub。进入 Deployer 的 `operator/upgrade` 目录执行 `./upgrade.sh --download-only`，确认发布清单、静态目标与制品校验通过，再由原有升级任务切换 Web 的 `current`。与 Tester 共用机器时保留既有全量测试锁。核对升级日志中的 `static deployment completed` 或版本一致记录，并检查以下三项。

- `readlink /opt/deploy/static/orchestrator-web/current` 指向预期版本目录。
- 线上 `/machines` 返回的入口脚本文件名和内容与新目录一致，访问脚本返回 JavaScript。
- `/api/v1/public/version` 返回预期 Backend 版本，`/api/v1/public/ready` 返回预期迁移版本。

## 目录用途

- [运行时数据分类与保留规划](../architecture/data-structure.md)
- 生产数据库首次启用前：在服务包根 `.env` 设置 `HUB_DATABASE_URL`，执行 `bin/orchestrator migrate`，再按[运行时数据结构与迁移说明](../architecture/data-structure.md)的停写、备份和空库导入步骤迁移旧 JSON。
- Warehouse 归档是独立 worker：配置 `YEYING_WAREHOUSE_URL` 和短期 scoped `YEYING_WAREHOUSE_TOOL_TOKEN` 后，在单独进程运行 `bin/orchestrator-outbox-worker`；修正永久错误后可用 `bin/orchestrator-outbox-worker --retry-failed --once` 重新排队。未配置凭据时 worker 拒绝启动，不影响控制面。
- 应用生命周期执行器是独立 worker：只有在完成 Node runtime 凭证、`NODE_TRUSTED_PUBLISHER_KEYS`、Docker Compose v2、应用配置权限和反向代理评审后，显式设置 `HUB_RUNTIME_EXECUTOR_ENABLED=true`，再运行 `bin/orchestrator-runtime-worker`。Docker Compose 仅用于启动/停止被管理的应用容器，不用于启动 Orchestrator 控制面。worker 只接受精确 SemVer，验证 Node 返回的 checksum、release digest、Ed25519 签名和 runtime 安全子集，然后生成受限 Compose；不会直接执行发布者提交的 Compose 或任意 shell。当前 host port 仍为 release 静态端口，单节点多 Project 调度和租户路由尚未完成。
- `runtime/`：控制面状态、日志和托管智能体实例数据；不要作为源码清理。
- `runtime/instances/<id>/workspace/`：控制面为每个实例生成的独立工作区。
- `runtime/applications/<owner-hash>/<app-id>/`：已验证 release、生成的 Compose 和回滚材料；`runtime/app-config/<owner-hash>/<app-id>.json` 是节点本地 `0600` 配置，不提交 Git、不写任务 payload。
- `output/`：打包产物目录。

## 应用生命周期 worker

Node 端为 Orchestrator Runtime Agent 实例设置随机 token，并将其 SHA-256 配置到 `appStoreAgent.instances[instanceId].tokenSha256`。在 Orchestrator 设置相同的 `NODE_RUNTIME_INSTANCE_ID` 和原始 token。`NODE_TRUSTED_PUBLISHER_KEYS` 必须按发布者 `key_id` 配置 PEM Ed25519 公钥，例如 JSON 字符串映射 `{"publisher-key-id":"-----BEGIN PUBLIC KEY-----\n...\n-----END PUBLIC KEY-----\n"}`。公钥需通过 Node 已登记发布者配置独立核对，不接受从 release 本身学习新 key。

示例：

```dotenv
HUB_WORKER_TOKEN=<独立随机 worker token>
HUB_RUNTIME_EXECUTOR_ENABLED=true
NODE_REGISTRY_URL=https://node.example.com
NODE_RUNTIME_INSTANCE_ID=<Node Runtime Agent instance id>
NODE_RUNTIME_AGENT_ID=orchestrator
NODE_RUNTIME_TOKEN=<Node Runtime Agent 原始 token>
NODE_TRUSTED_PUBLISHER_KEYS='{"publisher-key-id":"-----BEGIN PUBLIC KEY-----\n...\n-----END PUBLIC KEY-----\n"}'
HUB_APPLICATIONS_DIR=/var/lib/orchestrator/applications
HUB_APPLICATION_CONFIG_DIR=/var/lib/orchestrator/app-config
HUB_APPLICATION_PUBLIC_BASE_URL=https://apps.example.com
```

凭证应通过服务管理器的 secret/environment 注入，或限制 `backend/.env` 只有服务账号可读。每个 Project/app 的配置文件路径为 `<HUB_APPLICATION_CONFIG_DIR>/<owner-hash>/<app-id>.json`；`owner-hash` 是 `sha256(X-YeYing-Instance UTF-8)[:24]`。文件只包含 runtime manifest 声明的白名单来源，如 `DB_HOST`、`DB_PASSWORD`、`REDIS_HOST` 或 `S3_SECRET_ACCESS_KEY`，目录权限 `0700`、文件权限 `0600`。例如：

```bash
PROJECT_INSTANCE_ID=project-local
OWNER_HASH=$(printf %s "$PROJECT_INSTANCE_ID" | openssl dgst -sha256 | awk '{print substr($NF,1,24)}')
install -d -m 700 "$HUB_APPLICATION_CONFIG_DIR/$OWNER_HASH"
chmod 600 "$HUB_APPLICATION_CONFIG_DIR/$OWNER_HASH/ai.json"
```

`ai.json` 由运维人员通过安全渠道创建，结构如 `{"DB_HOST":"127.0.0.1","DB_PASSWORD":"<secret>"}`。不要将真实 secret 放入命令行参数、工单、生命周期请求或 Git。worker 会把值写入每个已安装版本权限为 `0600` 的 `runtime.env`；卸载成功后清除版本部署副本，保留管理员维护的源配置文件。

应用只绑定 `127.0.0.1:<runtime.json.service.host_port>`，需要独立反向代理才能访问。host port 当前来自发布制品，不按 Project 动态分配；相同应用在一个节点上的多 Project 安装会发生端口冲突，多租户公网服务上线前必须完成端口预留和租户路由。容器被限制为只读 rootfs、移除 Linux capabilities、禁用新增特权、限制 256 PIDs/512 MiB/1 CPU，并把 `/tmp` 设为临时目录；需要持久卷或额外权限的应用暂不兼容。
