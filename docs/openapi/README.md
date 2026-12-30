# HTTP 接口兼容与升级顺序

后端从 [OpenAPI 契约](orchestrator.json)加载路由。机器消息与 [Hub v1](../protocols/hub-v1.schema.json) 共用字段定义。服务运行时可读取 `/openapi.json`。

## 身份与访问边界

- `/api/v1/public/` 面向 Web。业务请求使用 `hub_session` 会话，机器接入、授权和命令操作还有钱包权限校验。登录和健康探测使用单独的访问规则。入口代理需限制登录和接入请求的频率，当前服务没有统一的应用层限流器。
- `/api/v1/internal/` 仅允许受信服务和受管机器按路径、方法访问。Hub 使用机器 Bearer 凭证，首次兑换使用一次性接入码。签发机器凭证、调试指令等路径要求独立管理员凭证，不能向公网或浏览器开放。Project 和 worker 使用各自服务凭证。新建运营管理能力应使用独立的 admin 路径、操作者身份与审计。
- 响应头 `X-Request-Id` 由后端生成。错误体保留 v1 数值 `code` 和 `detail`，新增同值 `request_id` 及可用于程序判断的 `error_code`。客户端按 HTTP 状态和 `error_code` 处理，`message` 用于展示。例如 401 对应 UNAUTHORIZED，403 对应 FORBIDDEN，409 对应 CONFLICT，422 对应 INVALID_ARGUMENT，503 对应 SERVICE_UNAVAILABLE。

## 机器接入与命令领取

| 操作 | 当前路径 | 兼容旧路径 |
| --- | --- | --- |
| 接入记录查询和签发 | GET、POST `/api/v1/public/machine/enrollments` | GET、POST `/api/v1/public/machine-enrollments` |
| 撤销接入码 | POST `/api/v1/public/machine/enrollments/{id}:revoke` | POST `/api/v1/public/machine-enrollments/{enrollment_id}/revoke` |
| Hub 领取命令 | POST `/api/v1/internal/hubs/{hub}/commands:claim?limit=1` | GET `/api/v1/internal/hubs/{hub_id}/commands?limit=1` |

领取会修改租约和尝试次数。反向代理需要允许新 POST 动作并禁止缓存旧 GET。原有管理员 POST commands 仍负责签发指令，不能复用为领取动作。新 Hub 仅在新路由返回 404 或 405 时兼容旧中心。遇到认证失败、超时或服务异常时，不在同一次同步中重复领取。

先配置代理及升级 Backend，再发布 Web、分批升级 Hub。回退时先恢复旧 Web，再回退 Backend。旧接口在 v1 继续可用，停用前需核对所有调用方。其余历史 v1 路径保持兼容，新路径按社区 [API 规范](https://github.com/yeying-community/book/blob/main/yeying/specification/API.md)设计。
