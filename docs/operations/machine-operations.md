# 接入首台机器和现有服务

本文用 Machine Hub 纳管一台 Linux 生产机上的服务和本机脚本。它通过 HTTPS 主动连接 Orchestrator Backend。Backend 不需要 SSH 入站，不需要 Docker，也不保存机器的 service PID、脚本输出或环境变量。

本文只说明当前可执行的接入和运维步骤。Machine、Hub Installation、服务 Adapter 以及控制台命令闭环的目标架构见[生产机器控制面详细设计](../architecture/生产机器控制面设计.md)。

## 当前能力边界

- 机器列表由 Backend 的 HUB_MACHINE_OPERATORS 完整钱包地址 allowlist 控制。未列出的账户看不到机器。
- Machine Hub 只发现 backend/operations.toml 中明确登记的服务和任务。
- 每台机器的 Machine Hub 必须使用自己的 HUB_ID、短期凭证、SQLite 状态库和配置文件。不要复制其他机器的凭证或本地状态。
- 服务操作只调用本地模块的 scripts/starter.sh start|stop|restart。若配置了健康检查，再调用 scripts/health-check.sh --level all。控制台显示检查结果、退出码和安全错误码，不显示脚本 stdout、stderr 或日志文件内容。
- 定时任务由本机执行。计划初始暂停。每次执行最多等待配置的 1 至 900 秒，超时会终止子进程组。控制面不可达时，Hub 不能收取新命令，也不能回传结果。恢复后最多执行一个最近错过的计划时隙。
- Hub 重启会立即重新上报新清单。清单变更会改变 Runtime Instance ID。计划暂停状态和 Hub 的 SQLite、<state.sqlite3>.schedules/ 目录一起持久化。
- 操作审计和结果会保存到 Backend PostgreSQL。任务只回传状态和退出码，不上传日志。

deploy_instance 只调用本机 manifest 中配置的一个固定发布脚本和目标版本。发布脚本须自行核验制品来源、完整性、目标单元、退出码、活动版本和健康状态，并按需提供回退。Orchestrator 的发布确认页面显示 manifest 中固定的版本。

**不要把现有 deployer/operator/upgrade/upgrade.sh 直接登记为某个服务的 deploy_script。** 该脚本读取 upgrade-modules.conf，正常模式会遍历整份清单，而且首次部署会要求人工确认。当前没有按 Orchestrator 请求限定单模块和版本的接口。先继续通过原运维流程升级，或为目标模块准备经过验证的独立发布入口，再开放“部署”能力。--download-only 只下载制品，不部署服务。Orchestrator 不会把它伪装成单服务部署。

## 1. 部署 Backend 和配置机器授权

Backend 使用 PostgreSQL，并完成 SQL 迁移。backend/.env 中必须配置非默认的高熵 HUB_SESSION_SECRET 和 HUB_MACHINE_OPERATORS，并满足其他 Backend 生产配置。

例如，下面的值仅演示格式：

    HUB_MACHINE_OPERATORS='{"prod-router-01":["0x0123456789abcdef0123456789abcdef01234567"]}'

钱包身份和通行证身份最终都按登录会话里的完整钱包地址匹配。不要写短地址、用户名或 DID。修改授权后重启 Backend。allowlist 为空时所有用户都无权查看机器。

内置授权粒度为机器级。被授权的钱包能对 manifest 开放的该机器能力执行操作。当前没有组织角色、服务级 RBAC、审批流或多人会签。生产授权变更应走现有配置评审流程并留存变更记录。

## 2. 在 Linux 机器安装 Machine Hub

先用现有安全部署流程安装 Orchestrator 服务包到该机。服务包包含 Rust 后端、Machine Hub runner 和配置模板，运行时身份使用本机 .env。为 Hub 使用独立系统账号，避免以 root 常驻。只授予它读取目标发布目录、执行目标模块 starter/health-check，以及运行批准的脚本所需权限。不要给 Hub 通用免密 root shell。

在安装目录的 backend/.env 中填入该机器独有配置。敏感文件只允许服务账号读取：

    HUB_ID=prod-router-01
    HUB_BACKEND_URL=https://orchestrator.example.com
    HUB_CREDENTIAL_FILE=/var/lib/orchestrator/hub/prod-router-01/credential
    HUB_CLIENT_STATE_DB=/var/lib/orchestrator/hub/prod-router-01/state.sqlite3

先准备持久目录和凭证目录，并确认 token 来自受控的签发接口：

    sudo install -d -o orchestrator -g orchestrator -m 0700 /var/lib/orchestrator/hub/prod-router-01

在受控运维终端或 Hub 主机上为该 ID 签发凭证。将 ADMIN_TOKEN 通过受控 Secret 渠道提供给命令环境，输出直接写入 Hub 主机上的私有凭证文件。不要把响应复制到工单或 shell history。明文只返回一次。示例沿用仓库 staging 文档里的凭证接口：

    export BACKEND_URL='https://orchestrator.example.com'
    export ADMIN_TOKEN='从受控 Secret 来源读取'
    umask 077
    curl --fail-with-body -sS "$BACKEND_URL/api/v1/internal/hubs/prod-router-01/credentials" \
      -H "Authorization: Bearer $ADMIN_TOKEN" -H 'Content-Type: application/json' \
      -d '{"expires_in_seconds":604800}' \
      | jq -er '.token' > /var/lib/orchestrator/hub/prod-router-01/credential
    chmod 0600 /var/lib/orchestrator/hub/prod-router-01/credential

把凭证安全地放到 Hub 主机后，从同一部署目录运行预检：

    cd /opt/deploy/orchestrator
    scripts/run_machine_hub.sh --check --operations /etc/orchestrator/operations.toml

预检不访问 Backend，不创建设备状态库。确认本机到 Backend 使用 HTTPS，防火墙只需允许 Hub 出站访问 Backend HTTPS。

凭证会过期。轮换时先签发新凭证，再以同目录临时文件写入并原子替换 credential。Hub 每次发请求都会重新读取文件，因此保留旧凭证有效一段重叠时间即可，无须停止机器或把 token 复制到运行参数。

## 3. 先以只读清单接入现有服务

复制模板到仓库外的机器本地路径。文件由运维人员维护，建议 0600：

    sudo install -o orchestrator -g orchestrator -m 0600 \
      /opt/deploy/orchestrator/backend/operations.toml.template \
      /etc/orchestrator/operations.toml

编辑 /etc/orchestrator/operations.toml，使用正在运行的服务目录和实际版本目录：

    [[services]]
    id = "router"
    name = "Router 网关"
    directory = "/opt/deploy/router"
    health_check = true

    [[services]]
    id = "warehouse"
    name = "Warehouse"
    directory = "/opt/deploy/warehouse"
    health_check = true

/opt/deploy/<module> 应是现有模块的活动软链接。若路径不存在或不是服务目录，请从实际机器上核验。可以先只登记本机的一个模块。控制台显示其本机版本，并运行 scripts/health-check.sh --level all。

确认只读清单稳定后，逐服务添加：

    actions = ["start", "stop", "restart"]

应核验目标包中 scripts/starter.sh 的命令、实际 systemd user 服务身份、健康脚本是否非交互，以及启停后的实际健康表现。只开放用户当前可执行且可回退的动作。

## 4. 接入任务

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

## 5. 常驻运行与值班

用仓库提供的 systemd 模板或平台已有的进程管理器常驻运行：

    [Unit]
    Description=Orchestrator Machine Operations Hub
    After=network-online.target
    Wants=network-online.target

    [Service]
    Type=simple
    User=orchestrator
    Group=orchestrator
    WorkingDirectory=/opt/deploy/orchestrator/backend
    Environment=PYTHONUNBUFFERED=1
    Environment=PATH=/usr/local/bin:/usr/bin:/bin
    UMask=0077
    ExecStart=/opt/deploy/orchestrator/scripts/run_machine_hub.sh --operations /etc/orchestrator/operations.toml
    Restart=on-failure
    RestartSec=5
    NoNewPrivileges=true

    [Install]
    WantedBy=multi-user.target

此单元是配置示例。HUB_ID、Backend URL 和凭证路径来自 Machine Hub 当前工作目录下的 backend/.env。将配置文件限制为 root 和 Hub 服务账号可读，确认服务账号能读取配置、清单和 SQLite 目录后再启用。systemd 日志只记录 Hub 生命周期和命令摘要。服务脚本输出被丢弃，不会上传到控制台。

值班时先查看 Backend 执行记录中的操作名、完成状态、错误码和任务退出码，再按模块的本地日志位置排查。结果为 unknown 时，检查 Hub 网络、进程和本地 SQLite，避免盲目重试发布或其他可能已经产生副作用的操作。结果为 expired 时表示 Hub 未在命令期限内接收操作。

## 6. 发布和回退

普通服务的启停与健康检查可以先通过控制台试点。固定版本发布需要一个仅针对该服务的 manifest deploy_script，以及同一个服务版本目录里可核验的 deploy_version。发布脚本应：

1. 只允许 manifest 里的固定版本或受严格校验的一个版本参数
2. 校验包名、仓库来源、摘要或签名
3. 按该模块的既有 prepare、停止、配置迁移、启动、健康检查流程执行
4. 确认活动软链接指向目标版本
5. 失败时返回非零，并按模块安全策略恢复稳定运行状态
6. 不在退出码为 0 时留下 .first-install-pending

Orchestrator 不下载制品，不取代 deployer/operator/upgrade.sh 的模块清单、锁、WebDAV 凭证、首次部署确认、项目钩子、配置备份或既有回退操作。对于需要整批更新的现有流程，继续通过原入口执行。不要把批量升级脚本登记成单服务发布脚本。

运行有数据迁移、密码提示、静态站点联动、通知副作用或无自动回退的模块时，继续由既有流程和值班人员管理。完成部署入口改造及 staging 演练后，再把对应单模块发布入口登记到 manifest。服务运行稳定但用户不能确认代码或制品版本时，不要启用自动发布。
