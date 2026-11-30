# slterm_settings（core 层）

> 设置与主题色表的值权威：值模型、JSON 值层与键注册表；数据根与写通道硬机制归 application。

## 决策与红线

- **零生产依赖**：JSON 值层由内部模块自实现；不得新增任何生产依赖（`architecture/dependencies.toml` 机械强制）。
- **纯值边界**：本 crate 不读取数据根环境、不推导 OS 目录、不执行文件或环境 I/O；设置文件位置与字节读取由 application 经 `AppPaths`/`settings_store` 显式提供。原因：core 保持领域值权威，application 统一拥有启动解析、OS 访问与写通道。边界：不得重新引入路径参数式读写 API（`try_load_at` 一类）。
- **段嵌套是磁盘契约**：每个键归属一个语义段，「键 → 段」映射单源在 `keys` 注册表；未登记键读不出，未知键/用户手改段在对象树原位保留。原因：浅合并写不得丢用户手改内容。边界：新增键必须先登记段归属。
- **SettingsRegistry 单源**：每个字段登记类型、缺省值、作用域、校验器、敏感性、导出／重置资格与保存模式；`RawSettings` 的领域校验和缺省回退只经该目录。原因：字段目录与运行值不得各自维护默认及校验事实。边界：单字段非法只回退自身；未知命名空间本地保留但不导出；敏感字段禁止导出，自定义主题与 Hooks 授权不进入普通设置导出。
- **宽容与严格解析**：键缺失/类型不符/null 一律回退默认；授权路径（安装器）用 `try_from_json_bytes` 严格解析 application 读入的字节，损坏不得当默认。原因：用户手改文件不应导致启动失败。边界：授权路径必须区分「缺失」与「损坏」；缺失语义归 application。
- **恢复默认是纯投影**：`default_settings_tree` 只删除注册表 resettable 键并保留未知段与授权选择；备份、原子写、审计与保存锁归 `settings_store`。原因：恢复默认不得形成弱于保存通道的第二写盘路径。边界：本 crate 不提供任何写盘 API。
- **契约数值**：`MAX_PERSIST_BYTES` 等上限是外部可依赖面，改动须评审并补测试。
- **ConPTY 输入模式段**：`conpty_input_modes` 是域外段，不占注册表条目；段形态由本 crate 逐字段宽容解析为 `ConptyInputModesSetting`，缺键与错类型回默认三态。字段语义与默认值锚定在 `slterm_terminal`，设置页不暴露该段。原因：段读取必须走唯一值权威，终端核心只消费投影。边界：新增字段须同步两侧。
- **Agent 基础配置段**：`agent_files` 是域外段，保存按 CLI 的展示模式/自定义名单/别名/运行时开关与按 AgentRoot 的运行时清单；段解码对缺失字段回默认、出现但类型或枚举非法时整段拒绝，未注册 CLI 条目原样保留。纯校验只覆盖名称形状、清单内大小写不敏感唯一与别名形状；跨内置命令命名空间冲突归 application。根层可见性投影 `AgentRootVisibility` 由设置页与文件树共用，过滤只是显示规则。原因：展示配置与根过滤必须共享同一值事实，且未知 CLI 不得因页面未显示被删除。边界：本 crate 不读写 settings 文件、不做真实目录或可执行命令检查。
- **Agent 根段宽容解码**：`agent_roots` 段结构非法时整段拒绝；单条非法保留可展示的名称/路径/身份为 `UnresolvedAgentRoot` 并继续解析其余条目，有效根与未解析项分开返回。原因：一个手改坏条目不得让全部自定义根与授权静默消失。边界：宽容结果不生成部分根；真实目录存在性与身份冲突归 application 扫描，不在本 crate 判定。
- **主题语义合同**：内置与自定义主题只承载完整语义颜色 token 与 ANSI 16 映射。原因：仅暗色定位与配色单点要求主题不混排其他外观状态。边界：不做 WCAG 校验、对比度提示、缺色回退或自动主题回退；缺槽、未知字段、重复字段、非法色值与外部引用一律拒绝，不生成部分主题；ANSI 16–255 只按 xterm 色立方与灰阶公式派生，不保存第二份色表；材质、密度、字体、窗口几何、媒体与效果不属于主题。
- **UI 槽派生边界**：主题只提供背景、前景、次要文字、边框、accent、状态色、链接与 shell 等 UI 槽；组件库主题的对应 token 由 application 在 `Theme::change` 之后写入，侧栏语义色再经应用主题访问器派生。原因：自定义主题的 UI 值不进入持久 token 扩展，也不能被组件库默认值覆盖。边界：`slterm_settings` 不持有 GPUI 主题对象，也不在主题文档中新增侧栏专用 token。
- **BlurMode 与外观值**：`BlurMode` 枚举表达窗口材质档位，默认 `None`（性能安全档）；具体档位与映射以类型定义为准。原因：bool 无法表达材质与性能档位。边界：材质平台调用只在平台封装模块。
- **零迁移**：设置只读写 `AppPaths` 配置根下的 `settings.json`；旧版 exe 同级文件不看不迁。原因：全新 fork，迁移机制成本高于重配。边界：旧数据不构成兼容义务。
- **文件命名去品牌**：设置文件名固定为 `settings.json`，由 `AppPaths` 统一拼接。原因：目录名已带品牌，文件名不重复品牌，避免下次改名产生迁移链。

## 验收与测试

- 定向测试：`cargo test -p slterm-settings --test lib_tests <filter> -- --test-threads=1`；禁止 `--lib` 或裸 filter 直打默认 lib target。
- JSON 往返、键注册表完备性、宽容／严格字节解析与恢复默认纯投影是必测面。
- 测试分层与隔离规则见 `.claude/docs/testing/strategy.md`。

## 操作

- 修改设置键：先在 `keys` 注册表登记完整字段元数据，再改值模型与读写转换；同步补往返、校验与缺省回退测试。
- 新增主题：加入内置目录 + 调色板；不做对比度校验或提示。
- 新增读取语义：application 读取字节后交 `RawSettings::from_json_bytes`／`try_from_json_bytes`；本 crate 不新增路径参数式文件 API。
- 新增写盘或恢复默认行为：落在 `slterm_app::settings_store`，复用保存锁、`atomic_file` 与 `audit`。
