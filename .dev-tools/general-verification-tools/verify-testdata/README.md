> 归属：[通用验证原子](../README.md)

# verify-testdata：测试数据生成器契约 + 真实宿主装载 + 故障负向验证

在 `eucli-inst` 隔离租约内，把 [eucli-testdata](../../eucli-testdata/README.md) 生成的测试数据装进真实静默 `fast-window.exe`，并用真实 `fw-dev.exe` 验证注册链路与故障拒收。

## 入口

```text
node .dev-tools/general-verification-tools/verify-testdata/run.mjs
node .dev-tools/general-verification-tools/verify-testdata/run.mjs --skip-build
```

由仓根 `eucli-run.json` 的 `atom-inst-testdata` 登记，并作为 `verify-all` 的实机阶段之一执行。

## 前置条件

- Node.js 22+（CDP 驱动使用 Node 内置 WebSocket，不引入第三方包）；
- 已执行 `pnpm install`；
- 宿主机 `eucli-inst-server` 已运行且 `eucli-inst ping` 可达；
- Windows + MSVC 工具链；首次运行会自动编译 `fast-window.exe` 与 `fw-dev.exe`，`--skip-build` 复用现有产物。

## 验证内容

1. **生成器契约自检**
   - `list --json` 稳定输出 5 个主题与 4 个预设；
   - `minimal` / `showcase` / `stress` 落盘结构与数量正确，`showcase` 覆盖 `desktop-app` 与 `service-app`；
   - 同种子重建文件树哈希一致；
   - `--append` 防重、批次递增，`--reset` 批次归 1；
   - 陌生目录 `--reset` 被拒且内容不变；
   - 源码树内部、仓库根祖先、磁盘根、用户目录、AppData 等非法路径全部退出码 2。
2. **实机装载 `showcase`**
   - 向租约 `dataDir` 以 `--append` 注入 `showcase`（宿主启动时已写入 `data/__app/app.json` 的窗口几何，追加只补缺、不覆盖）；
   - 真实 `fw-dev --port <devConsolePort> apps` 的注册数量、全部 id 与中文/Emoji 名称逐条命中；
   - WebView2 CDP 重载页面后，界面正文逐条出现固化应用名称；
   - 0 个 `console.error`、0 个未捕获 `pageerror`；宿主进程树 Win32 顶层可见窗口数为 0（窗口探针排除 tao 内部事件窗口与系统输入指示器浮层）。
3. **故障样本负向验证**
   - `faults` 产出单独落在租约临时目录，生成前后租约 `app.json` 与登记表 SHA256 不变；
   - 缺失 `fw-app.json`、非法 `type`、身份不匹配三个坏包逐个走真实 `fw-dev register`，必须非 0 退出且报错原因命中预期；
   - 含 `../escaped-traversal.txt` 成员的 zip 样本被确认为恶意成员，`fw-dev register` 同样明确拒收；
   - 负向注册全程既有登记表 SHA256 零篡改。
4. **收尾硬核验**
   - CDP 与 Dev 控制台端口关闭、本次租约释放、租约临时目录无进程引用；
   - 源码工作区 `git status` 前后一致；
   - 证据写入租约证据目录 `testdata-report.json`（含生成器契约、showcase 摘要、负向用例与进程树）。

## 隔离机制

- 复用 `launch/eucli-inst-host.toml`：宿主二进制复制到 `{{dir.temp}}/host-app/` 后启动，`dataDir`、WebView2 与注册表全部落在 `{{dir.data}}`；
- 生成器只接受租约目录作为输出，路径防线会拒绝任何源码树或系统目录；
- 追加发生在宿主运行期间，但只写生成器负责的宿主配置键、登记表与 `apps/` 包目录，已存在内容一律保留。

## 输出

- 每项检查打印 `PASS | ...`，末尾打印 `ALL PASS | verify-testdata | 总耗时 ...`（内层另有内层耗时）；
- 失败时非 0 退出，保留内层结构化结果供外层复述；
- 单元测试：`node --test ".dev-tools/general-verification-tools/verify-testdata/**/*.test.mjs"`。
