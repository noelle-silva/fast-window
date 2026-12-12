> 归属：[开发工具与验证原子总览](../README.md)

# eucli-testdata：fast-window 宿主测试数据生成器

零依赖 Node ESM 生成器。按主题原子与预设组合，把一个可被宿主隔离实例直接启动的测试数据目录写到任意**源码树之外**的目标目录，供本地调试、验证器与真实宿主实机验收共用。

## 入口

```bash
node .dev-tools/eucli-testdata/cli.mjs --help
node .dev-tools/eucli-testdata/cli.mjs list [--json]

node .dev-tools/eucli-testdata/cli.mjs generate --out <目录> [选项]
  --preset <minimal|showcase|stress|faults>   预设组合（默认 minimal）
  --topic <主题>                              追加主题原子，可重复
  --seed <整数>                               随机种子（默认 20261212）
  --count <整数>                              bulk-random 数量（默认 20，stress 预设默认 60）
  --append                                     防重追加，批次递增
  --reset                                      校验标记文件后清空重建
  --json                                       输出机器可读结果
```

退出码：`0` 成功；`1` 写盘或运行期失败；`2` 参数、预设、主题或输出路径不合法。

## 输出布局

```text
<out>/
  .eucli-testdata.json                 # 生成器标记（--reset 的准入凭据）
  data/
    __app/
      app.json                         # 宿主配置：焦点模式、快捷键、窗口几何、WebView、Dev 端口
      storage/
        registeredApps.json            # 真实宿主读取的应用登记表
        wallpaper.json                 # host-preferences 写入的壁纸偏好
    wallpapers/showcase.png            # host-preferences 写入的合法 PNG 占位图
  apps/
    <app-id>/package/fw-app.json       # 合法 v5 清单
    <app-id>/package/<app-id>.exe      # 合法占位可执行文件
  corrupt-config/                      # faults 预设：按子目录分置的损坏配置样本
  corrupt-packages/                    # faults 预设：按子目录分置的坏应用包样本
```

登记表落在 `data/__app/storage/registeredApps.json`，与宿主 `storage_value_path("__app", "registeredApps")` 的真实契约一致；`data/__app/app.json` 只承载宿主配置。

## 主题原子

| 主题 | 内容 |
| --- | --- |
| `registered-apps` | 6 个高质量固化应用：`desktop-app` / `service-app` 各半，中文与 Emoji 名称、合法命令声明、占位 exe 与登记记录 |
| `host-preferences` | 焦点模式 `normal`、快捷键、窗口几何、WebView 视频设置、`devConsolePort`、壁纸配置与 PNG 占位图 |
| `bulk-random` | 由种子与批次确定的 N 个合成 v5 应用；id 内嵌批次号（`bulk-b<批次>-<序号>`） |
| `corrupt-config` | 损坏 JSON `app.json`、混入非对象与错误字段类型的登记表、超范围窗口坐标的登记记录 |
| `corrupt-packages` | 缺 `fw-app.json`、非法 `type`、身份不匹配（注册未声明的 exe）、含 `../` 成员的 STORE zip |

## 预设组合

| 预设 | 基底 | 主题 | 用途 |
| --- | --- | --- | --- |
| `minimal` | 是 | 无 | 仅最小合法骨架：`app.json`、空登记表、`apps/` |
| `showcase` | 是 | `registered-apps` + `host-preferences` | 真实宿主装载与界面展示验收 |
| `stress` | 是 | `bulk-random`（默认 60 个） | 批量应用与登记表压力样本 |
| `faults` | 否 | `corrupt-config` + `corrupt-packages` | 只产出故障样本，不混入可启动基底 |

主题可以自由叠加：`--preset minimal --topic bulk-random --count 8` 会在基底之上追加一批合成应用。

## 确定性与追加语义

- 同一组 `--out / --preset / --topic / --seed / --count / 批次` 生成的文件树字节级一致；
- `bulk-random` 的批次号参与种子派生与 id 生成，`--append` 每次只新增下一批，绝不覆盖或重复上一批；
- `--append` 对既有内容只补缺：`app.json` 与登记表按「既有键优先」合并，主题文件存在即跳过；
- 同一预设重复 `--append` 不会产生重复登记记录，标记文件的 `batch` 会递增；
- `--reset` 先校验 `.eucli-testdata.json` 属于本生成器，再清空重建，批次归 1；目标不存在或缺少标记文件一律拒绝。

## 路径防线

生成器显式拒绝：

- 空路径；
- 源码树内部目录，以及包含仓库根的上级目录；
- 磁盘根目录、Windows 系统目录、Program Files、ProgramData；
- 宿主机用户主目录、`APPDATA`、`LOCALAPPDATA` 本身；
- 已存在的普通文件路径；
- UNC 网络路径（Windows）。

`--append` 与 `--reset` 互斥；不带模式时目标目录必须不存在或为空。

## 验证

```bash
node --test ".dev-tools/eucli-testdata/tests/**/*.test.mjs"
```

测试覆盖 `list`、4 个预设、同种子确定性、批次追加防重、标记重建与陌生目录拦截、全部非法路径拒收，以及「生成器源码只导入 Node 内置模块与相对模块」的零依赖约束。

端到端装载与负向验证见 [verify-testdata](../general-verification-tools/verify-testdata/README.md)。
