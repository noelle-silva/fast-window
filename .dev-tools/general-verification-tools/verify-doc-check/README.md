> 归属：[通用验证原子总览](../README.md)

# verify-doc-check：静态文档体检

基于 `eucli-doc-manager`（`edm` v0.4+）对本仓库文档树执行零污染静态体检：校验死链、野文档、**根 `README.md` 一跳直达硬门禁（`depth-exceeded`）**、命名与边界纪律、AI 污染文件以及全部 Git 依赖锚点。

## 前置条件

- Node 22+；
- `edm` 0.4+ 可执行文件：加入 `PATH`，或通过 `EDM_BIN` 环境变量 / `--edm-bin` 参数指定。

## 运行方式

在仓库根执行：

```text
node .dev-tools/general-verification-tools/verify-doc-check/run.mjs
```

全部检查通过时退出码为 `0`；存在任意错误或严格模式下的告警（如漂移锚点）时立即以非零码退出。

## 参数

| 参数 | 说明 |
| --- | --- |
| `--root <dir>` | 目标仓库根，默认由脚本位置上溯 3 级得到；该目录必须同时存在 `package.json` 与 `README.md`，否则显式拒绝 |
| `--edm-bin <path>` | `edm` 可执行文件；缺省按 `--edm-bin` > `EDM_BIN` 环境变量 > `PATH` 查找 `edm` 的顺序定位 |
| `--mode <mode>` | 扫描模式：`source`（默认）、`auto`、`management` |
| `--max-depth <N>` | 根 `README.md` 最大链接跳数覆盖（非负整数，`0` 表示不限；缺省沿用 `edm` 默认规则） |
| `--no-strict` | 关闭严格模式（默认开启 `--strict`） |
| `-h` / `--help` | 打印中文用法并以退出码 `0` 退出 |

## 反证验证方法

单测包含负向反证：在系统临时目录构造两跳文档链（`README.md` → `docs/README.md` → `docs/deep.md`）与死链，用真实 `edm` 执行检查，断言非零退出且输出同时命中 `depth-exceeded` 与 `dead-link`；临时目录在测试结束后自动清理。

```text
node --test ".dev-tools/general-verification-tools/verify-doc-check/**/*.test.mjs"
```
