# 更新检查

> 检查官方发布、过滤渠道、维护提示状态；不授予安装权威。

## 决策与红线

- **资产合同单名化**：检查侧只认 `slTerminal-v{version}-windows-x64-setup.exe` 精确资产名（版本与架构编码在名称中）；URL 前缀、大小与摘要在下载侧二次校验，无旧品牌回退。原因：名称是检查侧唯一可验证字段，其余合同由下载侧复核。
- **渠道过滤**：GitHub `releases/latest` 之外的预发布/草稿一律拒绝；外部托管分发渠道（`platform::distribution`）在检查入口直接退出。原因：非官方渠道不得进入更新链。
- **限流回退的唯一触发** = REST 403/429；终 URL 必须是本仓 HTTPS + 精确数字 tag，`SHA256SUMS` 只恢复下载元数据，不授予安装权威。禁止嵌 token、猜包 URL、把 API 失败当最新。原因：限流回退不得被滥用为任意下载入口。
- **提示状态与用户设置解耦**：`update_state.json` 按版本生效；进程内 Mutex + 跨进程文件锁双闸，被占用时拒绝写入而非半写。原因：提示状态不得与设置写入互相阻塞或覆盖。
- **演练通道红线**：`test_source` 只接受 `http://127.0.0.1:<port>` 且要求同时隔离 `SLTERM_CONFIG_DIR` 与 `SLTERM_LOCAL_DIR`；存在 origin 时永不回落公网，release 构建编译期拒绝该 feature。原因：演练通道不得成为生产网络的第二入口。
- **启动检查 best-effort**：GPUI 后台执行体延迟 12 秒；断网/坏 JSON/限流只落 debug 日志，不弹错、不阻塞 UI。原因：启动检查失败不得阻断或打扰启动。

## 验收与测试

- 命令见 `.claude/docs/operations/commands.md`。
- 必测面：资产名精确匹配、渠道过滤、限流回退条件、提示状态按版本与文件锁、演练通道隔离、启动检查不阻塞。
- 真实更新链与发布面由构建产物人工验收，边界见 `.claude/docs/testing/exemptions.md`。

## 操作

- 启动：`update_check::start_task` 由 AppRoot `TaskId::StartupUpdateCheck` 登记，立即段调用 `update_download::hydrate`。
- 更新弹窗：打开即 `mark_prompted`；「稍后提醒」/「跳过此版本」经 `remind_later`/`skip_version` 落盘。
- 下载元数据：`fallback` 消费 `SHA256SUMS`；资产名合同与下载侧共用。
