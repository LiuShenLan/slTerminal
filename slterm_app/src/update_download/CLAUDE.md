# 更新下载与安装 handoff

> 下载、校验、安装交接与恢复；不信任 UI 数据，不自行安装。

## 决策与红线

- **下载器不信任 UI 数据**：资产名/版本/官方 URL 前缀/大小/摘要格式二次校验；无 SHA-256 一律拒绝下载。原因：UI 数据可被伪造或过期。边界：缺任一校验字段即拒绝。
- **校验链通过才原子替换**：长度、`MZ` 头、SHA-256、512 MiB 上限；中断或错误响应只能留在 `.part`，不得变成可执行文件。原因：半份或伪造产物不得进入安装链。
- **代次作废链**：取消或换版本后旧任务的进度/完成写入全部失配；取消不需要旧任务句柄，且旧任务不持有最终文件锁，新任务可立即并行重试。原因：旧任务不得覆盖新版本状态或阻塞重试。边界：每次任务使用独立 `.part` 临时名；最终发布只在短暂发布锁内复核会话代次后原子替换，取消竞态下零 final 落盘。
- **文件机是持久证据**：helper 只有见到 `commit.json` 才有安装权威；未 commit 即 Drop 的 `PreparedUpdate` 写 `cancel.json` 并终止 helper。孤儿 `plan`/未 commit 的 `ready` 事务在启动时按 cancel 安全默认收尾。原因：跨进程安装必须以文件证据而非内存状态裁决。
- **helper 红线**：不按映像名杀进程、不自行安装、不绕过参与者身份核对；helper 物化自 `handoff.ps1`，`SLTERM_CONFIG_DIR`/`SLTERM_LOCAL_DIR` 为单名数据根变量，计划必须同时保存双数据根。原因：helper 是独立进程，不能信任映像名或内存状态。边界：只按计划文件与参与者身份执行。
- **工作区恢复归属**：安装事务不保存旧 session 工作区快照；重启后由启动链从当前 `workspace.db` 恢复。原因：工作区权威已迁到 SQLite，旧快照会成为不可消费的第二序列化。边界：不得重新引入 `workspace.json`、恢复票或旧 `session.json` 读写。
- **安装目录归属**：安装器管理的安装（旁置 `unins000.exe`）才允许自覆盖；便携 zip 走下载页手动替换。原因：覆盖不受管的目录会破坏用户文件。边界：便携包只手动替换，不进入自更新链；计划路径须为有效 Unicode，规范化前缀剥离无损。
- **共享安装闸门**：`arm`、`prepare_with` 与启动消费共用同一可安装资产校验（分发形态、提权隔离、资产合同、版本策略：不降级且不早于首个 Inno 安装基）。
- **关闭守卫**：更新安装预约分「待定」与「确认」两种持久态：`arm` 只写 `install-pending.json`；只有统一关闭的最终状态提交完成（`install_scheduled`）才原子提升为 `install-next.json`。关闭取消、失败、知情放弃、无 writer 完成或 AppRoot 销毁时待定文件被删除；进程崩溃留下的待定文件在启动时清理且从不作为安装授权。原因：安装预约不得绕过脏 Document 关闭守卫，内存标志也不足以表达最终提交事实。边界：启动消费只以确认文件为安装授权；`apply_scheduled` 在路径解析前清除待定文件，确认文件读取后立即原子失效再按策略决定是否准备；`arm` 先写待定再撤旧确认；`install_scheduled` 返回结果，失败时解除预约并写安装失败证据。`AppRoot::begin_update_install` 只在关闭前登记守卫并启动关闭；`cancel_update_install` 是用户显式放弃入口。
- **消费面**：启动链在系统安装事务守卫之后消费 `apply_scheduled`：预约成功即退出进程交给 helper 覆盖安装，失败解除预约并继续正常启动；`prepare/commit` 与 `UpdateInstallGuard` 由更新域的协调器装配，不读取旧 session 或工作区快照。`integration_update` 覆盖退出中断（未 commit 按 cancel 收尾）与已 commit 等待 helper 结果。

## 验收与测试

- 命令见 `.claude/docs/operations/commands.md`。
- 必测面：校验链（`update_asset_validation_rejects_mismatch`）、代次失配、文件机 commit/cancel 与孤儿恢复、安装目录归属判定。
- `fake_release_server_full_chain_rehearsal_is_green` 覆盖发布链彩排；`update-test-source` 提供隔离彩排通道。
- 真实 setup.exe 覆盖安装与提权链由构建产物人工验收，边界见 `.claude/docs/testing/exemptions.md`。

## 操作

- 下载：`update_check::start_task` 立即段调用 `update_download::hydrate`，消费 `failed_update`/cache 双证据。
- 更新协调：消费 `DownloadStatus` 进度、`ready_path`、`prepare/commit` 与 `UpdateInstallGuard`；重启后由启动链从当前 `workspace.db` 恢复。
