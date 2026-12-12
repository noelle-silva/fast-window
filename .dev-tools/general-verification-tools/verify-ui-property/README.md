> 归属：[通用验证原子](../README.md)

# verify-ui-property：固定种子 UI 状态机探索

在 `eucli-inst` 隔离租约内用无头 Chromium/Edge 经原生 CDP，对宿主现役界面执行固定种子的多步随机交互探索。它补的是「单条路径走通」之外的空白：确定性地把界面在主页搜索、列表点击、设置页签、应用商店、能力登记簿、后台管理、应用注册面板与导入对话框之间来回切换，每一步都重新核验界面没有白屏或崩溃。

## 入口

```text
node .dev-tools/general-verification-tools/verify-ui-property/run.mjs
node .dev-tools/general-verification-tools/verify-ui-property/run.mjs --seed 20261212 --steps 30
```

由仓根 `eucli-run.json` 的 `atom-ui-property` 登记，并与 `atom-ui-light` 组成 `verify-ui-fast`。

## 参数

| 参数 | 默认值 | 说明 |
| --- | --- | --- |
| `--seed <整数>` | `20261212` | 伪随机种子（mulberry32），同一种子在任何机器上生成同一条动作序列 |
| `--steps <步数>` | `30` | 探索步数，范围 1-200 |
| `-h, --help` | - | 显示帮助 |

## 前置条件

- Node.js 22+（CDP 驱动使用 Node 内置 WebSocket，不引入第三方包）；
- 已执行 `pnpm install`；
- 宿主机 `eucli-inst-server` 已运行且 `eucli-inst ping` 可达；
- 本机存在 Edge 或 Chrome。可用 `FAST_WINDOW_CDP_BROWSER`（或 `CHROME_PATH` / `EDGE_PATH`）显式指定浏览器可执行文件。

## 探索内容

动作由种子驱动，在合法状态之间转移：

- 主页搜索：空串、超长文本、Unicode/Emoji、特殊路径字符、原型污染键等语料；断言过滤结果是主页基线的子集，无结果时展示空状态；
- 清空搜索：条目数量恢复到主页基线；
- 列表项点击：随机点击一条 `[data-plugin-id]` 条目；
- 主页/应用商店/能力登记簿/后台管理：随机打开并返回；
- 设置页：随机切换常规、外观、数据、插件管理、应用注册、快捷键、WebView、关于页签；
- 应用注册面板：确认已注册应用正常展示；
- 导入插件对话框：打开后按 ESC 关闭；
- 刷新：清空搜索后刷新主页，条目数量保持不变。

每一步执行后断言：

1. `#root` 存在、子元素非空、根容器高度大于 0、页面有可见文本；
2. 存在导航锚点（搜索框 / 返回按钮 / 对话框之一），没有白屏或界面崩溃；
3. 全程 0 个 `console.error`、0 个未捕获 `pageerror`。

## 隔离与零污染

- 清单 `launch/eucli-inst-ui.toml` 申请 `web` 端口并托管 Vite 开发服务，浏览器直连适配层只在租约进程内生效；
- Vite 依赖预构建缓存改道租约临时目录，浏览器使用租约内的独立用户数据目录与自选调试端口；
- 外层运行前后比对 `git status --porcelain`，清单侧另有 `[protect] git_clean = true` 双重兜底；
- 租约回收后核验 Vite 端口关闭、本次租约归零。

## 输出与证据

- 每一步打印 `PASS | step n/N | 动作 | 明细 | view=...`，末尾打印 `ALL PASS | verify-ui-property | 总耗时 ... | seed=... steps=...`；
- 完整种子与动作序列写入租约证据目录（复用 `launch/eucli-inst-ui.toml` 的 `fast-window-ui-light/<lease>/`）：`ui-property-report.json`（含动作、视图状态、控制台告警与页面错误）；
- 失败时以非 0 退出，并原样打印 console.error / pageerror 内容与出错步骤。
