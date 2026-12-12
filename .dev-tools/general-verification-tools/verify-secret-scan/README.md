> 归属：[通用验证原子总览](../README.md)

# verify-secret-scan：静态密钥扫描原子

以仓库根 `.gitleaks.toml`（继承 gitleaks 官方默认规则集）为唯一配置，扫描源码、暂存区与全量历史中的敏感凭据。

## 用法

```text
node .dev-tools/general-verification-tools/verify-secret-scan/run.mjs
node .dev-tools/general-verification-tools/verify-secret-scan/run.mjs --mode dir
node .dev-tools/general-verification-tools/verify-secret-scan/run.mjs --mode staged
node .dev-tools/general-verification-tools/verify-secret-scan/run.mjs --mode git
```

| 模式 | 扫描范围 |
| --- | --- |
| `dir` | 当前工作树文件 |
| `staged` | git 暂存区变更 |
| `git` | 全量历史提交（`--log-opts=--all`，覆盖所有分支与标签） |
| `all`（默认） | 依次执行 `dir` → `staged` → `git` |

可选参数：

- `--root <dir>`：仓库根（默认本脚本所在仓库），必须是含 `package.json` 与 `.gitleaks.toml` 的目录；
- `--gitleaks-bin <path>`：gitleaks 可执行文件，缺省依次取 `GITLEAKS_BIN` 环境变量与 `PATH`；
- `-h`、`--help`：显示帮助。

## 安全约定

- 所有模式强制携带 `--config`、`--no-banner`、`--redact`，命中内容在输出中脱敏；
- gitleaks 报告固定以 JSON 输出到 stdout，工具据此统计泄露数量；
- 源码不硬编码任何宿主机绝对路径。

退出码：全部通过 `0`，发现泄露 `1`，参数或环境错误 `2`。

## 白名单原则

`.gitleaks.toml` 只做两类最小放行：

1. 排除可重建的非源码产物与锁文件（依赖目录、构建目录、临时目录、包管理锁文件）；
2. 放行已人工审计确认的历史合成测试字面量与退役插件产物，每条均附注释与精确路径。

`tests/`、`scripts/tests/`、`src/contracts/` 永不整体放行。

## 单元测试

```text
node --test ".dev-tools/general-verification-tools/verify-secret-scan/**/*.test.mjs"
```

除参数解析、路径校验与参数构造外，测试会在系统临时目录写入运行期拼接的合成陷阱凭据，驱动真实 gitleaks 断言非零退出码、命中预期规则且输出已脱敏，结束后清理临时目录。
