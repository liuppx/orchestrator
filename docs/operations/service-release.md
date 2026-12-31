# Backend、Hub 安装与单服务升级

中心部署 Backend、PostgreSQL 和独立 Web。每台受管服务器只部署一个 Hub。两个服务包分别以 `orchestrator-service/` 和 `orchestrator-hub-service/` 为根，各自使用根目录 `.env` 和独立持久化路径。Hub 的制品 ID 和包名使用 `orchestrator-hub-service`，部署模块仍为 `orchestrator-hub`，活动链接保持 `/opt/deploy/orchestrator-hub`。生产由值班人员批准后执行，先升级中心，再逐台更新 Hub。不要让 Hub 通过自己的命令队列停止自身或中心 Backend。

| 制品 | 活动链接 | 验收依据 |
| --- | --- | --- |
| `orchestrator-service` | `/opt/deploy/orchestrator` | 本版本进程、HTTP health、数据库 schema、version 和未登录访问保护 |
| `orchestrator-hub-service` | `/opt/deploy/orchestrator-hub` | 本版本进程、凭证预检、Backend 接收心跳和清单、命令轮询成功 |
| `orchestrator-web` | `/opt/deploy/static/orchestrator-web/current` | 独立静态站点，见[部署与运维](deployment.md) |

源码仍按 `backend/` 和 `hub/` 分开，发布包则各自扁平化，直接包含 `.env.template`、`bin/`、`scripts/` 和 `version`。Backend 包额外包含 `agents/`，Hub 包额外包含 `operations.toml.template`。旧版嵌套 Backend 和 Hub 包可通过本发布工具升级到新版扁平包，既有源码布局不变。

## 构建和验证

Linux x86_64 发布以 Ubuntu 22.04 的 glibc 2.35 为运行基线。构建机需要 binutils 的 `readelf`。打包时逐个检查二进制的 GLIBC 版本依赖，发现更高要求会中止发布。优先使用与生产相同的发行版和架构构建。已发布的归档若在 `prepare` 阶段报 GLIBC 版本缺失，保留当前服务，使用相同标签在兼容的构建机重建并重新校验清单。

由 systemd 托管时，单元的 `WorkingDirectory` 使用对应活动链接，`ExecStart` 从该链接调用 `scripts/starter.sh start`。使用 `Type=forking` 时，`PIDFile` 指向服务的外置 PID 文件。配置 Deployer 的 `UPGRADE_SYSTEMD_UNITS` 和 `FILE_VERIFY="sha256sum"` 后，由 Deployer 调用 systemctl 完成切换。以下直接使用发布工具停止和启动进程的示例适用于脚本独立管理的服务。

从干净的已提交源码构建，构建机系统、CPU 和运行库需与部署机一致。两次构建的本地演练可在没有常驻 Hub 的非 root 测试机执行。安装 Rust、C 工具链、Node.js、npm、jq、tar、curl、openssl、PostgreSQL 命令行工具和服务端工具。

```bash
before=$(mktemp -d)
after=$(mktemp -d)
bash scripts/package.sh --ref HEAD --source-commit HEAD --version 0.1.1 --output-dir "$before"
bash scripts/package.sh --ref HEAD --source-commit HEAD --version 0.1.2 --output-dir "$after"
bash scripts/verify-release.sh "$before" "$after"
```

演练使用本机 Unix 套接字上的临时 PostgreSQL 和回环端口，检查错误摘要拒绝、配置保留、版本、SQLite 文件、清单序号和凭证连续性。两个版本可以来自同一提交。正式发布由社区打包流程传入标签提交、源码提交和实际版本。请在目标系统上重新演练。

### 构建约束

社区发布器提供隔离的源码检出和空输出目录。`--ref` 指向发布提交，`--source-commit` 指向其源代码提交，`--version` 为不带 v 的三段版本。打包脚本只构建本机架构制品，不推送、打标签或部署。Web 使用 Node.js 22.12+，从指定提交单独导出源码并执行 npm install。本仓库未跟踪 npm 锁文件，依赖版本可能随 registry 变化。Rust 构建锁定根目录 Cargo.lock。

安装前按受信来源校验清单和制品摘要。服务包只分发模板，`runtime/` 的凭证、SQLite、进程状态和日志均留在机器上。Backend 和 Hub 启动脚本会检测运维工具依赖。Backend 需要 jq、curl 和 ps，Hub 需要 jq 和 ps。缺少工具时，Linux 使用 apt、dnf 或 apk 安装，macOS 使用 Homebrew。Linux 安装要求 root 或免密 sudo。Hub 的 Rust 进程自身无需 jq 或 curl，检查用于保证随包提供的健康和验收命令可用。PostgreSQL 服务、数据库和账号需要提前配置，Backend 启动会自动应用未执行的 migration。`starter.sh start` 默认最多等待 Backend readiness 120 秒，超时后停止这次启动并返回失败。可用 `STARTUP_TIMEOUT_SECONDS` 调整等待时间。停止服务默认先等待 30 秒，超时后重新确认进程归属，再强制停止并等待 5 秒。可用 `STOP_TIMEOUT_SECONDS` 与 `FORCE_STOP_TIMEOUT_SECONDS` 调整。

### 健康检查与自动化测试

在安装目录执行下列只读检查。健康检查默认 readiness，支持 liveness、readiness、dependency、all。Backend 检查本版本进程、HTTP 和 PostgreSQL 迁移，Hub 检查当前 PID 及 90 秒内成功同步的记录。Hub 的同步记录是最近成功通信的证据，网络刚中断时可能仍在有效期内。使用 `--base-url` 检查指定 Backend 时跳过本机进程检查。

```bash
bash scripts/health-check.sh --level all --timeout 10 --retries 2 --interval 2 --format json
bash scripts/test.sh --suite smoke --format json
bash scripts/test.sh --suite smoke --format junit --output /tmp/orchestrator-smoke.xml
```

健康检查的超时按检查项计算，测试超时按套件计算。退出码 0 表示通过，1 表示断言或检查失败，2 表示参数或配置错误，3 表示环境或框架错误，4 表示超时。健康检查读取 HEALTH_BASE_URL、HEALTH_TIMEOUT、HEALTH_RETRIES、HEALTH_INTERVAL、HEALTH_FORMAT，命令行优先。测试报告可用 TEST_RUN_ID 和 ORCHESTRATOR_ENVIRONMENT 关联部署批次与环境。请为每次验收指定独立的报告输出文件。

源码根目录无参数运行 `bash scripts/test.sh` 执行 Rust 单元及发布工具回归。`--suite integration` 需要独立的 ORCHESTRATOR_TEST_DATABASE_URL。源码 `--suite all` 包含这两组，报告按套件分组统计。安装包单独运行 smoke，检查就绪、版本、未登录访问边界或 Hub 预检与同步。用例标识见 `--help`。端到端业务流程由社区 Tester 执行，不在生产机创建测试业务数据。

## 首次安装

在部署机用专用账号执行。准备仅可信账号可写的 `/opt/deploy`，确保运行用户可以创建版本目录和链接。通过受信渠道从构建结果 `target/release/orchestrator-release` 分发校验过的原生工具。首次安装后也可以使用当前服务包内的 `bin/orchestrator-release`。

从 Warehouse 将审批对应的 manifest 和该模块归档下载到同一目录。和审批记录独立核对 manifest 的 SHA-256，禁止用刚下载的文件自行生成信任依据。示例中的版本和文件路径必须换成实际值。请在同一 shell 中完成所选模块的步骤。

```bash
set -e
umask 077
module=orchestrator
# 受管机改为 module=orchestrator-hub
version=v0.1.2-abcdef0
manifest=/opt/packages/orchestrator/v0.1.2/release-manifest.json
read -r -p '审批记录中的 manifest SHA-256 ' approved_sha
/opt/tools/orchestrator-release --module "$module" --unpack --version "$version" \
  --manifest "$manifest" --manifest-sha256 "$approved_sha"
package_root="$module-service-$version"
cd "/opt/deploy/$package_root"
```

`--unpack` 只解包。已有活动链接或目标目录时会中止。校验失败时保留原服务。已有旧版安装时先确认由哪个脚本或系统单元管理，禁止在同一台机器上重复接入。

**中心 Backend** 在新版本目录执行以下步骤。编辑时设置独立的 `HUB_DATABASE_URL`、非默认的 `HUB_SESSION_SECRET`、外置的 `HUB_RUNTIME_DIR` 与 `HUB_INSTANCES_ROOT`，按[配置说明](configuration.md)填写身份、密钥和授权。两个目录都用持久化绝对路径，如 `/var/lib/orchestrator/control` 和 `/var/lib/orchestrator/instances`。留空 `HUB_REPO_ROOT`，启用应用部署 worker 时也要外置应用和配置目录。

```bash
install -m 0600 .env.template .env
vi .env
bin/orchestrator check-release
```

**受管机 Hub** 在独立 Hub 版本目录执行下面的命令。使用控制台签发的接入码，在交互提示中输入。`--configure-only` 创建自己的配置和凭证，后续由标准脚本管理。既有 Hub 从原安装复制 `.env` 并保留同一机器 ID、凭证、SQLite、计划和实例路径，跳过接入码步骤。先停用旧的 systemd 或 launchd 单元，确认只有一个管理入口。

```bash
bash scripts/install_machine_hub.sh --configure-only https://orchestrator.example.com prod-router-01
bash scripts/run_machine_hub.sh --check-release
```

**两个模块** 分别在自己的版本目录完成首启。Backend 会在进程启动时自动连接 PostgreSQL 并应用待执行迁移。若失败，查看 `HUB_RUNTIME_DIR` 下对应的日志并在该目录修复配置，必要时先运行 `bash scripts/starter.sh stop`。通过验收后才创建活动链接。

```bash
bash scripts/starter.sh start
bash scripts/starter.sh status
bash scripts/health-check.sh --level all
bash scripts/test.sh --suite smoke
package_root="$module-service-$version"
ln -s "$package_root" "/opt/deploy/$module"
```

Hub 就绪依据保存在 `HUB_RUNTIME_DIR/hub-client/HUB_ID/ready`，包含当前 PID 和最近成功同步时间，超过 90 秒失效。长任务期间成功心跳会续期。检查不启动第二个 Hub。控制台应看到正确的版本和增长的清单序号。脚本启动不自带开机恢复，需由运维平台在重启后调用活动路径的 `starter.sh start`。前台 systemd 和 launchd 模式的安装与重启见[机器接入手册](machine-operations.md)，不可与这套 PID 脚本并用。

## 逐个升级

先暂停新操作，等待任务结束，备份数据库、配置、凭证和外部状态。只有已验证新旧数据格式兼容的版本才能使用自动进程回退。带破坏性迁移的版本必须走专用停机和备份恢复流程。以下示例每次只操作一个已用上述脚本启动的模块。

```bash
module=orchestrator
# 在下一台机器上选择 orchestrator-hub
current=v0.1.2-abcdef0
next=v0.1.3-1234567
manifest=/opt/packages/orchestrator/v0.1.3/release-manifest.json
read -r -p '审批记录中的 manifest SHA-256 ' approved_sha
release_tool="/opt/deploy/$module/bin/orchestrator-release"
if [ ! -x "$release_tool" ]; then release_tool="/opt/deploy/$module/backend/bin/orchestrator-release"; fi
"$release_tool" --module "$module" \
  --from "$current" --version "$next" --manifest "$manifest" --manifest-sha256 "$approved_sha"
```

工具按模块锁定 `/opt/deploy/.<module>.releases.jsonl`，在本机校验当前链接、仓库、单元、完整版本、目标路径、摘要和归档内容。目标版本的 `scripts/upgrade.sh` 先检查旧配置，再停止旧进程并复制权限受限的 `.env`。Backend 在进程启动时执行数据库迁移，Hub 预检凭证及适配器。旧版 Hub 的嵌套配置会在切换时迁移到新包根目录。新进程通过健康检查、冒烟和 finalize 后才原子切换链接。升级有短暂停机。检查日志中的目标版本、摘要和结果，保留旧版供人工恢复。

| 结果 | 处理 |
| --- | --- |
| `activated` / 0 | 核对活动链接、控制台版本和业务请求，再继续下一台 |
| `rolled_back` / 20 | 目标失败，旧进程已重新启动并通过检查。保留隐藏的 `.failed-*` 目录用于排查，其中可能包含配置，按密钥管理 |
| `recovery_failed` / 21 | 立即人工介入，先查新旧 PID、日志和数据库版本，按备份策略恢复 |
| 其他非零、记录中断或控制台 `unknown` | 核实实际进程、软链接、数据版本和健康状态，禁止盲目重试 |

进程回退不会撤销 PostgreSQL、SQLite 或其他外部写入。断电、强制中止、Hub 任务超时或租约失效可能打断恢复。若旧版已无法读取新 schema，需要停止写入并恢复匹配备份。两版目录都可能含敏感配置，清理前先确认所有持久化目录均已外置。

社区 Deployer 同样可以分别登记 `orchestrator`、`orchestrator-hub`，调用包内的 prepare、copy-config、post-copy 和 finalize。它有自己的批量选择、锁和回退流程。禁止两个入口同时操作同一模块。批量升级后另行执行 smoke 和回退验收。

## Router Gateway 试点

仅支持已用 Router 脚本安装、只有 `config.gateway.yaml` 且不需要数据库迁移的 Gateway。首次安装和 Router 集群继续走原流程。Hub 必须具有该模块的发布权限。将 Gateway 的共享令牌和至少一个上游 key 放入 0600 的私有 dotenv 文件。文件只接受 `ROUTER_GATEWAY_SHARED_TOKEN`、`ROUTER_GATEWAY_UPSTREAM_API_KEY`、`ROUTER_GATEWAY_OPENAI_API_KEY` 和 `ROUTER_GATEWAY_GEMINI_API_KEY`，不传到控制台。预先确认 Gateway 进程的托管方式，systemd 默认可能在停止 Hub 单元时同时终止其启动的子进程。

按[运维清单模板](../../hub/operations.toml.template)配置 `services.gateway_release`，填入已审定的本地清单路径、清单摘要、私有配置路径和唯一目标版本。重启 Hub，在控制台核对当前与目标版本，点击部署。此入口只开放检查和指定版本发布，自动发现不会授权发布。工具执行 Gateway 自带的健康检查及冒烟，Hub 另行复核版本和可选本机探针。复核发生在切换之后，失败时需人工复查。控制台执行记录使用 `DEPLOY_ROLLED_BACK` 和 `DEPLOY_RECOVERY_FAILED` 区分恢复结果，主机保留 `.router.releases.jsonl`。
