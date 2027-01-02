# 配置说明

更新时间：2027-01-02

## Orchestrator 服务

源码开发时 Orchestrator 后端配置为 `backend/.env`，模板是 [`backend/.env.template`](../../backend/.env.template)。独立扁平服务包使用包根的 `.env` 和 `.env.template`。首次源码运行复制一次：

```bash
test -f backend/.env || cp backend/.env.template backend/.env
```

本地和生产使用同一文件路径，通过不同的值区分环境。后端启动和迁移从该文件读取服务配置。配置 PostgreSQL 时，Backend 在监听 HTTP 前自动应用未执行的 schema migrations。数据库服务、目标库和账号需要预先准备好。不要在仓库根目录或 `config/` 目录再维护一份 Hub/OpenClaw 服务 env；根层旧配置已移除。模板内按用途解释了监听、PostgreSQL、运行目录、Router、钱包会话、Runtime Node、管理员/Project/worker 凭证和部署 worker 参数。Machine Hub 凭证不配置为 env 明文：管理员通过内部 Hub credential API 签发，数据库只保存摘要；客户端从权限为 `0600` 的本地凭证文件加载 token。Hub 凭证 API 需要可用的 PostgreSQL。

首次接入可在中心配置 `HUB_ENROLLMENT_ADMINS` 钱包数组、高熵 `HUB_SESSION_SECRET` 和 Hub 可访问的 `HUB_PUBLIC_BASE_URL` HTTPS 源地址。默认关闭控制台接入。接入管理员默认仅管理自己添加的机器，显式设置的 `HUB_MACHINE_OPERATORS` 条目优先。`HUB_MACHINE_ADOPTERS` 可按机器指定服务纳管管理员，授权候选服务确认纳管和解除纳管，不授予机器接入或服务操作权限。签发与兑换见[接入手册](machine-operations.md)。

中心的 `HUB_CREDENTIAL_AUTO_ROTATION` 将固定 Hub ID 映射到允许自动轮换的凭证 UUID，默认值为 `{}`。只给长期安装的 Hub 开启，勿填入令牌。完整步骤和故障恢复见[机器凭证自动轮换](machine-operations.md#23-自动轮换机器凭证)。

中心可配置 `HUB_MACHINE_ALERT_CPU_PERCENT`、`HUB_MACHINE_ALERT_MEMORY_PERCENT`、`HUB_MACHINE_ALERT_DISK_PERCENT`，分别控制 CPU、内存、根分区的使用率提醒。各项默认值为 90，接受 1 到 100 的整数。修改后重启所有 Backend 副本。资源采样有效期固定为 90 秒，独立于清单时限。判断规则见[机器当前告警](machine-operations.md#机器当前告警)。

中心可选配置 `HUB_MACHINE_INITIAL_NAMES='{"machine-01":"prod-router-01"}'`。键为原 Hub ID，值按[机器命名](machine-operations.md#机器命名)填写。Backend 启动时只为已登记且没有显示名的机器写入初始值。未登记的 ID、已占用的名称和已有名称的机器会跳过。配置内重复名称或格式错误会导致预检失败。初始化后可移除此项，后续在控制台重命名，重启和心跳均保留数据库中的修改。

中心可用 `HUB_MACHINE_INITIAL_PROFILES` 批量设置已有机器的[属性](machine-operations.md#机器属性与筛选)。键为原 Hub ID，值为各字段组成的 JSON 对象，见[配置模板](../../backend/.env.template)。环境、分组、区域、云厂商最多 48 字，标签最多 24 字，使用中英文和数字，首字之后还可使用点、下划线和短横线。初始化和编辑共用校验规则。启动时仅填充已登记且属性版本为零的机器，编辑后清空也不会再次初始化。地址只写入受保护的部署配置，初始化后可移除此项。

启用服务发现时只改受管机的配置。`HUB_DISCOVERY_ROOT` 指定受信任的活动版本目录，`HUB_DISCOVERY_RULES` 设置可选的端口、HTTP 探测、明确的 systemd 单元及允许的启停动作。发现默认关闭。只有目标机器的服务纳管管理员或接入管理员能确认纳管或解除纳管。服务启停和任务执行仍需要 `HUB_MACHINE_OPERATORS` 中的机器操作权限，并受 Hub 本机规则约束。完整示例和兼容性要求见[服务发现与纳管](machine-operations.md)。

每台受管服务器在源码模式使用 `backend/.env`，安装 Hub 包时使用包根 `.env` 和一个活动 Hub。仅采集主机信息时可不启用适配器。`HUB_OPERATIONS_FILE` 指定本机运维清单的绝对路径，`HUB_RUNTIME_ADAPTERS` 可用逗号组合 `openclaw`、`codex`、`claude-code`。清单与运行时共享同一 Hub、凭证和 SQLite。配置变更后重启该单元。中心 `HUB_RUNTIME_NODE_OFFLINE_AFTER_SECONDS` 控制心跳过期时间，`HUB_INVENTORY_MAX_AGE_SECONDS` 控制清单与逐项观测的有效秒数，默认均为 90。详见[机器运维接入手册](machine-operations.md)。

在 `HUB_OPERATIONS_FILE` 内用 `[[task_templates]]` 授权可在线发布的任务脚本。模板指定本机唯一 ID、显示名、绝对路径和最长执行时间。省略时不开放在线创建。配置和校验方式见[在线发布 Hub 托管任务](machine-operations.md#在线发布-hub-托管任务)和[清单模板](../../hub/operations.toml.template)。

Machine Hub 客户端日常使用 `HUB_ID`、`HUB_BACKEND_URL`、`HUB_CREDENTIAL_FILE`、`HUB_CLIENT_STATE_DB` 和 OpenClaw 本地状态/目录配置，不依赖 `HUB_DATABASE_URL`。启用 DingTalk 实例创建时，在 Hub 配置 `HUB_COMMAND_ENCRYPTION_KEY`，并在 Backend 的 `HUB_COMMAND_ENCRYPTION_KEYS` JSON map 中为该 Hub ID 配置对应 Fernet key；每台机器必须使用独立 key，用于加密持久化命令中的 DingTalk 密钥。其他实例创建字段以类型化 JSON 传输。Hub 状态库必须持久化在本机，客户端启动会创建同路径的文件锁，同一服务器还会独立限制客户端进程数量。只有首次显式执行 `--migrate-openclaw-state` 时，才临时需要指向旧实例数据的 `HUB_DATABASE_URL`。`orchestrator-machine-hub --openclaw` 支持真实 OpenClaw 的创建、发现、检查、启动、停止、删除、模型更新、日志、诊断和 WhatsApp 配对；`--check --openclaw` 可在不联系 Backend、不创建本地状态文件的前提下验证本地配置。常驻 Hub 对 WhatsApp 配对进程的默认监控时限为 300 秒。网关单独常驻，任务超时与中断处理见[生产运维说明](./deployment.md)。该机制不保证清理主动脱离进程组的后代，也不判断外部服务端副作用。仓库附带 systemd user 和 macOS LaunchAgent 模板及 runner，覆盖基础安装和常驻运行；脚本托管的服务包支持[指定版本升级和进程回退](service-release.md)。系统单元升级、完整隔离和多机生产验收仍需单独验证。`--codex` 与 `--claude-code` 分别启用 Codex CLI 和 Claude Code Adapter，两者当前支持受限 CLI 任务而非常驻 Agent 服务。具体任务形态与策略限制见[核心概念](../architecture/核心概念.md)和[控制面技术设计](../architecture/control-plane-design.md)。`--simulate` 只用于协议联调。

### Hub 系统计划发现

`HUB_TASK_DISCOVERY` 默认为空，按需组合 `cron`、`user_cron`、`systemd`，以逗号分隔。`HUB_TASK_CRON_TIMEZONE` 设置实际调度时区。时区不确定时留空。Hub 重启后生效，无需额外进程。详见[来源边界与纳管操作](machine-operations.md#系统计划发现和纳管)。

### 告警通知

| Backend 变量 | 默认值 | 用途 |
| --- | --- | --- |
| `HUB_MACHINE_ALERT_WEBHOOK_URL` | 空 | 所有机器共用的 JSON POST 接收地址。空值关闭外发。使用 HTTPS，本地回环允许 HTTP。地址禁止用户信息、片段和重定向 |
| `HUB_MACHINE_ALERT_WEBHOOK_TOKEN` | 空 | 可选 Bearer 令牌，仅使用无空格的可打印 ASCII 字符。保存在受保护的服务环境文件中 |
| `HUB_PUBLIC_BASE_URL` | 空 | 使用控制台公开访问的站点根地址生成通知链接。未配置有效地址时 `console_url` 为空 |

所有副本应使用相同配置并一起重启。接收端会看到机器和目标标识、告警代码、级别、标题及可用的指标数据。启用后，现有待处理告警也可能发出通知。详见[处理流程](machine-operations.md#配置告警通知)和[接口说明](../openapi/README.md#告警记录与通知)。

## 数据库与登录

- `HUB_DATABASE_URL` 使用 `postgresql://用户:密码@主机:5432/库名`。旧配置的 `postgresql+psycopg://` 前缀仍可读取。迁移、导入和运行服务都读取同一份 `backend/.env`，同名进程环境变量优先。
- `HUB_SESSION_SECRET` 用于签名会话，使用足够长的随机值并持久保管。留空或保留模板占位值时，重启会使会话失效，机器管理权限也会关闭。
- `IDENTITY_TRUST_DIR` 指向 Node 发布的信任目录，包含 `manifest.json`、`issuer-metadata.json` 和 `jwks.json`。钱包身份和通行证都用它验证凭证。
- 通行证还需设置 `IDENTITY_NODE_URL`、`IDENTITY_APP_ID`，并在 Node 登记 `IDENTITY_REDIRECT_URI` 指定的完整回调地址。生产设置 `HUB_PUBLIC_BASE_URL` 为浏览器访问的 HTTPS 来源，反向代理需覆盖转发主机和协议头。
- 机器端用 `HUB_ID`、`HUB_BACKEND_URL` 与独立的 `HUB_CREDENTIAL_FILE`。配置 Codex 或 Claude Code 时可以用 `HUB_CODEX_BIN` 和 `HUB_CLAUDE_CODE_BIN` 指定可执行文件。

## 独立 Agent 配置

下列模板分别属于独立进程，不是 Orchestrator 后端的第二套配置。按各自 README 和脚本复制到同目录的本地文件；凭证只写入被 Git 忽略的本地文件。

| 模板 | 用途与目标文件 |
| --- | --- |
| [`agents/openclaw/issuer/config/github-app.config.env.template`](../../agents/openclaw/issuer/config/github-app.config.env.template) | Issuer 的 GitHub App 与 WebDAV 凭证；`bootstrap.sh` 复制为 `config/github-app.config.env` |
| [`agents/openclaw/issuer/config/openclaw.json.template`](../../agents/openclaw/issuer/config/openclaw.json.template) | Issuer 专属 OpenClaw/飞书配置；复制为 `config/openclaw.json`。它包含飞书应用、群白名单、Router 和 Gateway 配置，不是 Orchestrator 的服务 env |
| [`agents/openclaw/issuer/config/policy.json.template`](../../agents/openclaw/issuer/config/policy.json.template) | Issuer 的管理员、确认/取消命令、仓库别名和 GitHub 用户别名；复制为 `config/policy.json` |
| [`agents/openclaw/coder/config/coder-bot.env.template`](../../agents/openclaw/coder/config/coder-bot.env.template) | Coder Bot 独立服务配置；按 Coder README 复制为 `config/coder-bot.env` |
| [`agents/custom/trader/config/trader.env.template`](../../agents/custom/trader/config/trader.env.template) | Trader 的运行参数和行情数据源凭证；复制为 `config/trader.env` |
| [`agents/custom/trader/config/strategies.yaml.template`](../../agents/custom/trader/config/strategies.yaml.template) | Trader 策略样例；初始化为 `config/strategies.yaml`，默认保持 `dry_run: true` |

`agents/custom/messenger/config/messenger.env.template` 当前是未来 Messenger 独立运行时的配置约定，现有 Orchestrator 和 Messenger 代码不会读取它；不要将它当作服务启动配置。

## 严格 JSON 模板

Issuer 的 `openclaw.json.template` 和 `policy.json.template` 必须保持严格 JSON：初始化脚本及运行时代码直接解析 JSON，不能在文件中加入 `//` 或 `/* */` 注释。字段说明集中维护在这里：

- OpenClaw `models.providers.router` 设置模型服务 URL、API key、协议及模型名；`agents.defaults` 指定主模型、工作目录和上下文压缩策略。
- `messages.groupChat` 控制群聊可见回复与触发规则；`commands` 控制原生命令、技能及重启命令。
- `channels.feishu` 保存飞书 App ID/Secret、WebSocket 模式、群白名单、是否必须 @、历史条数和媒体大小限制。生产环境必须替换所有 `replace_with_*` 值，并只允许预期的群。
- `gateway` 控制本机网关端口、模式和访问 token；token 应使用随机值，文件权限需限制为服务账号可读。
- `plugins` 只启用本配置需要的飞书插件。
- policy `admins` 是可执行管理/确认操作的飞书用户 ID 列表；`confirmCommands` 和 `cancelCommands` 定义提交及取消指令；`repoAliases` 把短名映射为 GitHub owner/repository；`githubUserAliases` 把业务跟进人名称映射为 GitHub login。

仓库中所有真正可复制的配置或内容模板使用 `.template` 结尾。`.env.template`、`.json.template` 和 `.yaml.template` 的实际目标格式由它们的完整文件名决定；不要为了统一后缀而改变目标文件格式。
