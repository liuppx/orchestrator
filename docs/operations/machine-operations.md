# 接入首台机器和现有服务

每台受管服务器只部署一个常驻 Machine Hub。中心部署一套 Web、Rust Backend 和 PostgreSQL。机器上的 Hub 统一管理服务、本机脚本和启用的 Agent Runtime。Hub 通过 HTTPS 主动连接 Orchestrator Backend。Backend 不需要 SSH 入站，不保存机器的 service PID 或环境变量，也不会上传任务脚本的 stdout、stderr。操作者显式请求的服务日志会短时保存为有界命令结果。

本文只说明当前可执行的接入和运维步骤。Machine、Hub Installation、服务 Adapter 以及控制台命令闭环的目标架构见[生产机器控制面详细设计](../architecture/生产机器控制面设计.md)。

## 当前能力边界

- 中心通过完整钱包地址控制接入和运维权限。`HUB_ENROLLMENT_ADMINS` 控制新增机器，`HUB_MACHINE_ADOPTERS` 按机器指定服务纳管管理员，`HUB_MACHINE_OPERATORS` 按机器指定操作人员。
- 服务来自本机清单和已启用的发现规则。Hub 执行的脚本由 `HUB_OPERATIONS_FILE` 授权，计划可以在本机配置或通过控制台发布，已有系统 cron 可用 `HUB_CRON_RULES` 只读观测。开启 `HUB_TASK_DISCOVERY` 后也能[自动发现系统计划](#系统计划发现和纳管)。
- 每台机器的 Machine Hub 必须使用自己的 HUB_ID、短期凭证、SQLite 状态库和配置文件。不要复制其他机器的凭证或本地状态。
- 服务启停通过本机模块的 `scripts/starter.sh` 或精确指定的 systemd 单元完成。显式清单还可配置 `scripts/health-check.sh --level all`。控制台显示检查结果、退出码和安全错误码，不显示脚本 stdout、stderr 或日志文件内容。
- 定时任务由本机执行。计划初始暂停。每次执行最多等待配置的 1 至 900 秒，超时会终止子进程组。控制面不可达时，Hub 不能收取新命令，也不能回传结果。恢复后最多执行一个最近错过的计划时隙。
- Hub 重启会立即重新上报新清单。清单变更会改变 Runtime Instance ID。计划暂停状态和 Hub 的 SQLite、<state.sqlite3>.schedules/ 目录一起持久化。
- 操作审计和结果会保存到 Backend PostgreSQL。任务只回传状态和退出码，不上传日志。
- 单次请求的 systemd 服务日志最多 200 行、16 KiB。Hub 等待 Backend 确认事件时会将结果暂存在本机 SQLite，确认后立即清除缓存正文。离线待发送结果最多保留 24 小时，随后清除日志正文并继续保留事件状态。Backend 接口在 24 小时后立即隐藏日志正文，并每 15 分钟清理已过期的事件和命令正文。

`deploy_instance` 仅允许本机显式清单中固定的目标版本。Router Gateway 可使用内置单服务发布工具，其余服务由本机批准的 `deploy_script` 负责制品核验和回退。不要把批量升级入口注册为单服务发布脚本。

## 机器命名

在「机器运维 → 机器」选择目标，核对 Hub ID 与主机名，点击「重命名」。拥有该机器操作权限的钱包可修改显示名称，只有服务纳管权限的钱包可查看。更名对所有获授权的用户生效。机器离线也能改名，Hub 无需重启。

名称使用 `环境-主要角色-序号`，例如 `prod-control-01`、`prod-router-01`、`prod-router-02`。环境最多 12 位，角色最多 24 位，两者均以小写字母开头，可含小写字母和数字。序号从 01 到 99。同一环境中按主要职责编号，避免写入易变化的 IP、版本或个人信息。多服务机器按主要用途命名，具体清单在「全部服务」查看。

机器列表和服务列表均可按显示名或 Hub ID 查找。确认操作时请同时核对两者。权限配置、接入凭证和命令始终使用原 Hub ID。主机名由系统上报，改显示名不会修改它。批量初始化见[中心配置](configuration.md)。

## 机器属性与筛选

进入「机器运维 → 机器」，核对名称和 Hub ID 后点击「编辑属性」。机器操作员可以维护环境、分组、区域、云厂商、标签及公网和内网 IP。尚未核实的字段留空。属性是控制台维护的记录，网络变更后需由操作员更新。编辑不会更改机器名称、系统网络、授权或指令目标。

- 机器和服务各视图共用环境、分组、区域、云厂商和标签筛选。不同条件同时生效。点击「清除筛选」恢复完整范围。搜索框还可按机器属性和 IP 查找。
- 一台机器可属于一个分组，最多带 16 个标签。例如分组填写「网关」，标签可填写 `router, billing`。标签用于描述用途，当前实际服务应以服务清单为准。
- 公网 IP 可填写已核实的对外访问地址，内网 IP 使用私有 IPv4 或 IPv6 ULA 地址。只有机器操作员能读取 IP。仅有服务纳管权限的用户可以查看分类字段。请勿将地址和敏感信息填入标签。
- 留空并保存可清除原有值。多人同时编辑时，若清单属性已变更，请重新打开编辑窗口核对后再保存。心跳和单纯的服务清单变化不影响属性版本。

## 机器当前告警

进入「机器运维 → 告警」查看当前钱包授权的机器。页面沿用环境、分组、区域、云厂商和标签筛选，每 6 秒随机器清单刷新。可搜索机器、服务、任务、原因或级别，点击行末入口查看对应详情。返回列表后保留筛选和搜索条件。接口更新失败时，告警数量显示为「—」，请先恢复连接。

| 级别 | 触发条件 | 排查入口 |
| --- | --- | --- |
| 严重 | 已连接过的 Hub 离线 | 查看机器的最后心跳，检查 Hub 进程和网络 |
| 严重 | 服务状态为 `error` | 查看服务的状态和执行记录，按已有权限诊断或读取日志 |
| 提醒 | 在线机器缺少有效清单或资源采样 | 查看机器的清单和采样时间，核对 Hub 与中心时钟 |
| 提醒 | CPU、内存或根分区使用率达到阈值 | 查看机器近一小时的资源趋势，确认是否持续偏高 |
| 提醒 | 服务状态为 `degraded` 或发现规则异常 | 查看就绪状态或发现失败原因 |
| 提醒 | Hub 托管任务最近一次执行为 `failed` | 查看触发方式、错误码、退出码和任务历史 |
| 提醒 | 系统 cron 最新报告为 `failed` 或 `needs_attention` | 查看对应任务最近报告和执行历史 |

[资源阈值](configuration.md)默认均为 90%，单个有效样本达到阈值即提醒。缺少单项指标时跳过该指标。资源采样超过 90 秒后停止判断使用率。清单过期时暂停服务、任务和发现规则的判断，单项观测过期只跳过该项。离线机器仅显示离线告警。等待首次心跳、已停止服务、暂停计划不会触发离线或故障告警。

系统 cron 告警依据当前清单携带的最近报告，报告时间可能早于本次采集。Hub 托管任务依据最近一次手动或定时执行事件判断。告警随观测变化自动更新，条目移出也可能是因为观测过期，需核实最新状态。控制台不自动修复服务。

### 告警处理与恢复

Backend 连接 PostgreSQL 后约每 15 秒巡检一次，即使无人登录也会记录告警。当前列表随清单更新，新发现的告警可能短暂显示「等待记录」。巡检读取当时的最新状态，两轮之间发生并消失的短暂异常可能未入库。任务的完整执行记录仍以任务历史为准。

1. 打开「机器运维 → 告警」，选择「待处理」。点击处理状态，查看首次发现、最近发现、异常采样次数和最近一次通知的投递状态。同一机器、同一对象和告警代码的连续异常合为一条，来源时间变化才增加采样次数。
2. 机器操作员点击「确认告警」表示已接手，停止重复提醒。计划维护时可选 1、4 或 24 小时并点击「静默通知」，也可提前取消。确认和静默对该告警的所有查看者生效，均不改变服务或任务状态。服务从降级发展到严重异常时需重新确认，已有静默时限仍然有效。仅有纳管权限的用户可查看记录。
3. 从「查看机器」「查看服务」「查看任务」或「查看原因」排查。若机器离线、测量缺失、清单过期、目标移除或任务尚在运行，原告警会进入「待核实」并暂停提醒。待核实记录等待有效观测，不会因时间流逝自动恢复。
4. 机器恢复在线、资源回到阈值以下、服务重新运行或任务执行成功后，在「历史记录」查看记录。每台机器显示近 90 天内最近 30 条结束记录，历史通知链接可定位保留期内更早的记录。再次失败会创建新告警。

### 配置告警通知

在所有 Backend 副本上统一配置 [Webhook](configuration.md#告警通知) 并重启。每个控制面支持一个接收端，包含所有已接入机器。启用前确认收件方有权查看这些机器的告警。默认只在站内展示。

- 先在测试环境确认接收端能校验可选的 Bearer 令牌、按 `event_id` 去重并返回 2xx。查看控制台的「首次通知」「重复提醒」或「恢复通知」状态。已送达表示接收端返回成功，后续分发由接收端负责。
- 告警未确认且仍有效时，每小时再次提醒。静默会取消待发通知，无法撤回已经发出的请求。仅对成功收到过异常通知的同一接收端发送恢复通知，静默期内恢复不补发。
- 投递失败时先检查接收端、TLS、认证及网络。每次请求超时 5 秒，失败后分别等待约 10、30、90 和 270 秒重试，最多 5 次。关闭通知或更换接收地址会取消旧地址的待发队列。
- 升级时备份中心库，更新 Backend 并确认已应用 `0018_machine_alerts` 及后续迁移，再更新 Web。告警功能无需单独升级 Hub。回退前停止新版 Backend，恢复匹配版本的中心库备份。

## 1. 部署 Backend 和配置机器授权

从旧版升级时先暂停操作并等待在途命令结束。按[部署与运维](deployment.md)备份和迁移中心库至 `0020_machine_task_publications`，更新 Backend 和 Web 后再逐台更新 Hub。Backend 启动自动执行迁移。跨过 0017 升级时会在现有事件表上创建索引，创建期间可能暂时阻塞事件写入，历史事件量大时请预留升级窗口。迁移后等待首次新清单，旧版 Web 或 API 调用方提交命令缺少 `target_revision` 会收到 422。新 Hub 会上传 `probe`，旧 Backend 的严格 schema 会拒收该清单。回退时先停新 Hub，再按备份恢复匹配的中心版本。

Backend 使用 PostgreSQL，并完成 SQL 迁移。在中心 `backend/.env` 中配置非默认的高熵 `HUB_SESSION_SECRET`，并按需要配置以下授权。

例如，下面的值仅演示格式：

    HUB_PUBLIC_BASE_URL=https://orchestrator.example.com
    HUB_ENROLLMENT_ADMINS='["0x0123456789abcdef0123456789abcdef01234567"]'
    HUB_MACHINE_ADOPTERS='{"prod-router-01":["0x0123456789abcdef0123456789abcdef01234567"]}'
    HUB_MACHINE_OPERATORS='{"prod-router-01":["0x0123456789abcdef0123456789abcdef01234567"]}'

钱包身份和通行证身份最终都按登录会话里的完整钱包地址匹配。不要写短地址、用户名或 DID。修改授权后重启所有 Backend 副本。`HUB_MACHINE_OPERATORS` 和 `HUB_MACHINE_ADOPTERS` 按机器 ID 显示对应机器。`HUB_ENROLLMENT_ADMINS` 可查看自己创建且未被显式机器操作策略覆盖的机器。

- `HUB_ENROLLMENT_ADMINS` 默认为空。列出的管理员可以签发和撤销自己的接入码，并管理自己接入的机器。其他管理员不会自动获得权限。移除管理员后，其未兑换的接入码不能再用于接入，默认的创建者权限也随之失效。移除前应先撤销未用码。
- `HUB_MACHINE_ADOPTERS` 中的机器级授权仅允许查看该机器并确认发现服务的纳管或解除纳管，不授予接入新机器、启停服务、发布或执行任务的权限。全局接入管理员仍保留服务纳管权限。
- `HUB_MACHINE_OPERATORS` 中若存在某个机器 ID，完全以该条目为准，即使显式配置为空数组。只有同时拥有接入权限和该机器授权的钱包才可为该预留 ID 签发接入码。已有 Hub 的凭证可由内部管理员手动轮换或按 2.3 开启自动轮换。
- 反向代理需要将控制台 API 和 Hub 的 `POST /api/v1/internal/hubs/{hub_id}/enroll`、心跳、清单、命令、租约和事件路由转到 Backend。保留 Authorization 头，关闭接入请求和响应正文日志。凭证管理接口仍只允许受控运维网络访问。


内置授权粒度为机器级。被授权的钱包能对 manifest 开放的该机器能力执行操作。当前没有组织角色、服务级 RBAC、审批流或多人会签。生产授权变更应走现有配置评审流程并留存变更记录。

## 2. 在 Linux 机器安装 Machine Hub

推荐用[标准 Hub 服务包](service-release.md)安装并逐台升级。只需前台运行或使用系统单元时，也可以在与目标机操作系统、架构和运行库相符的干净源码检出中构建独立 Hub 包。构建机需要 Rust、C 工具链、Git、jq、tar 和 SHA-256 工具。服务包的检查脚本要求目标机预装 Bash 和 jq。

```bash
out=$(mktemp -d)
scripts/package_machine_hub.sh --ref HEAD --source-commit HEAD --version 0.1.4 --output-dir "$out"
```

独立包沿用社区命名 `orchestrator-hub-service-v<版本>-<短提交号>.tar.gz`，同目录生成仅含该单元的 `release-manifest.json`。版本号为本地演练示例。单目录参数形式仍适用于本地试构建，默认取 Cargo 包版本。按现有受信发布流程校验并分发到每台机器，解压后将安装根目录映射到示例中的 `/opt/deploy/orchestrator-hub`。制品单元名包含 `-service` 后缀，部署模块名仍是 `orchestrator-hub`。包内包含 Hub 二进制、发布工具、运行与安装脚本、配置模板和服务模板。业务服务器不需要启动控制台、Backend 或 PostgreSQL，不需要安装 Node.js、Cargo 或 Docker。

### 2.1 从控制台首次接入

1. 在目标服务器用专用普通账号解压已校验的独立包。将包放在可长期保留、账号可写的目录。Linux 常驻安装使用 systemd 用户单元，需已登录该账号并由管理员执行一次 `sudo loginctl enable-linger <服务账号>`。主目录和安装目录请使用字母、数字、点、短横线、下划线和斜杠。
2. 在控制台「机器运维 → 添加机器」填写新 ID。使用 1 到 64 位小写字母、数字、点和短横线，首字符为字母或数字。生成接入码。同一 ID 同时只允许一份有效接入码。
3. 进入解压目录，核对控制台提供的 HTTPS 地址和机器 ID，执行复制的命令。等终端提示后单独粘贴接入码，不把码写入命令参数、配置、聊天或工单。安装脚本禁止以 root 运行。
4. 控制台先显示已兑换，收到机器心跳后显示在线。点击「查看机器」核对主机名和清单。首次接入仅上报主机资源，按第 3 节启用服务清单。

Linux 常驻方式的命令示例和检查方法如下。

```bash
./scripts/install_machine_hub.sh 'https://orchestrator.example.com' prod-router-01
systemctl --user status orchestrator-machine-hub.service
journalctl --user -u orchestrator-machine-hub.service -f
```

macOS 或本地试验可在控制台勾选「前台运行」，使用 `./scripts/install_machine_hub.sh --foreground 'https://orchestrator.example.com' prod-router-01`。前台方式不安装系统单元。回环地址只适用于控制台与 Hub 在同一机器的本地试验。

脚本在安装目录生成 `.env`，在 `~/.local/state/orchestrator/hub-client/<机器 ID>/` 保留 `credential` 和 `state.sqlite3`。长期凭证默认 90 天过期，请记录安装输出中的到期时间，提前按下节轮换。保留配置和本机目录，重启时使用已有服务或 `scripts/run_machine_hub.sh`。升级时不要重复执行首次安装。

**接入异常处理**

- 10 分钟内未兑换的码可以在「添加机器 → 待接入」主动撤销。关闭弹窗后无法再次读取原码。撤销或到期后为同一 ID 重新生成。
- 报告配置、凭证、服务单元或现有进程冲突时先检查已有安装。不要删除 SQLite 或启动第二个 Hub。安装脚本在发现已有安装时会退出。
- 若兑换后网络中断或磁盘写入失败，检查控制台机器记录、`credential` 和 `.env`。已登记且凭证缺失时，通过内部管理接口撤销未交付凭证，再按下节手动轮换并恢复配置。若已落盘，仅修复配置或服务单元即可。已兑换的码不能再次使用。
- 登记只绑定 ID 和持码者。应通过可信渠道传递接入码，并在开放操作前逐台核对真实主机。发现错误机器时撤销对应机器凭证，撤销未用的接入码不会停用已接入的 Hub。

### 2.2 手动接入和凭证轮换

如果采用系统级单元或自定义路径，可选用以下流程。已完成 2.1 的机器应沿用原有路径和用户级单元。

每台机器只保留一个服务单元。升级前停止旧 Hub，保留本机的 ID、凭证、SQLite 和 Runtime 目录。不同服务器不能复制同一份身份与状态。为 Hub 使用独立系统账号，避免以 root 常驻。只授予它读取目标发布目录、执行目标模块 starter/health-check，以及运行批准的脚本所需权限。不要给 Hub 通用免密 root shell。

在安装目录的 `.env` 中填入该机器独有配置。敏感文件只允许服务账号读取：

    HUB_ID=prod-router-01
    HUB_BACKEND_URL=https://orchestrator.example.com
    HUB_CREDENTIAL_FILE=/var/lib/orchestrator/hub/prod-router-01/credential
    HUB_CLIENT_STATE_DB=/var/lib/orchestrator/hub/prod-router-01/state.sqlite3
    HUB_RUNTIME_DIR=/var/lib/orchestrator
    HUB_INSTANCES_ROOT=/var/lib/orchestrator/instances

可用以上配置完成主机只读接入。不要复制中心 Backend 的 .env。准备好第 3 节的服务清单后增加 `HUB_OPERATIONS_FILE`。需要同时运行 Agent 时再增加 `HUB_RUNTIME_ADAPTERS`，仅列出本机已准备好的适配器。例如同一进程管理普通服务、OpenClaw 和 Codex 时使用以下配置。

    HUB_OPERATIONS_FILE=/etc/orchestrator/operations.toml
    HUB_RUNTIME_ADAPTERS=openclaw,codex

支持的运行时名称为 `openclaw`、`codex`、`claude-code`。旧版服务模板显式传入 `--openclaw`，切换为新模板时需将它写入 `HUB_RUNTIME_ADAPTERS` 以保留原能力。命令行指定的运行时会与配置合并，显式 `--operations` 覆盖清单路径。模拟模式独立运行。

为服务账号准备本机持久目录。这里假设已创建 `orchestrator` 用户和同名组。

    sudo install -d -o orchestrator -g orchestrator -m 0700 \
      /var/lib/orchestrator/hub/prod-router-01 \
      /var/lib/orchestrator/hub-client \
      /var/lib/orchestrator/instances

在受控运维终端或 Hub 主机上为该 ID 签发凭证。将 ADMIN_TOKEN 通过受控 Secret 渠道提供给命令环境，输出直接写入 Hub 主机上的私有凭证文件。不要把响应复制到工单或 shell history。明文只返回一次。示例沿用仓库 staging 文档里的凭证接口：

    export BACKEND_URL='https://orchestrator.example.com'
    export ADMIN_TOKEN='从受控 Secret 来源读取'
    umask 077
    curl --fail-with-body -sS "$BACKEND_URL/api/v1/internal/hubs/prod-router-01/credentials" \
      -H "Authorization: Bearer $ADMIN_TOKEN" -H 'Content-Type: application/json' \
      -d '{"expires_in_seconds":604800}' \
      | jq -er '.token' > /var/lib/orchestrator/hub/prod-router-01/credential
    chmod 0600 /var/lib/orchestrator/hub/prod-router-01/credential

将凭证文件所有者设为服务账号。以该账号在安装目录预检。

    cd /opt/deploy/orchestrator-hub
    sudo -u orchestrator -H scripts/run_machine_hub.sh --check

预检只检查本机配置、凭证文件和适配器，不访问 Backend，不创建 SQLite，也不占用常驻进程锁。预检成功不表示凭证已在中心生效。确认本机到 Backend 使用 HTTPS，防火墙只需允许 Hub 出站访问 Backend HTTPS。

凭证会过期。轮换时先签发新凭证，再以同目录临时文件写入并原子替换 credential。Hub 每次发请求都会重新读取文件，因此保留旧凭证有效一段重叠时间即可，无须停止机器或把 token 复制到运行参数。

### 2.3 自动轮换机器凭证

仅为长期受管的机器开启。凭证持有者在到期前 14 天内可以换取新令牌，确认后重新计时 90 天。临时访问请使用单独签发、未列入配置的凭证。升级制品不会自动授予续期权限。

1. 在受控运维网络调用管理员接口 `GET /api/v1/internal/hubs/{hub_id}/credentials`，通过状态、签发时间和最近使用时间确认在用的 `credential_id`。有多个活跃凭证且无法确定使用者时，先核实机器身份。
2. 在 Backend 的 `.env` 设置 `HUB_CREDENTIAL_AUTO_ROTATION`，示例见[模板](../../backend/.env.template)。每个 Hub ID 只能指定一个凭证 UUID。填固定 Hub ID，显示名称可以独立变更。默认空对象关闭续期。只在中心保存该配置。
3. 按顺序更新中心和 Hub，确认就绪接口返回 `0020_machine_task_publications`。反向代理放行机器的两个 [POST 接口](../openapi/README.md#机器凭证自动轮换)，保留 Authorization，禁用请求和响应正文日志。Hub 账号需要独占凭证文件和可写的持久目录，建议目录 `0700`、文件 `0600`。启用 systemd 文件保护时把该目录加入 `ReadWritePaths`。
4. 进入窗口后，Hub 收到心跳提示并申请候选令牌，先写入凭证同目录的私有文件，持久化后再用候选令牌确认。确认成功时旧令牌失效，Hub 原子替换本地文件。管理员接口中的 `rotated_at` 会更新，`pending_until` 清空。检查心跳和清单继续前进，无须重启服务。

**失败恢复和回退**

- 申请响应丢失时旧令牌仍有效。候选令牌最多保留 10 分钟，且不能超过旧令牌到期时间。窗口内过期后可重新申请。轮换请求失败会退避 30 秒，仍使用可用的本机凭证同步。
- 确认响应丢失或进程中断时保留同目录的 `.rotation-*` 文件。Hub 会在心跳前重试确认，重复确认不会延长有效期。升级和备份时按凭证保护这些文件，禁止上传到仓库。人工切换凭证前先停止 Hub，核实中心状态，以免与确认并发。
- 删除配置条目并重载 Backend 会停止后续自动轮换。若主机丢失或怀疑泄漏，立即通过管理员接口撤销凭证 ID，已确认和待确认的令牌都会失效。凭证已过期或撤销时按 2.2 重新签发，并更新配置中的 UUID。
- 回退旧中心前先确认没有未完成的轮换，备份当前数据库并准备匹配版本的备份。恢复历史数据库可能使轮换后的令牌失效或已撤销的授权重新出现。恢复后先核对撤销记录与机器身份，必要时重新签发，再开放访问。

## 3. 发现与纳管现有服务

### 3.1 发现活动版本目录

本阶段沿用中心迁移 `0020_machine_task_publications` 和 Hub 本机 SQLite。先升级中心 Backend 和 Web，再升级 Hub。旧 Backend 的严格协议校验不认识发现字段。回退时先在 Hub 关闭发现并重启，再回退中心。已有的显式清单仍可使用。

在受管机器的 `.env` 中增加一行并重启该机器上已有的 Hub。

```dotenv
HUB_DISCOVERY_ROOT=/opt/deploy
```

Hub 仅检查该目录的 `router`、`node`、`knowledge`、`warehouse` 四个活动软链接及本机规则里指定的其他 ID。例如 `router` 应指向同目录的 `router-service-v1.2.3-abcdef0`。目标必须包含普通文件 `scripts/starter.sh` 且没有 `.first-install-pending` 标记。部署根目录、版本目录、scripts 目录和启动脚本应由 root 或 Hub 账号拥有，组和其他用户不能有写权限。脚本最大 1 MiB。请仅使用受控发布目录。

只配置根目录时，符合条件的服务以只读候选出现，不执行任何脚本。可以在同一份 `.env` 增加本机规则。下面的示例允许在人工确认后重启 Router，同时为 Warehouse 增加端口观测。

```dotenv
HUB_DISCOVERY_RULES='[{"id":"router","port":3011,"health_path":"/ready","actions":["restart"]},{"id":"warehouse","port":6065}]'
```

将端口和健康路径换成本机实际值。未配置探测时目录来源显示“未探测”，启停命令成功只表示脚本正常退出。已配置探测时操作后会立即复核，启动较慢的服务需由脚本等待就绪。

### 3.2 精确指定 systemd 单元

只管理 systemd 时可以省略根目录。在同一个规则数组内列出允许查询的完整单元名称。规则指定 `unit` 时，同 ID 使用 systemd。示例中的两个单元分别属于系统和 Hub 账号的用户会话。

```dotenv
HUB_DISCOVERY_RULES='[{"id":"router","unit":"yeying-router-localhost.service","scope":"system","actions":["restart"]},{"id":"report","unit":"report.service","scope":"user","actions":["start","stop"]}]'
```

- 最多配置 32 条规则。ID 以小写字母开头，限小写字母、数字、下划线和短横线，最多 48 个字符。不可重复 ID 或同作用域的单元，不支持通配符和模板单元，不能登记 Hub 自身。
- Hub 通过 `/usr/bin/systemctl` 读取单元属性，不执行 sudo。默认使用系统级单元。用户级单元要求该账号有运行中的 systemd 用户会话。未加载、别名不符、需要 daemon-reload 或无法查询的单元不进入本次清单。只授予 Hub 账号所需单元和动作的权限。本地策略拒绝执行时命令会失败。
- `actions` 只允许 `start`、`stop`、`restart`。缺省时仅允许观察。systemd 单元显示当前运行状态，并在时间可用时显示运行时长。可选端口和 HTTP 就绪检查与目录来源相同。单元配置及其依赖由本机管理员维护，Hub 不验证单元文件的完整性。
- 同一服务只保留一种控制入口。显式清单与默认发现同 ID 或指向同一活动目录时跳过默认发现。显式规则与清单冲突会导致配置预检失败。不同 ID 对应相同业务进程的情况需要人工核对。

### 3.3 在控制台核对和纳管

「机器运维」默认按机器展示资源、工作负载和执行记录。切换到「全部服务」可对照不同机器上同名服务的版本、来源、运行状态和本机允许的动作。支持按服务、机器 ID、主机名、版本或单元搜索。同名服务按机器分别计数，任务和发现异常另行展示。「已纳管」包含显式清单服务和已确认的发现服务。离线或采集过期的条目保留历史标记，等待新清单后才能操作。

如果明确配置了发现规则却看不到服务，先检查「发现异常」。Hub 仅报告 `HUB_DISCOVERY_RULES` 中明确配置的服务 ID 和固定原因。默认探测的可选组件缺失不会产生告警。异常记录不能作为命令目标，修复本机问题后等待下次完整清单。

| 提示 | 本机核对项 |
| --- | --- |
| 活动链接不可用、版本目录不匹配 | 检查活动软链接、版本命名和目标是否在同一发布根目录下。 |
| 发布目录、脚本目录或启动脚本未通过检查 | 按 3.1 核对属主、文件类型和权限。例如 `scripts/` 的 `0775` 允许组写入，应修正制品打包权限并重新发布。 |
| 首次安装尚未完成 | 核对安装结果及挂起标记，完成安装流程。 |
| 无法确认 systemd 单元 | 按 3.2 核对单元名称、作用域、加载状态和读取权限。 |

空的异常列表仅表示没有收到异常。旧 Hub 不上报此字段。Backend 通过心跳声明支持后，新 Hub 才会发送异常信息。无需新增数据库迁移。

1. 使用列入目标机器 `HUB_MACHINE_ADOPTERS` 的钱包登录。`HUB_ENROLLMENT_ADMINS` 也保留该能力。机器操作人员可以只读查看候选。仅配置 `HUB_MACHINE_ADOPTERS` 时，授权钱包可查看机器资源、清单和执行记录，以及确认纳管或解除纳管。
2. 进入「机器运维 → 待纳管」，选择目标机器上的服务，核对服务来源、版本或单元、将开放的动作，点击「纳管」并确认。纳管只修改管理状态，服务保持原运行状态。启停、发布和任务操作仍需目标机器操作权限，且必须由该机器 Hub 的规则明确开放。
3. 等待执行记录成功及新清单。服务详情从该机器最近 30 条执行记录中筛选当前服务。返回列表会保留搜索条件。点击「解除纳管」可收回动作，保留服务进程和候选观测。
4. 更换规则、目录版本或启动脚本内容后，Hub 观测到变化会要求重新确认。升级前保留 SQLite。暂时无法观测时该项目将从当前清单消失，原授权仍保留。永久停用前先解除纳管，再移除本机规则。

自动发现不授予发布权限。固定版本发布、显式健康脚本和任务请使用下面的清单。切换方式前应先解除原纳管，避免重复入口。

### 3.4 使用显式清单登记服务

在机器本地准备清单。首次安装时复制模板，升级时保留原文件。配置完成后在同一个 Hub 的包根 `.env` 中设置 `HUB_OPERATIONS_FILE=/etc/orchestrator/operations.toml`。

    sudo install -d -m 0755 /etc/orchestrator

    sudo install -o orchestrator -g orchestrator -m 0600 \
      /opt/deploy/orchestrator-hub/operations.toml.template \
      /etc/orchestrator/operations.toml

编辑 /etc/orchestrator/operations.toml，使用正在运行的服务目录和实际版本目录：

    [[services]]
    id = "router"
    name = "Router 网关"
    directory = "/opt/deploy/router"
    port = 8080
    health_path = "/ready"

    [[services]]
    id = "warehouse"
    name = "Warehouse"
    directory = "/opt/deploy/warehouse"
    port = 6065

/opt/deploy/<module> 应是现有模块的活动软链接。若路径不存在或不是服务目录，请从实际机器上核验。示例端口与路径需换成本机实际值。只填 `port` 时通过 TCP 判断端口可达性。增加 `health_path` 时 Hub 对 `http://127.0.0.1:<port><health_path>` 发起 GET。只允许本机固定路径，禁用代理与重定向，超时 1 秒，并发上限 16。仅 2xx 表示 HTTP 就绪，不上传响应正文。应选择只读、低开销的端点。无端口时只展示版本与可确定的安装状态。

清单上报不会执行健康脚本。另设 `health_check = true` 才会开放显式健康检查并在相应操作后调用 `scripts/health-check.sh --level all`。

确认只读清单稳定后，逐服务添加：

    actions = ["start", "stop", "restart"]

应核验目标包中 scripts/starter.sh 的命令、实际 systemd user 服务身份、健康脚本是否非交互，以及启停后的实际健康表现。只开放用户当前可执行且可回退的动作。

### 3.5 Tester 的健康检查、诊断和日志

以下清单适用于已由 `tester-control.service` 托管的 Tester。若本机已登记 `tester`，直接更新原条目。只开放健康脚本、诊断和当前系统启动周期的单元日志，Backend 按钱包的机器操作权限校验。

```toml
[[services]]
id = "tester"
name = "Tester"
directory = "/opt/deploy/tester"
port = 18082
health_path = "/healthz"
actions = []
health_check = true
diagnose = true
log_unit = "tester-control.service"
```

确认 `systemctl show tester-control.service -p MainPID` 与本机 `/healthz` 中的 `service_pid` 一致，执行 `scripts/health-check.sh --level all` 核对控制服务和执行器。确认 journal 可由 Hub 账号读取。清单更新后预检并重启现有 Hub，在「机器运维 → 已纳管」选择该机器上的 Tester，依次执行健康检查、诊断、日志。核对健康检查成功、诊断码为 `SERVICE_HEALTHY`，日志来源为所配置的单元。

**保持重启关闭**。当 systemd 通过 `Type=forking` 和 PID 文件托管 Tester 时，清单的 `restart` 会直接调用启动脚本，可能使新进程脱离原服务单元。Tester 停止脚本还会申请全量测试锁。如果正在运行全量测试，跳过维护，不要删除锁文件、强制停止或直接下发重启。生命周期变更沿用已有的受控升级流程。

日志命令固定使用 `/usr/bin/journalctl`，不接受 Web 端提交 unit、路径或命令参数，只读取当前主机启动周期内最近最多 200 行、16 KiB。命中密码、令牌、私钥等常见字段名的日志行会整体隐藏，超长单行也会隐藏。脱敏依赖字段标记，无法保证识别未标记的随机秘密，因此服务自身仍须避免将凭证写入日志。空日志是正常的空结果。

“诊断”只核验本机端口和清单配置的 HTTP 健康路径，不自动恢复服务。只有显式登记在 `actions` 中的动作会显示在控制台。重启动作会显示维护提示并要求操作者二次确认，提交时还要匹配最新清单版本。失败原因以固定错误码回传。被请求的有界日志会暂存在 Hub 本机的 SQLite 事件队列和 Backend 命令结果中。Backend 收到并确认后，Hub 清除本地命令缓存正文，Backend 接口最多展示 24 小时；Hub 离线时，本机待发送正文超过 24 小时也会清除。审计事件、命令时间和状态继续保留。

修改本机清单后重启该机器上的 Machine Hub，再等待新清单和目标 revision 上报。没有日志 capability 时控制台不会显示日志入口。不要把 systemd 日志导出、复制到仓库或提交 Git。

## 4. 接入任务

### 跨机器任务中心

打开「机器运维 → 任务」，在钱包授权范围内按分组、环境、区域、云厂商或标签缩小范围。选择「执行需关注」查看最近失败和需关注的任务，也可按任务名、机器、IP、计划、错误码搜索。跨机器的同名任务分行展示，进入详情先核对 Hub ID，再查看执行历史。

- 系统 cron 仅供观测，显示报告更新时间、状态、耗时和可用的诊断摘要。计划待核实时仍可查看已收集的报告。
- Hub 托管任务展示最近一次实际执行的触发方式、开始时间、结果、耗时和错误码。展开「执行历史」查看该任务最近 30 次上报，每次运行只显示最后一个状态。未开始就被拒绝、过期的命令可在「执行记录」中排查。
- 「已启用」描述调度开关。手动运行不会改动开关或重置计划。启用、暂停、立即运行仍需本机开放相应能力、机器操作权限和二次确认。系统 cron 不提供这些操作。
- 日期按浏览器本地时区展示。预计下次按 cron 配置时区或 Hub 间隔计划的启用时刻计算，实际启动可能受轮询、机器负载、停机和补跑影响。旧 Hub 未提供间隔起点时显示「暂无法推算」。手动、暂停、离线、过期和无有效计划的任务不显示预测时间。离线或观测过期时只保留历史结果。
- 「任务执行」展示已同步的在线任务、本机固定任务和 `HUB_CRON_RULES` 登记的系统 cron。「系统计划」展示 Hub 自动发现的计划及其纳管状态。Agent Runtime 实例在「运行时实例」管理。

### 系统计划发现和纳管

先备份中心库，升级 orchestrator-service 并确认就绪接口返回 `0020_machine_task_publications`。再逐台更新 orchestrator-hub。Hub 仅在 Backend 心跳声明支持后上报新字段。现有机器默认关闭自动发现。

1. 在目标 Hub 安装目录的 `.env` 选择需要的来源。源码运行时配置 `backend/.env`。以下示例适用于调度时区确认为上海的机器。

   ```dotenv
   HUB_TASK_DISCOVERY=cron,user_cron,systemd
   HUB_TASK_CRON_TIMEZONE=Asia/Shanghai
   ```

2. 使用实际运行 Hub 的账号，在安装目录执行 `bin/orchestrator-machine-hub --check` 预览摘要。核对来源、扫描完整性、计划行号和时区后重启 Hub。只需要部分来源时，例如只读系统级 cron，设置 `HUB_TASK_DISCOVERY=cron` 即可。
3. 在「机器运维 → 任务 → 系统计划」选择「待纳管」。核对机器、Hub ID、来源和计划后点击「纳管」并确认。机器操作员可以变更纳管状态，仅有服务纳管权限的钱包只能查看。纳管只跟踪计划是否存在，原调度器继续执行。timer 的上次触发时间无法证明对应服务执行成功。需要执行结果时，请在「任务执行」中接入任务报告。
4. 完整扫描中找不到已纳管计划时，控制台产生「已纳管计划缺失」告警。原计划重新出现后自动恢复。来源不可用、扫描不完整或数据过期时，无法确认的计划显示「待核实」。停止监控时点「解除纳管」，仍存在的计划回到待纳管列表。尚未恢复的缺失告警进入「历史记录」，标为「停止监控」，不发送恢复通知。

| 来源 | 范围与限制 |
| --- | --- |
| `cron` | 读取 `/etc/crontab` 和 `/etc/cron.d` 中符合文件名规则的普通文件。跳过已有 `HUB_CRON_RULES` 的同名文件、软链接及不可信文件。每个文件最大 64 KiB |
| `user_cron` | 只运行当前 Hub 服务账号的 `/usr/bin/crontab -l`。其他账号的计划不会自动出现。命令失败或没有可读 crontab 时标记为不完整 |
| `systemd` | 使用 `/usr/bin/systemctl --system --no-ask-password --no-pager --all --output=json list-timers` 读取系统级 timer。要求支持 JSON 输出。只显示能识别的单元名和有效触发时间 |

Hub 缓存扫描结果 30 秒，每个来源最多 128 个计划。命令读取限时 2 秒、输出最多 256 KiB。超限、读取失败或不支持的计划格式会标记来源不完整。扫描超过 90 秒或主机清单过期时暂停新增纳管。

cron 支持数字五段式和常用 `@daily`、`@reboot` 等简写。只有已知时区的五段式计划推算下一次触发，优先采用文件中的 `CRON_TZ`。命令内容、用户、环境变量值与日志不上传，名称会包含文件标识和行号，timer 显示单元名。修改 cron 命令、表达式、所在文件或时区会产生新的标识。请核对旧计划后解除纳管并重新纳管新计划。timer 按单元名称识别。

### 只读观测系统 cron

已有定时任务保持由系统 cron 调度。在 Hub 的根目录 `.env` 增加下列配置，替换为本机的文件名、调度时区和报告路径。

```dotenv
HUB_CRON_RULES='[{"file":"daily-check","name":"每日巡检","timezone":"Asia/Shanghai","report":{"format":"status_json","path":"/var/lib/check/latest.json"}}]'
```

每条规则只读取 `/etc/cron.d/<file>`，最多 32 条。文件应以换行结束，大小不超过 16 KiB，包含一条采用五段数字表达式的系统任务，允许注释和环境变量。若有 `CRON_TZ`，须与配置一致。文件缺失、计划不明确或时区不符时显示“计划待核实”。“已读取计划”只表示读取到配置，无法据此判定调度进程已运行或任务执行成功。

可省略 `report`。提供时，路径须为绝对路径，计划和报告都须为 root 或 Hub 运行用户持有的普通文件，不允许符号链接、组写或其他用户写入。支持以下格式。

- `status_json` 读取最大 256 KiB 的 JSON 顶层 `status`。支持成功、失败、运行中、跳过和 `needs-attention` 等状态。
- `exit_log` 读取最后 8 KiB，末行须完整并以独立字段 `exit=N` 结束，N 范围为 0 到 255。

在“机器运维 → 任务 → 执行历史”查看每项任务最近 30 条已采集报告。按需加载历史，时间按浏览器所在时区显示。普通文件采用修改时间，结构化日志采用结束时间。JSON 提供 `run_id` 或 `run` 时，Hub 只上传其摘要用于去重，并提取有效的 `duration_seconds` 和检查项阻塞、原因待查数量。覆盖写入的报告只能从首次观测开始积累，轮询之间被覆盖的记录可能缺失。

对于含时区的 `start action=run`、`finish action=run exit=N` 日志，Hub 可在 8 KiB 窗口内匹配耗时，最多补报 7 条先前结果。可在 `exit_log` 的 `report` 中加入 `"receipt":{"path":"/var/lib/catalog/latest.json","uid":1001}`。将 UID 替换为实际报告所有者。只有非演练失败回执与最新运行结束时间完全一致时，才显示已识别的上游拉取失败。其他非零退出码保留通用提示，需继续查阅本机报告。

控制台显示归一化结果。不能识别时显示暂无报告。Hub 不上传命令、环境变量、路径或日志正文，也不会为这些任务开放立即执行、启停和补跑。升级时，Backend 通过心跳声明支持该字段后，Hub 才会提交外部计划。

在已配置的 Hub 包根执行 `bin/orchestrator-machine-hub --check` 可预览将要上报的只读任务。核对后重启 Hub，在“机器运维”中查看。不要再把同一计划登记为 Hub 执行的任务。

### 由 Hub 执行脚本

任务脚本放在受管主机本地的受控目录，由 Hub 服务账号直接执行。不要把带密钥的备份上传、数据库操作或外部通知脚本放在公开目录。配置前检查脚本是否会重复发送通知、覆盖备份或改变数据。

手动任务示例：

    [[tasks]]
    id = "host-check"
    name = "主机巡检"
    script = "/opt/operations/monitor-host.sh"
    timeout_seconds = 120

计划任务只有在先停掉旧 cron 或其他重复触发器后才启用：

    [[tasks]]
    id = "host-check"
    name = "主机巡检"
    script = "/opt/operations/monitor-host.sh"
    timeout_seconds = 120
    schedule = { kind = "cron", expr = "0 3 * * *", timezone = "Asia/Shanghai" }

Orchestrator 里新建的任务计划默认为暂停，必须由授权人员点击“启用计划”。写入、重启 Hub 后，请先确认清单中脚本路径和计划符合预期，再启用。interval 最小为 60 秒，cron 使用 5 个字段，最长执行时间为 900 秒。

### 在线发布 Hub 托管任务

先升级中心 Backend 和 Web，再升级目标机器的 Hub。默认无脚本授权。仅机器操作员可以发布。已有 `[[tasks]]` 仍在本机维护，系统 cron、用户 crontab 和 systemd timer 保持只读。

**在机器上授权一次**

将可信的非交互式 Bash 脚本放到受控目录，在 `HUB_OPERATIONS_FILE` 指向的清单加入以下配置。一个脚本文件只能绑定一个模板，不能同时登记为固定任务。模板 ID 在同一台机器的服务、任务和模板之间唯一。固定任务和模板合计最多 128 项。

```toml
[[task_templates]]
id = "daily-audit"
name = "每日只读巡检"
script = "/opt/operations/daily-audit.sh"
timeout_seconds = 120
```

脚本使用绝对路径，大小为 1 字节至 1 MiB。文件和父目录均不得允许组或其他用户写入。Hub 在脚本所在目录用 `/bin/bash -s` 运行校验过的内容，标准输入用于传递脚本。脚本不能依赖 `$0`、交互输入或命令行参数。指纹覆盖模板配置和脚本文件内容，脚本引用的外部程序和文件仍需本机管理员保护。

在已配置的 Hub 包根执行 `bin/orchestrator-machine-hub --check`，核对模板 ID、显示名、指纹和超时上限，通过后重启该 Hub。缺失或不安全的脚本会导致清单启动校验失败。控制台只接收授权摘要，不能提交路径、参数、环境变量或脚本正文。

**在控制台发布和验证**

1. 进入「机器运维 → 任务 → 任务执行 → 新建任务」。选择在线机器和未使用的授权脚本，核对 Hub ID。每台机器的每个模板只允许一项任务。
2. 输入名称，选择仅手动、固定间隔（60 至 31536000 秒）或五段 Cron。Cron 必须指定 IANA 时区，表单默认 `Asia/Shanghai`。超时为 1 至 900 秒，且不超过本机模板上限。
3. 点击「核对配置」，核对机器、脚本指纹和计划后确认发布。等待 Hub 在心跳中获取新版本并回报清单。待同步期间无法对旧版本发起操作。
4. 在任务详情核对「已应用」和版本。可先「立即运行」一次，检查执行历史和告警。超时会终止进程组，记录 `TASK_TIMEOUT`。新计划初始暂停，停掉同一工作的其他触发器后才点击「启用计划」。
5. 修改计划前点击「暂停计划」，等 Hub 确认并结束在途操作，再点击「编辑任务」。每次发布递增版本，保留同一任务的执行历史。修改后需再次启用。

**撤销与恢复**

停止调度时先暂停计划。撤销授权时，等任务结束，从本机清单移除模板并重启 Hub，再移除脚本。控制台保留发布记录并提示授权缺失。已开始的进程不会因在磁盘上编辑清单而自动停止。脚本内容变化后旧指纹失效，请先核实变更，执行 `--check` 并重启 Hub，再在「任务执行」中核对新指纹并重新发布。回退到旧 Hub 前先暂停所有在线计划并从清单移除 `[[task_templates]]`。

## 5. 常驻运行与值班

已按 2.1 安装的机器使用 `systemctl --user restart orchestrator-machine-hub.service` 重新加载 Hub 配置。手动安装的 Linux 服务器可直接使用包内的[系统级服务单元](../../deploy/systemd/system/orchestrator-machine-hub.service)。示例使用 `/opt/deploy/orchestrator-hub` 和 `orchestrator` 账号。自定义安装位置、账号或 CLI 搜索路径时，先调整单元。若已启用用户级服务，请先停用旧单元。每台服务器仅启用一种常驻方式。

```bash
cd /opt/deploy/orchestrator-hub
sudo install -m 0644 deploy/systemd/system/orchestrator-machine-hub.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now orchestrator-machine-hub.service
sudo systemctl status orchestrator-machine-hub.service
```

Linux 的同机互斥使用宿主机网络命名空间中的固定抽象 Unix 套接字，不开放 TCP 端口。macOS 使用 `/tmp/com.yeying.orchestrator.machine-hub.lock`。第二个进程即使更换 ID 和状态库也会退出。运行中不要删除锁文件、隔离网络命名空间或另起一份 `--once`。配置变化后重启现有服务即可。旧版进程只认识 SQLite 锁，升级前务必停止旧进程。

Hub 从安装目录根目录的 `.env` 读取 HUB_ID、Backend URL 和凭证路径。将配置文件限制为 root 和 Hub 服务账号可读，确认服务账号能读取配置、清单和 SQLite 目录后再启用。systemd 日志只记录 Hub 生命周期和命令摘要。服务脚本输出被丢弃，不会上传到控制台。

值班时先查看 Backend 执行记录中的操作名、完成状态、错误码和任务退出码，再按模块的本地日志位置排查。结果为 unknown 时，检查 Hub 网络、进程和本地 SQLite，避免盲目重试发布或其他可能已经产生副作用的操作。结果为 expired 时表示 Hub 未在命令期限内接收操作。

### 核对控制台和断线保护

- 在「机器运维」确认单条机器记录、最近心跳、Hub 与协议版本、清单编号和每个服务的探测时间。机器端按约 30 秒间隔更新资源摘要，CPU 使用率从第二次采样开始。趋势展示最近 60 个分钟桶，缺失时留空。
- 默认心跳超过 90 秒显示离线。清单的接收时间、采集时间和单项观测时间分别检查，默认超过 90 秒或机器时钟超前超过 30 秒时暂停相关操作。旧事件补报不会刷新心跳。校准两侧时钟并等待新的心跳和清单后再操作。
- 用户确认绑定当前目标的版本、能力和状态。正常轮询不影响确认。目标变化时刷新后重新确认。未领取的运维命令排队超过 60 秒过期，已领取后租约失效则显示 `unknown`，需人工核实执行证据。
- 在预发布主机上演练断网与重连，核对状态标记、按钮禁用、清单增长和事件续传。完整步骤见[多机验收](hub-staging-acceptance.md)。

## 6. 发布和回退

进入「机器运维 → 发布」查看已配置 `deploy_version` 的服务。按机器、服务或版本筛选，核对当前版本和目标版本。计数包含版本一致的服务。「仅查看」表示当前无法执行发布，请核对机器授权和本机清单。离线或清单过期时仅显示历史版本。

点击「核对发布」进入单个服务详情。确认机器、版本、健康检查和回退方案后，点击「部署」并二次确认。进入详情不会触发部署。操作期间查看「执行记录」，完成后核对最新版本及健康状态。控制台沿用本机指定的目标，未开放自选制品、批量升级或通用回退。

Router Gateway 试点使用[指定版本发布和回退](service-release.md#router-gateway-试点)。把已审批的包和清单放到本机，启用 `gateway_release`。此模式的目标版本、摘要、凭证路径与本地服务绑定。更换目标后需重启 Hub 并重新确认。

普通服务的启停与健康检查可以先通过控制台试点。自定义脚本方式的固定版本发布需要一个仅针对该服务的 manifest deploy_script，以及同一个服务版本目录里可核验的 deploy_version。发布脚本应：

1. 只允许 manifest 里的固定版本或受严格校验的一个版本参数
2. 校验包名、仓库来源、摘要或签名
3. 按该模块的既有 prepare、停止、配置迁移、启动、健康检查流程执行
4. 确认活动软链接指向目标版本
5. 失败时返回非零，并按模块安全策略恢复稳定运行状态
6. 不在退出码为 0 时留下 .first-install-pending

Orchestrator 不下载制品，不取代 deployer/operator/upgrade.sh 的模块清单、锁、WebDAV 凭证、首次部署确认、项目钩子、配置备份或既有回退操作。对于需要整批更新的现有流程，继续通过原入口执行。不要把批量升级脚本登记成单服务发布脚本。

运行有数据迁移、密码提示、静态站点联动、通知副作用或无自动回退的模块时，继续由既有流程和值班人员管理。完成部署入口改造及 staging 演练后，再把对应单模块发布入口登记到 manifest。服务运行稳定但用户不能确认代码或制品版本时，不要启用自动发布。
