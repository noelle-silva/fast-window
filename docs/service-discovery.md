> 归属：[Fast Window 总入口](../README.md) · [架构与专题文档](README.md)

# 应用服务发现与直连接入说明（宿主侧契约）

本文档定义 Fast Window 宿主对外提供的**应用服务发现与连接协调**契约，面向服务提供方与服务消费方接入联调。

Fast Window 只负责静态发现协议实现者，并向运行中的提供方索取一次连接信息原样转交消费方；所有业务动作、参数、动态选项、执行、取消与结果交付均由消费方与提供方直连完成，不经过宿主。

---

## 一、职责与隔离边界

| 层次 | 负责方 | 边界 |
| --- | --- | --- |
| 应用管理 | Fast Window 宿主 | 负责应用注册、启动、进程树托管、窗口控制与宿主快捷命令；注册应用不等于注册业务动作 |
| 服务协调 | Fast Window 宿主 | 读取静态服务声明，提供按协议发现与按精确三元组索取连接信息；不理解业务字段，不缓存业务连接，不隐式唤醒应用 |
| 业务直连 | 提供方与消费方 App | 自行约定通信协议、动作清单、参数、选项、长耗时执行、取消与业务错误；划词文本与业务结果不经过宿主 |

多实例与进程归属边界：

- 只有由当前宿主拉起并托管的 App 实例参与当前宿主的联动。
- 独立启动的进程不参与平台联动，宿主不接管外部进程，也不跨宿主借用其他宿主托管的实例。
- 业务连接对象、宿主会话凭据与应用控制通道凭据互不替代，且均不得写入声明、持久化配置、普通日志或错误详情。

---

## 二、受管启动环境变量约定

Fast Window 在**全部受管启动路径**（主页启动/重启、快捷命令、全局快捷键、应用自启、开发控制台启动/重启及服务类应用启动）无差别注入以下两个环境变量，不对任何 App ID 做特判：

| 变量名 | 含义 |
| --- | --- |
| `FW_HOST_SERVICE_URL` | 当前宿主的本机服务发现与连接 HTTP 根地址（例如 `http://127.0.0.1:<port>`） |
| `FW_HOST_SERVICE_TOKEN` | 当前宿主会话的访问凭据 |

- 消费方调用宿主平台接口时，必须在请求头携带 `X-FW-Control-Token: <FW_HOST_SERVICE_TOKEN>`。
- 未注入上述变量（如独立启动）时，平台联动不可用，不影响应用自身独立运行。
- 旧环境变量 `FW_HOST_CAPABILITY_URL` / `FW_HOST_CAPABILITY_TOKEN` 已彻底退役，宿主启动子进程时会强制剥离父环境中的同名残留变量。

---

## 三、提供方静态服务声明（`fw-capabilities.json`）

服务声明随程序包静态发布，放置于应用 `fw-app.json` **同级目录**，文件名固定为 `fw-capabilities.json`：

```json
{
  "schemaVersion": "1.0.0",
  "services": [
    { "protocol": "text-selection.actions", "version": "1.0.0" },
    { "protocol": "text-selection.actions", "version": "2.0.0" }
  ]
}
```

规则与约束：

1. **格式版本**：首版固定为 `schemaVersion: "1.0.0"`；不提供服务的应用可省略该文件或写 `services: []`。
2. **协议 ID 语法**：`业务领域.服务职能`，两段均由小写英文单词以单个短横线拼接（如 `text-selection.actions`、`filesystem.search`），不得包含大写、下划线、数字、空白或版本号。
3. **版本语法与定位**：`services[].version` 必须符合严格 SemVer 2.0.0；服务按 `(appId, protocol, version)` 唯一定位，连接时逐字精确匹配，不做自动升级、降级或范围协商。
4. **读时最新**：宿主每次发现或连接均直接读取当前安装目录文件，注册时不拷贝副本。升级撤下最后一项服务时，新包须以合法空列表 `services: []` 覆盖，避免旧文件残留。
5. **错误隔离**：文件损坏或不支持的格式仅隔离该应用；可定位到单项的错误仅隔离该项；同一应用内重复声明的同一 `(protocol, version)` 全部冲突项均无效并各自报错，其余合法兄弟项继续可用。

---

## 四、消费方调用的宿主 HTTP 接口

所有接口均要求 `X-FW-Control-Token` 与 `FW_HOST_SERVICE_TOKEN` 一致；凭据缺失或错误返回 HTTP `401`（`FW_HOST_INVALID_SESSION`）。旧路由 `/capabilities`、`/capability/invoke`、`/capability/query-options` 均已移除并返回 HTTP `404`。

### 4.1 按协议静态发现

`GET /services?protocol=<protocolId>[&includeIcon=true|false]`

- `protocol` 必填且只能出现一次，不接受未知查询参数（如 `appId`、`launchPolicy`）。
- 缺省（或 `includeIcon=false`）不读取也不返回图标；指定 `includeIcon=true` 时仅在存在有效 `data:image/` 数据 URL 时附带 `icon` 字段，图标缺失时省略该字段并保留服务。
- 发现全程不触碰任何应用控制通道，不启动任何应用；未启动的提供方同样可见。

成功响应（HTTP `200`）：

```json
{
  "protocol": "text-selection.actions",
  "providers": [
    { "appId": "folders", "name": "收藏集", "versions": ["1.0.0", "2.0.0"] }
  ],
  "errors": [
    {
      "appId": "broken-app",
      "index": 1,
      "code": "FW_HOST_DUPLICATE_SERVICE",
      "message": "同一应用重复声明了同一协议版本：text-selection.actions@1.0.0"
    }
  ]
}
```

- 同一应用合并为一条记录，`providers` 仅含合法匹配项，无匹配时返回空数组。
- 文件级错误省略 `index` 字段；条目级错误附 0 基 `index`。

### 4.2 按精确目标索取连接信息

`POST /services/connect`

请求体：

```json
{
  "appId": "folders",
  "protocol": "text-selection.actions",
  "version": "1.0.0"
}
```

- 消费方已知目标三元组时可直接调用，无需前置调用 `GET /services`。
- 宿主依次核验：请求格式 → 当前宿主注册记录 → 实时磁盘声明（目标合法时，其他无关兄弟项错误不阻断本次连接）→ 当前宿主受管运行态与控制通道就绪态（同时核验运行中进程与当前注册目标可执行文件身份一致；旧程序运行中改注册为新程序时按新目标未运行返回 `503`，不向旧进程索取连接）。
- 目标未运行、启动中或控制通道未就绪时**立即返回 `503`**，零等待、零轮询、零自动唤醒。
- 控制通道就绪时，宿主向提供方发出单次 `getServiceConnection` 控制请求，总超时上限为 **3 秒**，零自动重试；若请求期间目标退出或已切换进程，宿主直接丢弃旧进程迟到应答。

成功响应（HTTP `200`）：

```json
{
  "connection": { "baseUrl": "http://127.0.0.1:31245" }
}
```

- `connection` 为提供方返回的 JSON 对象，宿主校验外层为 JSON 对象后**原样转交**，保留其全部嵌套结构、值类型与业务自定义字段。
- 消费方应在当前宿主会话内按 `(appId, protocol, version)` 内存复用连接对象、永不落盘；仅在业务传输判定连接失效时被动失效并重新申请，普通业务错误不驱逐有效连接。

---

## 五、提供方控制通道接入（`getServiceConnection`）

提供方沿用既有宿主控制通道握手（启动后向 `stdout` 输出 `{"type":"fw-app-control-ready","control":{"url":"http://127.0.0.1:<port>","token":"<token>"}}`），并在其本机 `POST /control` 中新增 `getServiceConnection` 动作。

宿主发送的请求（携带该应用自身的 `X-FW-Control-Token`）：

```json
{
  "action": "getServiceConnection",
  "protocol": "text-selection.actions",
  "version": "1.0.0"
}
```

提供方应答约定：

- **成功（HTTP `200`）**：返回包含 JSON 对象字段 `connection` 的 JSON 对象，例如 `{"connection": { ... }}`。业务直连通道须与宿主控制通道隔离，严禁把宿主专用控制地址或控制令牌直接交给消费方。
- **可控业务前失败（HTTP `503` / `502` / `500`）**：返回 `{"error": {"code": "FW_APP_...", "message": "可读说明"}}`。仅允许 `FW_APP_` 前缀（大写字母、数字、下划线）错误码；试图返回 `FW_HOST_` 或非法格式将被宿主统一拦截为 `502 FW_HOST_INVALID_RESPONSE`。
- 按 HTTP/1.1 响应完整性判断读取结束（覆盖 `Content-Length`、`Transfer-Encoding: chunked` 含尾段以及无正文状态码），收齐完整响应即完成，不等待对端关闭连接。
- 仅用于返回连接信息，必须在 **3 秒** 内完成应答；实际业务请求耗时不受该 3 秒上限限制。

---

## 六、错误码与 HTTP 状态映射

所有单次请求失败均返回 `{"error": {"code": "...", "message": "..."}}`，程序逻辑以 `error.code` 为准：

| 错误码 | HTTP 状态 | 来源与语义 |
| --- | --- | --- |
| `FW_HOST_INVALID_REQUEST` | `400` / `404` / `405` | 请求格式、查询参数、字段不合法，或路由/方法不存在 |
| `FW_HOST_INVALID_SESSION` | `401` | 缺少或错误的 `X-FW-Control-Token` |
| `FW_HOST_APP_NOT_REGISTERED` | `404` | 目标 `appId` 未在当前宿主注册 |
| `FW_HOST_SERVICE_NOT_DECLARED` | `404` | 目标应用未声明该 `protocol` |
| `FW_HOST_VERSION_NOT_DECLARED` | `404` | 目标应用声明了该协议，但未声明请求的精确 `version` |
| `FW_HOST_DECLARATION_UNREADABLE` | `409`（连接） / `errors`（发现） | `fw-capabilities.json` 存在但无法读取或超限 |
| `FW_HOST_INVALID_DECLARATION` | `409`（连接） / `errors`（发现） | `fw-capabilities.json` JSON 损坏、结构错误或条目不合法 |
| `FW_HOST_UNSUPPORTED_SCHEMA` | `409`（连接） / `errors`（发现） | 合法 SemVer 但平台不支持的 `schemaVersion` |
| `FW_HOST_DUPLICATE_SERVICE` | `409`（连接） / `errors`（发现） | 同一应用重复声明了同一 `(protocol, version)` |
| `FW_HOST_APP_NOT_RUNNING` | `503` | 目标应用未在当前宿主运行或已退出 |
| `FW_HOST_APP_STARTING` | `503` | 目标应用正由当前宿主启动中 |
| `FW_HOST_SERVICE_NOT_READY` | `503` | 目标应用运行中，但控制通道未就绪或不可达 |
| `FW_HOST_CONNECTION_TIMEOUT` | `504` | 向提供方索取连接信息超过 3 秒上限 |
| `FW_HOST_INVALID_RESPONSE` | `502` | 提供方响应非 JSON、缺少对象型 `connection` 或错误码不合规 |
| `FW_HOST_INTERNAL_ERROR` | `500` | 宿主内部异常 |
| `FW_APP_SERVICE_NOT_READY` / `FW_APP_SERVICE_UNAVAILABLE` | `503` | 提供方显式报告自身服务未就绪或暂不可用（原码保留） |
| `FW_APP_CONNECTION_INFO_FAILED` / `FW_APP_INTERNAL_ERROR` / 其他合法 `FW_APP_*` | `502` | 提供方显式报告获取连接信息失败（原码保留） |

---

## 七、保留项与联调核查清单

- **保留项**：既有窗口控制（`show` / `hide` / `toggle` / `close`）、宿主快捷命令读取（`describeHostShortcuts`）、应用注册与升级回滚、开发控制台及官方 FastWindow CLI（`fwin`，聚焦宿主与应用管理的五大控制域，已移除旧 `cap` / `capability` 命令，`host env` 展示 `FW_HOST_SERVICE_URL` 与完全打码的 `FW_HOST_SERVICE_TOKEN`）保持可用。
- **下一轮提供方（如收藏集）联调核查**：随包放置 `fw-capabilities.json`、在 `POST /control` 实现 `getServiceConnection` 返回独立业务连接对象、确保业务通道与宿主控制通道权限隔离。
- **下一轮消费方（如 Quick Bar）联调核查**：读取 `FW_HOST_SERVICE_URL` 与 `FW_HOST_SERVICE_TOKEN`、通过 `GET /services?protocol=text-selection.actions` 发现与 `POST /services/connect` 按三元组取连接、按会话内存缓存并处理被动失效，不持久化连接对象。
