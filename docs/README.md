> 归属：[Fast Window 总入口](../README.md)

# Fast Window 架构与专题文档

本目录存放 Fast Window 宿主平台的核心架构、应用服务发现与直连体系及技术专题说明。

## 文档导航

| 文档 | 职责 | 何时必读 |
|---|---|---|
| [development.md](development.md) | 本地开发、构建、静态门禁与 `eucli-run.json` 自动化验证入口 | 搭建开发环境、提交前自检或调整验证命令时 |
| [platform-architecture.md](platform-architecture.md) | v5 侧车三层架构、双模式运行行为、窗口快捷键规则与宿主清单/升级约定 | 开发或接入新 v5 App、调整宿主窗口/进程控制时 |
| [service-discovery.md](service-discovery.md) | 应用服务发现与直连接入说明（静态声明、`FW_HOST_SERVICE_*`、发现与连接接口、`getServiceConnection` 与错误码映射） | 接入业务服务提供方、消费方或修改平台发现与连接协议时 |
| [plugins.md](plugins.md) | 旧版插件契约、Manifest 声明与权限模型（仅作参考兼容） | 排查或本地导入旧版插件时 |
| [tauri-proxy-gateway.md](tauri-proxy-gateway.md) | 插件安检门与转发网关（iframe 沙箱）设计说明 | 维护旧版插件网关与代理安全边界时 |
