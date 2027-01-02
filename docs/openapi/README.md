# HTTP 接口约定与升级顺序

后端从 [OpenAPI 契约](orchestrator.json)加载路由。机器消息与 [Hub v1](../protocols/hub-v1.schema.json) 共用字段定义。服务运行时可读取 `/openapi.json`。

## 身份与访问边界

- `/api/v1/public/` 面向 Web。业务请求使用 `hub_session` 会话，机器接入、授权和命令操作还有钱包权限校验。登录和健康探测使用单独的访问规则。入口代理需限制登录和接入请求的频率，当前服务没有统一的应用层限流器。
- `/api/v1/internal/` 仅允许受信服务和受管机器按路径、方法访问。Hub 使用机器 Bearer 凭证，首次兑换使用一次性接入码。签发机器凭证、调试指令等路径要求独立管理员凭证，不能向公网或浏览器开放。Project 和 worker 使用各自服务凭证。新建运营管理能力应使用独立的 admin 路径、操作者身份与审计。
- 响应头 `X-Request-Id` 由后端生成。错误体保留 v1 数值 `code` 和 `detail`，新增同值 `request_id` 及可用于程序判断的 `error_code`。客户端按 HTTP 状态和 `error_code` 处理，`message` 用于展示。例如 401 对应 UNAUTHORIZED，403 对应 FORBIDDEN，409 对应 CONFLICT，422 对应 INVALID_ARGUMENT，503 对应 SERVICE_UNAVAILABLE。

## 机器名称

`GET /api/v1/public/machines` 返回 `display_name` 和 `can_rename`，运行时机器目录也返回 `display_name`。未命名时显示 Hub ID。目标机器操作员通过 `PUT /api/v1/public/machines/{hub_id}/name` 提交当前显示名 `expected_name` 和新名称 `display_name`，返回固定的 `id` 和保存的 `display_name`。命名规则见[机器运维](../operations/machine-operations.md#机器命名)。名称已被占用或原名称已变更时返回 409，刷新后再提交。只有纳管权限时返回 403，未授权机器返回 404，格式校验失败返回 422。

## 机器属性

`GET /api/v1/public/machines` 包含 `profile`、`profile_revision` 和 `can_edit_profile`。仅机器操作员可以读取地址并调用 `PUT /api/v1/public/machines/{hub_id}/profile`。请求体包含当前 `expected_revision` 和完整 `profile`，省略的属性会被清除。响应包含机器 ID、保存的属性和新版本。重复保存相同内容不递增版本。仅纳管权限返回 403，未授权机器返回 404，版本冲突返回 409，格式错误或地址类别不符返回 422。属性不进入运行时目录、任务参数或 Hub 协议。

## 机器任务与计划

- `GET /api/v1/public/machines` 返回 `can_publish_tasks`。仅机器操作员可见 `task_templates` 和 `task_publications`。发布状态有 `pending`、`applied`、`authorization_changed`，分别表示等待回报、最近清单已匹配、脚本授权已变化或缺失。判断当前状态时需同时检查机器在线和清单新鲜度。
- `PUT /api/v1/public/machines/{hub_id}/task-publications/{template_id}` 接收 `expected_revision`（首次为 0）、`fingerprint`、`name`、`timeout_seconds`、`schedule`（手动为 null）。成功返回 200 及已保存的版本定义。仅服务纳管者返回 403，未授权机器返回 404，版本冲突、授权变化、清单过期、计划未暂停或操作未完成返回 409，参数不合法返回 422。
- 心跳声明 `supports_task_templates=true` 后 Hub 可上报 `task_templates`。Backend 仅通过该机器的心跳 `task_definitions` 返回与最近授权匹配的最新版本。清单中的 `task_revision` 参与 `target_revision` 计算。发布和启用是两个独立操作。

- `GET /api/v1/public/machines` 的任务条目返回 `next_run_at`，表示当前时间之后的预计计划时刻。未启用、观测过期或缺少起点时为空。Hub 托管任务有执行事件时包含 `latest_run`，外部系统 cron 沿用 `cron_observation.report`。
- `GET /api/v1/public/machines/{hub_id}/task-runs?instance_id=...` 仅向具有机器查看权限的钱包返回当前清单中 Hub 托管任务的最近 30 次执行，按最新事件序号倒序。每个 `run_id` 保留最后一个事件，响应省略日志和原始命令。缺失或非法 ID 返回 422，未授权、未登记任务、服务或系统 cron 返回 404。系统 cron 历史继续请求同级 `cron-reports`。
- 心跳响应声明 `supports_interval_anchor=true` 后，新 Hub 才在已启用的运维间隔任务中携带 `schedule_enabled_at`。该字段仅用于估算，不改变命令确认版本。先升级 Backend，确认已应用迁移 `0017_machine_task_runs` 和后续迁移，再升级 Web 和各 Hub。

## 系统计划

- 心跳响应 `supports_system_tasks=true` 表示 Backend 可接收清单的可选字段 `system_task_scan`。按来源上报 `complete` 和最多 128 条摘要。只接收计划元数据，重复 ID、未知字段或不合法的计划返回 422。
- `GET /api/v1/public/machines` 包含 `task_discovery`、`system_tasks` 和 `can_manage_system_tasks`。计划的 `managed` 表示是否纳管，`status` 为 `present`、`missing` 或 `unknown`。所有时间采用 RFC 3339。
- 机器操作员调用 `PUT /api/v1/public/machines/{hub_id}/system-tasks/{task_id}`，提交 `action` 和从该计划读取的 `expected_revision`。仅支持 `adopt` 和 `unmanage`。无机器访问权限返回 404，只读访问返回 403，清单失效、版本冲突或重复提交返回 409。接口只改变跟踪关系。
- `system_task_missing` 告警按机器和计划定位。解除纳管后，已有缺失告警的 `monitoring_ended=true` 表示停止监控，`resolved_at` 表示记录结束时间。详见[系统计划发现和纳管](../operations/machine-operations.md#系统计划发现和纳管)。

## 机器当前告警

`GET /api/v1/public/machines` 的每个 `MachineView` 带有 `alerts` 数组，字段定义见 `MachineAlert`。它按当前有效数据动态聚合机器离线、清单/资源过期、资源阈值、服务状态、任务报告和服务发现异常。资源阈值可通过 Backend 的 `HUB_MACHINE_ALERT_*_PERCENT` 配置。无告警时返回空数组。跨机器定位使用机器 ID 与告警 ID 的组合。`observed_at` 表示观测来源的时间，无法推断告警首次触发时间。详情见[机器当前告警](../operations/machine-operations.md#机器当前告警)。

## 告警记录与通知

- `GET /api/v1/public/machine/alerts` 返回钱包可见的未恢复记录和每台机器最近 30 条结束记录。可选 `incident_id` 可额外定位保留期内的单条授权记录。响应仅提供通知开关和最近投递状态，不返回接收地址、令牌或操作人钱包。
- `POST /api/v1/public/machines/{hub_id}/alerts/{incident_id}/actions` 要求机器操作员权限。提交 `action` 和 `expected_revision`，动作可取 `acknowledge`、`silence` 或 `unsilence`。仅静默需要 `hours`，可取 1、4、24。已恢复、版本冲突或重复操作返回 409。无机器访问权限返回 404，仅具查看权限返回 403。
- Webhook 以 JSON 发送 `opened`、`reminder`、`resolved` 事件。接收端应使用 `Idempotency-Key` 请求头或正文的同值 `event_id` 去重。重试可能重复送达。可选认证使用 `Authorization: Bearer`。时间使用 RFC 3339。下面是首次通知示例。

```json
{
  "event_id": "8e0ad649-0489-43da-ae33-5d109edbbf7f",
  "incident_id": "56f7433a-4670-488f-8501-52d87ff2127e",
  "event": "opened",
  "hub_id": "machine-01",
  "opened_at": "2027-01-02T01:00:05Z",
  "created_at": "2027-01-02T01:00:05Z",
  "occurrences": 1,
  "alert": {
    "code": "hub_task_failed",
    "severity": "warning",
    "title": "Hub 任务执行失败",
    "target_kind": "task",
    "target_id": "daily",
    "observed_at": "2027-01-02T01:00:00Z"
  },
  "console_url": "https://console.example.org/machines?incident=56f7433a-4670-488f-8501-52d87ff2127e"
}
```

## 机器凭证自动轮换

`POST /api/v1/internal/hubs/{hub_id}/heartbeat` 响应中的 `credential_rotation_due=true` 表示该凭证可申请轮换。两步请求均使用空 JSON 对象，令牌通过 Bearer 传递。详见[操作和回退](../operations/machine-operations.md#23-自动轮换机器凭证)。

| 路径 | 授权与行为 |
| --- | --- |
| POST `/api/v1/internal/hubs/{hub_id}/credential-rotations` | 当前令牌申请，返回一次性可读的候选令牌和 `pending_until`。未授权续期返回 403，未到期或已有待确认申请返回 409。 |
| POST `/api/v1/internal/hubs/{hub_id}/credential-rotations:confirm` | 使用候选令牌确认，返回原凭证 ID 和新到期时间。用已完成轮换的当前令牌重试只返回现有到期时间。过期或已撤销的令牌返回 401。 |

## 机器接入与命令领取

心跳响应包含 `supports_discovery_issues=true` 时，Hub 可在完整清单中附带 `discovery_issues`。每项限服务 ID 和固定原因码，最多 32 项，同一 ID 不能重复或与同次清单的 `discovered.<id>` 实例并存。新清单省略字段会清空上次异常。`GET /api/v1/public/machines` 按钱包授权返回机器及其异常列表，客户端按机器的 `inventory_stale` 判断时效。排查见[机器运维](../operations/machine-operations.md#3-发现与纳管现有服务)。

内部管理员命令中，机器运维适配器的 `get_instance_logs` 使用 `service_logs` 参数，最多 200 行，单元由本机清单确定。`diagnose_instance` 使用 `service_diagnose` 参数，必须指定 `auto_recover=false`。日志和诊断回执分别使用 `service_logs` 和 `service_diagnosis`。日志正文最多 16 KiB，过期后可为空。机器命令详情仅向有操作权限的钱包返回该机器运维适配器的结果。

| 操作 | 当前路径 |
| --- | --- |
| 接入记录查询和签发 | GET、POST `/api/v1/public/machine/enrollments` |
| 撤销接入码 | POST `/api/v1/public/machine/enrollments/{id}:revoke` |
| Hub 领取命令 | POST `/api/v1/internal/hubs/{hub}/commands:claim?limit=1` |

领取会修改租约和尝试次数。反向代理需要允许 POST 动作。原有管理员 POST commands 仍负责签发指令，不能复用为领取动作。Hub 只使用当前 POST 领取路径，旧版只支持 GET 领取的 Hub 不受支持。遇到认证失败、超时或服务异常时，不在同一次同步中重复领取。

当前调用方先使用当前 Backend 和 Hub 协议，再按常规顺序升级 Backend、Web 和 Hub。Backend 保留管理员 POST commands 的签发用途。API v1 以当前 OpenAPI 契约为准，新路径按社区 [API 规范](https://github.com/yeying-community/book/blob/main/yeying/specification/API.md)设计。
