# Machine Hub Staging 验收

这份清单用于真实 Backend + 两台机器 Hub 的 staging 验收。它不把 `--simulate` 或单元测试当作多机生产验收；每一项都要保存 Backend 命令/事件记录、Hub 日志和主机进程检查结果。

## 验收拓扑

```text
工作台/管理员 API -> Backend + PostgreSQL
                         /       \
                    Hub-A       Hub-B
                      |           |
                  OpenClaw-A  OpenClaw-B
```

要求：Backend 使用 staging PostgreSQL 并完成 SQL 迁移；Hub-A 和 Hub-B 使用不同的 `HUB_ID`、凭证文件、状态 SQLite、OpenClaw 状态目录和实例根目录。公网或跨主机地址必须使用 HTTPS；只有本机回环开发地址允许 HTTP。

## 1. 准备与凭证

在 Backend 主机上确认 `HUB_ADMIN_TOKEN` 不是默认值，然后为两台机器分别签发凭证。明文 token 只写入目标机器的 `0600` 文件，不要放进命令历史、工单或日志：

```bash
export BACKEND_URL=https://staging.example.com
export ADMIN_TOKEN='从受控 Secret 来源读取'

curl --fail-with-body -sS "$BACKEND_URL/api/v1/internal/hubs/hub-staging-a/credentials" \
  -H "Authorization: Bearer $ADMIN_TOKEN" -H 'Content-Type: application/json' \
  -d '{"expires_in_seconds":604800}'
curl --fail-with-body -sS "$BACKEND_URL/api/v1/internal/hubs/hub-staging-b/credentials" \
  -H "Authorization: Bearer $ADMIN_TOKEN" -H 'Content-Type: application/json' \
  -d '{"expires_in_seconds":604800}'
```

把响应中的 token 分别写入两台主机，并确认文件权限为 `0600`。凭证 API 只返回一次明文；列表 API 不能返回 token。

## 2. 两台 Hub 预检与启动

在两台独立主机各部署一个 Hub。将下列配置写入各自安装目录的 `backend/.env`。路径必须是该主机自己的持久卷，不能共用 NFS 状态库。

```bash
HUB_ID=hub-staging-a                 # B 主机改为 hub-staging-b
HUB_BACKEND_URL=https://staging.example.com
HUB_CREDENTIAL_FILE=/var/lib/orchestrator/hub/credential
HUB_CLIENT_STATE_DB=/var/lib/orchestrator/hub/state.sqlite3
HUB_RUNTIME_DIR=/var/lib/orchestrator
HUB_RUNTIME_ADAPTERS=openclaw
HUB_OPENCLAW_INSTANCES_ROOT=/var/lib/orchestrator/openclaw-instances
HUB_OPENCLAW_STATE_FILE=/var/lib/orchestrator/openclaw-state.json
HUB_OPENCLAW_SECRET_STORE_DIR=/var/lib/orchestrator/openclaw-secrets
HUB_OPENCLAW_COMMAND_TIMEOUT_SECONDS=300
```

使用服务账号执行 `scripts/run_machine_hub.sh --check`，确认预检列出 `openclaw`。按[接入手册](machine-operations.md)选择一个服务单元常驻。验证同机再次运行 `scripts/run_machine_hub.sh --once` 会被拒绝，原有进程保持在线。记录启动时间、Hub 版本、hostname、OS、Adapter capabilities，并在 Backend 数据库确认两台 Hub 都是 `online`。两台 Hub 的 inventory revision 应各自从 1 开始递增，不能互相覆盖。

## 3. 自动化只读预检

两台 Hub 都已启动、且各有一个已存在并声明 `inspect_instance` capability 的 staging OpenClaw 实例后，可通过管理员 API 做只读闭环检查。该脚本不会创建、启动或停止实例；它只显式向两台 Hub 下发 `inspect_instance`，轮询命令终态并在标准输出生成 JSON 证据：

```bash
export HUB_ADMIN_TOKEN='从受控 Secret 来源读取'
python3 scripts/accept_machine_hub_staging.py \
  --backend-url "$BACKEND_URL" \
  --hub hub-staging-a=openclaw-staging-a \
  --hub hub-staging-b=openclaw-staging-b \
  > hub-staging-acceptance.json
```

替换为各机器 inventory 中实际的 Hub ID 和实例 ID。凭证只从 `HUB_ADMIN_TOKEN` 环境变量读取，不放入参数或 JSON 证据。远程 Backend 必须使用 HTTPS；只有本机回环地址允许 HTTP。两项检查都为 `succeeded` 才算本项通过；超时、命令失败或 API 鉴权错误均需保留报告并人工排查。状态查询接口只返回状态与事件摘要，不返回任意命令结果或日志。

## 4. 正常命令闭环

在每台机器各准备一个仅用于 staging 的 OpenClaw 实例，然后通过受控命令 API 执行 `inspect_instance`、`start_instance`、`stop_instance`。命令请求必须使用唯一 `idempotency_key` 和递增 `desired_revision`，不能通过 shell 字段绕过 typed payload。

逐项核对：命令经历 `accepted -> running -> succeeded/failed`，Backend 保存 attempt、lease、trace 和事件 sequence；重复提交同一幂等键返回同一 `command_id`；同一实例的旧 revision 不能覆盖新 revision；Hub 离线时命令不会被 Backend 直接改成本机成功。

## 5. 租约失效与取消

在 staging 使用清单中专门登记的无副作用长任务（例如只执行 `sleep 90` 的脚本），然后验证以下两种情况：

1. 让 Hub 续租收到 `409`，或阻断 Backend 一段时间直到 lease 接近到期。
2. 在命令执行期间向 Hub 发送 `SIGTERM`，再让服务恢复。

预期结果：

- Hub 取消当前任务并终止受管进程组。
- 续租拒绝后，客户端记录 `unknown` 与 `EXECUTION_UNCERTAIN`。中途退出时，重启后先恢复 SQLite 中断记录并检查待上报事件。已过期或被替代的命令不会因迟到事件改变终态。
- 用 `ps -eo pid,ppid,pgid,args` 和按 profile 的 `pgrep` 检查没有残留的 Hub 管理进程组。主动脱离原进程组的后代必须单独记录并阻断上线。

## 6. Hub 重启恢复

在 `start_instance` 已产生本机副作用、但终态事件尚未回报时停止 Hub，保留本机 SQLite 和 OpenClaw 状态目录，重新启动同一 `HUB_ID` 的服务。检查：

- 重启后先补报 outbox 事件，sequence 连续且不重复。
- Adapter 依据本机 PID/profile 状态识别已经运行的实例，不重复启动。
- `pair_whatsapp` 等无法安全证明外部副作用的操作保持 `unknown`，不会盲目重放。
- 删除或重建 Hub SQLite、改用另一台机器的状态库都应被拒绝或视为新的 Hub，不得静默接管旧实例。

## 7. 凭证轮换与隔离

为同一 Hub 签发第二个凭证，原子替换本机凭证文件，确认下一次 heartbeat 使用新 token；随后撤销旧凭证并确认旧 token 得到 `401`。再用 Hub-A 的 token 请求 Hub-B 的 heartbeat/inventory，必须得到 `401`，且 Hub-B 的状态、inventory 和事件没有变化。

## 8. 上线门槛

以下任一项未满足，就只允许 staging，不得宣称多机生产可用：

- 两台 Hub 均能完成预检、heartbeat、inventory 和至少一条真实 OpenClaw typed command。
- 租约失效、Hub 终止、CLI 超时三类场景均无残留受管进程组。
- 重启恢复不会重复 start/stop 或 pair 外部副作用，unknown 命令有人工处置路径。
- 凭证轮换、撤销、错误 Hub 隔离和状态 SQLite 持久化均有记录。
- Backend、Hub、OpenClaw profile、实例目录和日志的权限/备份策略经过值班人员确认。

当前实现仍不保证清理主动脱离进程组的后代，也不判断外部服务端副作用是否完成；这两项在验收记录中必须有明确结果，不能以本地进程退出代替证明。

## 服务发现专项验收

在 Linux 预发布机器上准备无业务副作用的测试单元，分别验证用户级和系统级。按[机器运维手册](machine-operations.md)指定精确的单元名并仅开放测试所需动作。

1. 用服务账号检查 `systemctl --user show <单元名>` 或 `systemctl --system show <单元名>`，确认加载状态、作用域与控制台一致。切换未获纳管授权的钱包，确认没有纳管按钮。
2. 使用配置在 `HUB_MACHINE_ADOPTERS` 中的机器服务纳管管理员确认纳管。核对该钱包不能执行启停、发布或任务操作，进程未重启，Hub 重启后仍保留授权。只允许配置的动作，缺少本机权限时应失败并保留记录。
3. 打开重启确认框后在预发布机切换该单元的运行实例，核对旧确认失效。使用新确认重启，分别验证服务状态和应用就绪。
4. 解除纳管并确认进程仍然运行。再验证已有清单去重、临时失联后历史状态和启停按钮禁用。
