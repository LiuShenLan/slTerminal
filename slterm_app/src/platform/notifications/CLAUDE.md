# 原生通知平台面

> AUMID 注册、WinRT toast 投递、激活回投、任务栏闪烁与终端 BEL 响声；漏斗策略在 `crate::notify`。

## 决策与红线

- **漏斗策略不在本模块**：前台门控、全局/pane 节流、失败 episode、160 字符截断、文案全部在 `crate::notify`。本模块只做 AUMID 注册、WinRT 投递、toast 激活回投、任务栏闪烁与终端 BEL 响声。
- **BEL 响声**：`bell()` 只调用 `MessageBeep`（异步排队，不阻塞前台），是否发声由调用方按 `bell` 设置裁决；失败只丢失一次提示音。
- **AUMID 单点**：值 = `brand::WINDOWS_APP_ID`，只写 `HKCU\Software\Classes\AppUserModelId\<AUMID>`（免 COM/快捷方式/安装器/管理员）；幂等重写即自愈，进程内缓存失败下次投递重试。
- **线程模型**：`Show` 是跨进程 RPC，只在常驻 MTA worker 上跑；队列有界 32（满即丢）、活通知保留 64（不足会提前释放 Activated 回调）。worker 的 sender 与线程句柄同属一个槽位，壳退出时 `notifications::shutdown` 先释放 sender 再 join，同进程重启后下一次投递重建 worker；worker 异常断连时重建一次。
- **COM 生命周期红线**：WinRT 对象必须先于 `CoUninitialize` 释放（反序真机实测 0xc0000005）；worker 收尾与 `show_sync` 同序。XML 文本只保留 XML 1.0 合法字符（过滤控制符与 U+FFFE/U+FFFF 等非字符，保留 `\t`/`\n`/`\r`）。
- **时长映射**：`notification_duration` 在组装 xml 的 worker 处读取；设置只暴露 Default／Short／Long，Default 不写 `duration` 属性，Short → `short`、Long → `long`（WinRT toast 只有 short/long，无常驻档；应用内常驻语义不由此设置表达）。旧持久值在值模型解析时封闭迁移：5／10 秒归档 Short，30／90 秒与 persistent 归档 Long，未知值回默认；设置页不显示秒数或常驻选项。
- **测试隔离**：`cfg(test)` 构建短路真实投递（`show`/`dispatch`），系统面由 `.claude/docs/testing/exemptions.md` 登记、`notify-test` 诊断命令与人工 smoke 兜底。
- **图标资产**：IconUri 只认 exe 旁 `assets/app-icon.png`（与窗口／exe 图标同一母版）；缺失时不写 logo。原因：Toast、窗口与安装器必须共享同一视觉来源。边界：本模块只发现路径并写 IconUri，不负责生成或嵌入资产。

## 验收与测试

- 命令见 `.claude/docs/operations/commands.md`。
- 漏斗策略单元层全量：前台门控、闪烁先行、全局与 pane 节流、失败 episode、截断、时长 XML 映射（`notification_tests`）。
- 真实系统投递、AUMID 生效与视觉呈现由构建产物人工 smoke 兜底，边界见 `.claude/docs/testing/exemptions.md`。

## 操作

- 启动：`prepare()` 预注册 AUMID。
- 投递：`crate::notify::deliver_gpui*` 是唯一漏斗投递入口。
- 诊断：`slterm notify-test` 同步诊断命令（注册 → 时长 → 投递逐段 OK）。
- 动作按钮回传 `SltermShellEvent::NotificationChoice`；toast 点击回窗经 `NotificationFocus`（`windowing` facade 接管回窗路径）。
