# slterm_runtime_protocol（core 层）

> Runtime v2 跨进程协议与 Operation 状态语义的独立 crate 边界。

## 决策与红线

- **旧协议不回流**：不得恢复 Runtime v1 方法、独立 handover schema、token 环境变量或端口文件凭据。原因：目标协议统一由 LocalControlServer 与 v2 schema 承载。边界：crate 边界保留不等于提供兼容入口。
- **不预实现目标协议**：没有对应实现任务时不得先加占位 DTO、空方法族或序列化壳。新增协议以 `assets/runtime-control-api.md` 与生成的 `assets/runtime-api-v2.schema.json` 为合同。
- **方法注册表单源**：线缆方法名、可用作用域、副作用类别、重试语义与参数／结果 schema 只在本 crate 的方法注册表登记；hello 能力摘要与 `runtime.describe` 的方法清单都由注册表派生，schema 入口按方法遍历。原因：路由、capabilities、describe 与 schema 漂移会让客户端观察到不存在的合同。边界：注册表只登记真实可用方法，作用域集合表达方法合同的可用面，服务端的认证与开放面仍由各作用域策略决定；新增方法先登记注册表，再接线服务器与生成资产。事件订阅／退订登记为连接级类别，handover 没有幂等键，二者不得宣称可安全重试。
- **操作状态只前进**：只允许 `Queued → Running`、`Queued → Failed`（登记后未派发的启动对账）与 `Running → Succeeded｜Failed｜Cancelled｜OutcomeUnknown`。原因：跳过执行或终态复活会破坏幂等查询与恢复事实，而未开始的排队项不能在恢复后永久悬挂。边界：`OutcomeUnknown` 是可查询终态，不自动重发；持久化与恢复由所属服务实现。`runtime.operation_get`/`runtime.operation_wait` 的线缆视图只含身份、状态、结果与错误；写请求参数散列只经本 crate 的 `params_sha256`，客户端与服务端共用同一推导。
- **面板身份与布局参数**：Panel 与 PanelGroup 方法不暴露运行期 `PanelId`；视图身份使用规范 ViewKey JSON 文本，组身份使用稳定 `PanelGroupId` 文本。拆分参数只带封闭方向与比例；resize 带从根到分割节点的布尔路径，路径可由快照布局树推导。客户端不提供视口，最小空间校验使用前台真实内容区。原因：PanelId 不属于持久身份，暴露后客户端可伪造运行实例，客户端自报视口也可绕过真实空间约束。边界：路径、项目归属、空组与几何约束由 application 的布局转换裁定，schema 只保证结构与非空/有限值。
- **应用聚焦与关闭**：`app.focus` 无参数；`app.close` 携带可选 `documents`（`save｜discard`）与 `hooks`（仅 `discard`，保存需要交互确认，不在线缆内）。两者都是写方法（结果 `OperationResource`）。缺少策略且存在脏 Document 或 Hooks 草稿时返回 `decision_required`，由调用方以新 `mutation_id` 重试；服务端不得弹模态或自动丢弃。存在在途关闭工作时返回 `NotReady`，且不登记稍后自动继续的挂起退出；存在失败关闭事实时同样不弹模态，由错误码表达需要处理。原因：非交互关闭必须由调用方作出显式决定，Runtime 不得偷偷延后退出。边界：运行终端不提供保留策略，关闭按作用域停止目标 PTY；真实保存、关闭协调与最终退出由 application 复用 CloseCoordinator；`Started` 只表示应用关闭的本地段已启动，不代表 GPUI 外的全局段已提交 `clean_shutdown`；成功回执表示全部保存、PTY 停止与本地持久冲刷已落定，保存失败必须回失败并保持现场，进程退出期间连接仍可能先断开；结果不明只能进入可查询的 Operation 终态。

- **项目移除策略**：`project.remove` 在 `project_id` 之外携带可选 `documents`（`save｜discard`）与 `hooks`（`discard`）。项目范围内最后引用的脏 Document 或 Hooks 草稿缺少策略时返回 `decision_required`；缺省字段仍可解析，由服务端在执行前判定。成功回执只在项目记录、布局、终端、独占 ViewState 与运行实例真实清理完成后发送；初始提交后失败返回 `NotReady` 并保留可重试关闭事实，不得提前回执成功。原因：非交互移除不得静默丢弃正文或草稿，也不能把已登记但未清理的意图伪装成完成。边界：保存、关闭协调与项目事实删除由 application 复用 CloseCoordinator；`hooks` 的保存仍需交互确认，不在线缆内；不弹确认面或失败决定面。

- **面板打开、保存与关闭**：`panel.open_file` 携带绝对 `path`，`panel.save` 与 `panel.close` 携带规范 ViewKey JSON 文本；三者都是写方法（结果 `OperationResource`）。`panel.close` 另带可选 `documents`（`save｜discard`），关闭最后引用的脏 Document 而缺少策略时返回 `decision_required`。`panel.open_file` 只接受可应用内编辑且落在既有项目根内的路径，`panel.save` 只接受 `editor｜markdown` 视图绑定的 Document。原因：Runtime 不得隐式创建项目，也不得另建打开或保存通道。边界：路径授权、类型判定与真实打开/保存由 application 复用同一 Document 链与保存链；完成回执必须在打开或写盘落定后发送，失败不伪装成功。

- **终端输入与执行**：`terminal.input` 携带 `terminal_id + generation + data`，`data` 必须原样写入 PTY，不追加回车；`terminal.execute` 只接受单行命令（拒绝 `\0`、`\r`、`\n`）并由服务端追加一次回车。两者都以稳定 `TerminalId` 文本与 PTY 代次定位，`generation` 必须大于零。原因：原始输入与显式执行是两种语义，自动补回车必须且只能由 execute 承担。边界：schema 只保证结构、非空与代次范围；终端身份解析、运行意图与代次匹配由 application 裁定；不得把 execute 建模为键盘事件序列。
- **终端分页读取**：`terminal.read` 携带 `terminal_id + generation + cursor?`，结果是 `TerminalReadResponse`（同身份、代次、输出 revision、本页 `data` 与可选 `next_cursor`）。游标是不透明服务端文本，绑定资源代次与输出 revision，任何变化都返回 `stale_cursor`，客户端必须重新读取。原因：终端正文只经分页读取，截断不得伪装成完整结果。边界：本 crate 只定义线缆形状与错误码；页面切分、代次校验与文本捕获由 application 的 `reads` 与 AppRoot 读取端口完成。
- **终端等待**：`terminal.wait` 携带 `terminal_id + generation + since_revision + timeout_ms?`，等到输出 revision 超过 `since_revision` 返回 `TerminalWaitResponse`；超时映射 NotReady、关闭映射 Closing，默认与上限均为 600,000 毫秒。原因：客户端不得轮询分页读取来发现新输出。边界：等待只读 revision，不返回正文；revision 与分页游标同源，变化后客户端应重新读取。
- **Agent 关联身份与写目标**：`agent.list` 接受空参数，`agent.get` 携带 `agent_id`；结果是 `AgentResource` 关联集合。对外身份有原生会话 ID 时是 `kind:native_session_id`，否则是 `kind@terminal_id`；同一身份可关联多个终端。状态是封闭 `AgentState` 枚举；`kind` 是持久会话来源 slug，允许先于目录登记，不在协议层封闭。`agent.input` 与 `agent.close` 是写方法，必须同时携带 `agent_id + terminal_id + generation`，以身份与 PTY 代次共同唯一定位。`agent.read` 与 `agent.wait` 复用 `TerminalReadResponse`／`TerminalWaitResponse` 结果形状，参数另含同一三元组；等待语义与 `terminal.wait` 相同。`agent.start`／`agent.resume`／`agent.fork` 是写方法，携带 CLI 类型或来源与会话身份及可选 `project_root`／`cwd`；命令构造与能力校验由 application 的 AgentCatalog 裁定，schema 只保证非空与路径形状。原因：Agent 事实必须来自同一 PTY 映射与 hook 状态，客户端不得自行拼 CLI 名单或猜测会话；只凭 Agent 身份可能歧义。边界：本 crate 只定义线缆形状；关联派生、纯 Shell 行过滤、身份与代次匹配由 application 裁定。
- **Git diff**：`git.diff` 携带可选 `project_id`、仓库相对 `path`（`/` 分隔、无 `.`/`..`、不以分隔符开头）与可选游标；结果是 `GitDiffResponse`（项目身份、路径、正文 revision、本页 `data` 与可选 `next_cursor`），分页与 `stale_cursor` 语义同终端读取。原因：Agent 与客户端审阅差异必须有界读取。边界：本 crate 只定义形状；差异来源、渲染、编码与超限拒绝由 application 裁定。
- **Git 状态**：`git.status` 携带可选 `project_id`（缺省为活跃项目），返回仓库根、分支、HEAD、上游、ahead／behind 与 porcelain v2 条目集合；条目字段是封闭原始状态与派生 staged／unstaged。原因：Runtime 与 Explorer 必须消费同一份 Git 状态事实。边界：本 crate 只定义线缆形状；项目解析、授权、子进程读取与错误映射由 application 裁定；正文读取（diff）走分页方法，不并入状态响应。
- **Git 破坏写前置**：`git.rollback` 携带可选 `project_id`、仓库相对 `path` 与封闭 `expected`（`modified｜deleted`）；`git.delete` 携带同一路径形状与 `expected`（`untracked｜staged_added`），另有缺省 `permanent=false`。两者都是写方法，结果固定为 `OperationResource`；`expected` 是专用前置条件，不接受通用 force 参数。原因：放弃未暂存更改与删除未跟踪/暂存新增都会销毁用户内容，调用方必须声明它看到的形态，服务端执行前复核。边界：路径、授权、状态重检与写盘由 application 裁定；回收站不可用明确失败，不由服务端隐式升级为永久删除。

- **Git 打开方法**：`git.open_diff` 与 `git.open_deleted` 是写方法（结果 `OperationResource`），各自携带可选 `project_id` 与仓库相对 `path`。`git.open_diff` 只接受当前映射为差异的条目（modified／renamed／conflict），`git.open_deleted` 只接受映射为删除的条目；映射不一致返回 `invalid_request`，不打开其他形态的落点。原因：Runtime 不得形成第二套打开映射或绕过 Commit 行的固定落点。边界：仓库绑定捕获、授权与真实视图打开由 application 裁定；ignored 与未出现在状态中的路径一律拒绝。

- **快照代次与终端生命周期写方法**：`TerminalResource` 携带当前 PTY `generation`（零表示没有存活 worker），客户端据此构造写方法参数。`terminal.close` 与 `terminal.reconnect` 都携带 `terminal_id + generation`，代次必须等于快照代次，失配映射 `revision_conflict`；reconnect 只接受已退出终端，成功分配新代次。`terminal.rename` 携带 `terminal_id + title?`，`null` 表示清除，空白与超过 128 个 Unicode 字符在协议层拒绝。原因：关闭与重连不得不命中重连后的另一个进程，标题输入必须有单一上限。边界：三者按稳定逻辑身份执行，不暴露运行期 `PanelId`；持久阶段语义由 application 的关闭协调器、重连实现与候选快照决定。
- **两阶段参数解析与写信封**：`RuntimeRequest` 先固定信封与方法名，再把 `params` 按方法二次解析为封闭结构；同构参数（例如同为 `{project_id}` 的两个写方法）不再靠 untagged 判别。写方法参数统一包在 `MutationParams<P>`：`client_id`、`mutation_id` 必填，`expected_revision` 可选，具体意图在 `request`。写方法结果固定为 `OperationResource`。原因：方法数增长后 untagged 集合既不可判别也不可维护。边界：未知字段由目标 DTO 的 `deny_unknown_fields` 拒绝；跨字段与方法语义（路径、授权、代次）不属于 schema 职责；写参数散列不由线缆携带，服务端按解析后的封闭意图生成方法级规范投影，协议只提供通用 `params_sha256`。
- **事件通知与续传**：`RuntimeEvent` 只含 revision、`RuntimeEventKind` 封闭枚举、资源身份文本与资源代次，不含正文、路径内容或凭据；当前枚举只登记已有真实发布点的 `project.activated`，面板与终端输出事件在接线前不得进入枚举，客户端以快照与 `terminal.read`／`terminal.wait` 的 revision 为准；新增事件类型必须先登记枚举与真实发布点。终端运行意图、Agent 状态、视图类型与 Git XY 状态同样使用协议枚举；`AgentResource.kind` 是持久会话来源 slug，允许先于目录登记，保持开放文本；`EventNotification` 是服务器单向通知，客户端不得回复。订阅参数固定为 `store_epoch + stream_epoch + since_revision` 三元组；不匹配或缺口以 `resync_required` 拒绝，客户端必须重新快照。原因：轻量事件与不可变快照共同构成客户端状态，正文走分页读取。边界：事件环、队列容量、滞后裁剪与发布所有权由 application 实现；本 crate 只定义线缆形状与封闭错误码。
- **依赖方向**：不得依赖内部领域 crate；Serde 与可选 schemars 只按目标协议实际需要有界引入。GPUI 与平台渲染框架禁入生产依赖。

## 验收与测试

- 定向测试：`cargo test -p slterm_runtime_protocol --test lib_tests -- --test-threads=1`；禁止 `--lib` 或裸 filter 直打默认 lib target。
- 合同门禁：`cargo test -p slterm_runtime_protocol --features schema --test lib_tests -- --test-threads=1` 逐字节核对随包 schema 资产与生成器，CI 与发布前置强制执行；资产必须由生成器产出，不手改。
- 旧 Runtime 与独立 handover 资产退役由 `scripts/tests/test_runtime_retirement.py` 机械守卫。
- 测试分层与隔离规则见 `.claude/docs/testing/strategy.md`。

## 操作

- 新增协议：同步 DTO、生成 schema、随包资产与 crate 测试，不手维护第二份字段真值。
