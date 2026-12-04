# slTerminal 领域术语

> slTerminal 的领域语言：只定义概念、身份与边界，不描述实现模块、存储格式或开发计划。行为契约见 [架构总览](.claude/docs/architecture/overview.md) 与各模块 `CLAUDE.md`。

## 工作区与视图

**项目（Project）**：拥有稳定 **ProjectId** 的顶层容器；显示名与根路径都不是项目身份。
_Avoid_: 工作区、工程

**ProjectId**：项目的稳定身份，独立于显示名与根路径。

**活跃项目（Active Project）**：主区当前显示的项目；项目集合非空时恰好一个。切换不销毁项目布局或运行实例，应用级侧栏按各自数据根规则响应。
_Avoid_: 当前项目

**应用工作区（Workspace）**：整个应用持有的项目集合、布局与运行状态；不是单个项目，也不是项目布局。
_Avoid_: 工作区（单用）

**项目布局（ProjectLayout）**：一个项目的分屏树布局，由 **PanelGroup** 叶节点组成；每个项目恰好一个，多项目布局同时存活。
_Avoid_: 网格布局、工作区

**面板组（PanelGroup）**：布局中的叶节点与页签容器，拥有激活 **Panel**；空组自动移除。
_Avoid_: 组、tab group

**PanelGroupId**：面板组的稳定身份，随布局持久化。

**面板（Panel）**：项目布局中的存活视图宿主（`PanelHost`），内容为封闭 `PanelContent`：Terminal、Editor、Markdown、Diff、Paged、GitShow、Recovery、Settings。Panel 不得跨项目移动。
_Avoid_: 标签页、view、PanelHost

**PanelId**：只标识存活 Panel 实例；关闭后销毁且不复用，不承担持久视图身份。
_Avoid_: 面板 ID、tab id

**PaneId**：终端视图中单个 pane 的运行期身份，归 application 层；与 **PanelId** 不同。
_Avoid_: pane、终端 pane

**ViewKey**：逻辑视图的稳定身份。普通文档视图由项目、**Document** 和视图类型等稳定领域标识组成；持久状态绑定 ViewKey，而非 **PanelId**。
_Avoid_: 视图 ID

**视图状态（ViewState）**：**ViewKey** 拥有的持久界面状态，例如阅读位置或显示参数。它不包含 Document 实时正文，也不包含搜索、菜单、焦点等瞬态。

**侧栏视图（Side View）**：活动栏对应的应用级视图，`SideViewId` 为封闭集合。关闭视图销毁实例；隐藏整个侧栏保留实例。
_Avoid_: 侧栏面板

**活动栏（Activity Bar）**：侧栏的常显入口列，固定设置按钮与各侧栏视图按钮并存；关闭侧栏内容区不隐藏活动栏。
_Avoid_: 工具栏

**侧栏槽位（Side View Slot）**：活动栏的上下两个入口与内容槽（`SideSlot`）；按钮所在槽必须等于其打开视图所在槽，每个槽至多一个打开视图。
_Avoid_: slot

**从活动栏移除（Remove from Activity Bar）**：移除入口并关闭对应侧栏视图实例；持久状态保留入口的最后槽位与顺序锚点，供恢复时插回。
_Avoid_: 隐藏、Hide

**恢复活动栏按钮（Restore Activity Bar Button）**：只恢复被移除的入口，不自动打开视图；恢复位置按锚点，锚点失效时落在描述符默认槽末位。
_Avoid_: 恢复视图、打开视图

**损坏侧栏状态（Damaged Side View State）**：无法按当前 DTO 完成字段级修复的持久侧栏记录。修复提交成功的记录不再提示；无法修复的记录保留原值，只在显式重置或项目清理时删除并写审计。

**Agent 历史视图（Agent History Side View）**：独立侧栏视图，展示按项目或路径分组的历史会话与路径未知节点；项目导航独立展示项目及其运行中 agent 页签。扫描数据由应用持有，视图只渲染快照与瞬态选中。
_Avoid_: 历史面板、Nav

**应用设置浮层（App Settings Overlay）**：无项目时承载全部应用级设置的视图。它与项目内 Settings 共享应用设置，不因项目激活自动关闭。
_Avoid_: 设置面板、项目设置

**关闭作用域（Close Scope）**：一次关闭请求冻结、守卫和销毁的对象边界。面板与项目关闭只处理各自对象；应用退出与更新移交还停止全局服务并提交正常退出状态。
_Avoid_: 关闭范围

**关闭意图（Close Intent）**：关闭收集阶段确定的对象身份、代次、内容决定与提交指纹。它是停止相关进程、删除恢复材料和销毁视图前必须提交的事实；关闭集合外的共享对象不随意图丢弃。
_Avoid_: 关闭计划、close plan

**CloseStage**：关闭事实的推进阶段：Collect、Save、CommitState、StopPty、Cleanup、StopServices、CommitCleanShutdown。运行期协调与启动自动推进共用同一顺序，不得自造阶段、跳级或从文件存在性推断完成。
_Avoid_: 关闭阶段号、close stage

**未完成关闭事实（Unfinished Close Fact）**：**关闭意图**登记后尚未到达 Completed 的持久事实。它可能等待重试或自动推进；普通快照保存与启动加载都不得静默删除或复活其目标项目。
_Avoid_: 失败关闭、未完成关闭

**关闭失败决定面（Close Failure Surface）**：应用关闭失败时提供强制退出选择的交互面；作用域关闭失败在此只可重试或稍后。它不取代各作用域自己的保存、停止与清理命令，也不取代设置页的未完成操作区。
_Avoid_: 失败弹窗、错误框

**未完成操作（Unfinished Operations）**：设置「应用」页末尾的常驻区域，展示当前运行期失败关闭事实、无法修复的侧栏状态与磁盘仍安装的已停用 CLI 集成；提供逐行重试和显式重置，列表为空时隐藏。
_Avoid_: 未完成区、错误区

**强制退出（Force Exit）**：在取得全部正文与 Hooks 决定后，先归档工作区并清理未完成关闭意图，再执行退出卸载、停止控制面与写线程；卸载失败不阻断，归档失败转紧急退出。
_Avoid_: 强杀、强制关闭

**紧急退出（Emergency Exit）**：**强制退出**归档失败后的显式兜底；不归档、不清理、不执行退出卸载，尽力停止运行资源后退出，保留数据库现场供下次启动处理。
_Avoid_: 强杀、崩溃退出

**恢复归档（Recovery Archive）**：强制退出、启动维护、项目恢复放弃或快照恢复放弃留下的工作区整库副本，只进入设置清理候选并由用户显式删除。
_Avoid_: 备份、恢复点

**项目分组（Project Group）**：**Agent 历史视图**中按项目归并的会话组；它不是项目，不授予项目能力，也不建立项目记录。
_Avoid_: 分组（单用）

**ProjectSnapshot（项目快照）**：在同一校验边界绑定项目注册表、终端记录与 Document 位置元数据的不可变一致事实；布局、记录与引用必须互相闭合。
_Avoid_: 工作区快照、布局快照

**启动维护期（Startup Maintenance）**：应用在创建写线程与 GPUI 窗口前执行启动对账、恢复材料处理与关闭事实推进的独占阶段；其完成是进入正常运行期的前提。
_Avoid_: 启动恢复、启动清理

## 文档与路径

**Document**：应用级文档聚合。同一文件只有一份实时文本、脏状态、撤销、冲突和外部修改状态，可跨项目被多个 Panel 引用；正文可为可编辑 Rope 或只读分页源。
_Avoid_: 文档文件、DocumentSession

**DocumentId**：**Document** 的稳定身份，独立于项目与路径；另存为或外部改名不改变该身份。
_Avoid_: 文档 ID、file id

**普通文档视图**：引用 **Document** 的可编辑或只读视图：Editor、Markdown、Paged、Recovery。Diff 工作区侧也引用 Document；只读快照和 GitShow 不建立第二份可编辑 Document。
_Avoid_: 文档面板、编辑视图

**脏状态（Dirty）**：**Document** 当前文本相对磁盘基线存在未保存修改。所有引用视图共享同一脏状态。
_Avoid_: 未保存、modified

**最后引用关闭**：只有关闭 **Document** 的最后一个引用视图时才触发内容保存／丢弃／取消；关闭其他引用只销毁 **Panel**。
_Avoid_: 关闭文档、文档关闭

**只读快照（Read-only Snapshot）**：冲突对照使用的不可变文本副本，不参与编辑、自动保存或普通 **Document** 去重。
_Avoid_: 快照、只读副本

**Document 崩溃快照**：异常恢复所用的未保存 **Document** 文本与元数据，按 **DocumentId** 对账；不同于只读快照和 GitShow 版本内容。
_Avoid_: 文档快照、DocumentSnapshot

**PathPolicy**：按具体操作判定路径能力的纯规则；覆盖读取、写入、终端 cwd、资源读取、Hooks、历史隔离与恢复，默认拒绝。能读不等于能写，能写不等于能作为终端 cwd；经链接访问目标内容时按链接条目的授权判定。
_Avoid_: 路径策略、权限检查

**词法路径（Lexical Path）**：按 Windows 词法规则归一的路径，用于项目唯一性、历史归属和展示。
_Avoid_: 原始路径

**规范路径（Canonical Path）**：解析符号链接、目录联接等重定向后的路径，用于身份与包含性判断；链接目标的内容授权来自链接条目所在根，不来自规范位置。
_Avoid_: 真实路径、物理路径

**文件身份（File Identity）**：文件系统支持时由卷与稳定文件标识确定的身份，用于合并硬链接等别名；不可用时退回规范路径并保留冲突检测。
_Avoid_: 文件 ID、inode

**能力并集（Capability Union）**：同一目标被多个根覆盖时，各有效根授予的操作能力取并集；只读根不会抹除另一根的写授权。
_Avoid_: 权限并集

**项目根（ProjectRoot）**：与项目关联的授权根，提供其范围内的读取、项目内写入、终端 cwd 和持久恢复能力。根路径变化不改变 **ProjectId**。
_Avoid_: 项目目录、workspace root

**仓库根（RepoRoot）**：项目所在 Git 仓库的实际根，只提供 Git 与相关文件读取，不单独授予写入或终端能力。
_Avoid_: 项目根、repo root

**AgentRoot**：内置或自定义 Agent 文件根，默认只读且禁止终端；写入和终端 cwd 分别显式开启。同一真实目录只允许一个 AgentRoot。
_Avoid_: Agent 目录、agent 根

**链接授权（Link Authorization）**：链接目标按其链接条目所在根的完整文件能力判定读写，与目标真实位置无关；Agent 根下的链接目标同样获得项目根文件能力，是只读 Agent 根的唯一例外。终端 cwd 不随链接扩张，链接条目本身的删除、重命名与复制仍受所在根能力约束。
_Avoid_: 符号链接权限、follow link

**会话级显式读取**：用户当次选择根外文件后获得的单文件只读能力，不扩展到相邻资源、目录或终端，也不跨重启。
_Avoid_: 临时授权、一次性授权

**另存为写授权**：当前 **Document** 对用户选定目标的运行期写入能力，不授予其他 Document 或目录能力，也不跨重启。
_Avoid_: 保存授权、另存为权限

**根重定位（Root Relocation）**：改变 **ProjectRoot** 与项目的关联，不移动文件、不重绑 **Document**、不改变既有 PTY cwd，也不把 Diff 或 GitShow 改绑到新仓库。
_Avoid_: 项目迁移、项目重命名

**数据根（AppPaths）**：应用启动时读取一次并保持不可变的配置根与本地根；配置根存设置与主题，本地根存数据库、日志、锁与恢复材料。
_Avoid_: 数据目录、配置目录

**仓库绑定（RepositoryBinding）**：**Diff** 与 **GitShow** 固定到某个 Git 仓库的事实，绑定后不随根重定位或 HEAD 移动改绑。
_Avoid_: 仓库关联

## 终端、CLI 与会话

**逻辑终端（TerminalRecord）**：可持久恢复的终端记录，包含稳定身份、编号、标题、cwd、Shell 与运行意图等元数据；任何时刻最多一个存活 PTY。显示编号不是身份。
_Avoid_: 终端记录、Terminal、tab

**TerminalId**：**逻辑终端**的稳定身份，独立于显示编号与标题。

**PTY**：**逻辑终端**当前运行的伪终端进程。元数据恢复与 PTY 创建分离，隐藏终端可懒启动，已退出终端不自动运行新 Shell。
_Avoid_: 终端、shell

**RunIntent**：**逻辑终端**关闭前是否仍有待恢复的启动意图；Launch 可在可见时启动、隐藏时懒启动，Exited 不自动启动新 Shell。
_Avoid_: 运行状态、launch intent

**终端回滚（Scrollback）**：终端可读取的历史行与当前画面，只存在运行期；回滚搜索只读，不写 PTY。
_Avoid_: 历史、滚动

**Shell 集成**：Shell 通过 OSC 133 标记提示符与命令边界的协议；**可信 Shell 输入行**与命令历史以此判定边界。
_Avoid_: shell integration、提示符集成

**可信 Shell 输入行**：应用能够可靠镜像、未受备用屏、TUI、历史召回或光标操作污染的命令输入行。补全与本地历史只使用该输入。
_Avoid_: 命令行、输入行

**补全呈现（CompletionStyleName）**：ghost 内联候选、弹窗候选或两者组合。接受候选只修改输入，不直接执行。
_Avoid_: 补全形态、CompletionStyle、补全样式

**命令历史**：从**可信 Shell 输入行**采集的本机有界命令学习数据，可停用和清空；不同于 Shell 或 CLI 自己维护的历史。
_Avoid_: 历史、shell history

**目录历史**：从**可信 Shell 输入行**采集的本机有界目录学习数据，与**命令历史**分别停用和清空。
_Avoid_: 路径历史、目录记录

**AI CLI**：以命令行运行的 AI 编码代理；`AgentKind` 表示其封闭的内置身份，不是套餐来源或自定义 Provider。
_Avoid_: 编码 CLI、agent CLI

**Agent 状态（AgentStatus）**：CLI 会话的工作、等待关注、完成、空闲或未知状态；无法权威判定时使用未知，不伪造完成或进度。
_Avoid_: 状态、AgentState

**活跃 Agent 关联（AgentResource）**：一个对外 Agent 身份与其可关联终端集合；有原生会话 ID 时按 `kind:native_session_id` 构造身份，否则按 `kind@terminal_id`。
_Avoid_: 活跃会话、活跃关联、运行中会话

**AgentSession**：CLI 会话的稳定身份及来源信息；宽松落盘、严格消费，恢复命令由 AgentCatalog 构造。
_Avoid_: 会话身份、native session

**历史会话**：CLI 自己产生的本地持久会话记录，可用于展示、恢复或分支；应用不借导航建立第二份长期正文库。
_Avoid_: 会话、AiSession

**未归属会话**：cwd 为空、相对或无法归一的会话，在历史视图中归入「路径未知」。仅未匹配打开项目但 cwd 可用的会话不属于未归属，而进入路径分组。目录暂时不可访问不自动改变归属。
_Avoid_: 无主会话

**路径分组（Path Group）**：未匹配打开项目的历史会话按词法路径形成的展示分组，分组键优先取会话 cwd 所在的仓库根，取不到时用 cwd。它不是**项目分组**，不授予项目能力，也不建立项目记录。
_Avoid_: 项目分组、分组

**路径未知（Unknown Path）**：未归属会话在历史视图中的固定末尾分组，表示 cwd 缺失或无法归一；目录暂时不可访问不进入该分组。
_Avoid_: 未归属会话、unknown

**历史删除隔离区**：已删除历史记录的受管保存区。每批撤销期限独立且跨重启持久化；撤销失败或异常对账的待处理材料不因到期自动删除。它不同于 Windows 回收站和 Document 快照。
_Avoid_: 回收站、隔离区

**Hooks 草稿**：设置视图中按「面板＋CLI＋层级」持有的未保存 Hooks 编辑，不属于应用设置单例，切换、关闭或根重定位前必须显式处理。
_Avoid_: 草稿、未保存设置

**认领组（Claimed Group）**：CLI 配置中由本应用安装、带可证明归属标识的 hooks 条目组；安装、自愈与卸载只处置认领组，用户自有条目保持不变。
_Avoid_: 托管组、marker 组

**共享 CLI 配置（Shared CLI Config）**：同时包含本应用托管条目与用户自有内容的 CLI 配置文件；安装器管理期间通用编辑器只读，停用对应集成后才允许通用编辑，重新启用时安装器按认领组重新合并并保留用户修改。
_Avoid_: CLI 配置、用户配置

**托管文件（Managed File）**：内容由本应用安装、带归属指纹或 marker 的文件，例如插件、扩展、statusLine 脚本与 marker；通用编辑与文件操作不得修改或删除，只有安装器与**退出卸载**可处置。
_Avoid_: 插件、扩展、marker 文件

**退出卸载（Exit Uninstall）**：正常或强制退出时移除本应用注入的 CLI hooks 与托管文件并还原被接管的用户配置；不改变集成启用设置，紧急退出不执行。
_Avoid_: 停用、卸载、退出清理

**集成停用（Disable Integration）**：设置页关闭某个 CLI 集成但保留其配置与记录；它不同于**退出卸载**，也不同于维护命令卸载。
_Avoid_: 卸载、停用集成

## Git 与对比

**Diff**：绑定仓库中的 HEAD 路径与工作区 **Document** 的对比视图；HEAD 可刷新，工作区侧不产生独立缓冲。
_Avoid_: 差异、diff 视图

**Diff 行标记**：Diff 单侧某一行相对另一侧的新增、删除或修改状态，用于行号槽与行背景；不表达暂存状态，也不是**编辑器行标**。
_Avoid_: 行标、gutter、Diff 标记

**行内差异（Inline Diff）**：修改行内相对另一侧的词级或字符级区间，用于行内背景高亮；不产生独立文档或可编辑缓冲。
_Avoid_: 行内 diff、词级差异

**编辑器行标（GutterMark）**：文档视图中按行显示的 Git 变更标记，点击可打开对应 Diff；与**Diff 行标记**不同。
_Avoid_: 行标、gutter

**GitShow**：创建时固定仓库、HEAD 提交版本和路径的只读版本视图；之后 HEAD 移动或根重定位不改变其内容来源。
_Avoid_: git show、版本视图

**Git 回滚**：Commit 中仅放弃未暂存工作区变化并从索引恢复的操作，不重置索引；不同于终端回滚、历史删除撤销和备份恢复点撤回。
_Avoid_: 回滚、reset、checkout

## 设置、外观与后台能力

**应用设置单例**：全部项目 Settings 与无项目浮层共享的一份非敏感应用配置及保存队列；关闭任一设置视图不取消全局待写。
_Avoid_: 全局设置、Settings

**统一命令目录**：命令上下文、默认键、用户绑定和冲突的唯一来源，覆盖工作区、文件树、终端搜索和补全动作。
_Avoid_: 快捷键表、command registry

**语义 token**：界面颜色的语义槽位，组件只引用 token，不硬编码颜色；与认证 token 无关。
_Avoid_: 颜色 token

**自定义暗色主题**：用户导入的完整暗色语义 token 与 ANSI 映射，可选择、重命名和删除；不做对比度校验或自动回退。
_Avoid_: 自定义主题、暗色主题

**界面缩放（UI Scale）**：应用级百分比缩放，作用于全部界面逻辑尺寸与字体；与操作系统 DPI、终端字号、编辑器字号和 Markdown 面板 zoom 相乘叠加，不替代其中任何一个。
_Avoid_: zoom、DPI、缩放

**有效字号（Effective Font Size）**：基准字号经**界面缩放**后的最终逻辑字号；终端字号、编辑器字号与 Markdown 面板 zoom 各自作为基准或叠加项。
_Avoid_: 实际字号、最终字号

**Markdown 面板 zoom**：单个 Markdown 阅读面板的局部缩放，按 **ViewKey** 持久化，与**界面缩放**相乘叠加。
_Avoid_: Markdown 缩放、zoom

**窗口几何（Window Geometry）**：窗口尺寸、位置、最大化和显示器上下文，按机器恢复；不随工作区跨机直接套用。
_Avoid_: 窗口布局、尺寸位置

**材质档（BlurMode）**：固定暗色窗口背景材质选项，不改变主题 token，也不提供浅色模式。
_Avoid_: 窗口材质、模糊模式

**套餐余量（Plan Balance）**：内置套餐来源提供的金额或时间窗用量快照，不是 CLI 会话用量，也不是模型管理能力。
_Avoid_: 余额、额度、用量

**套餐查询凭据（PlanBalanceCredentials）**：用户专门为余量查询提供的凭据，只用于对应内置来源；不得从 CLI 配置或环境变量读取替代，也不得回显或进入备份。
_Avoid_: 套餐 token、查询 token、套餐专用查询 token

**余量过期（Stale）**：按当前调度周期、计划执行时间和来源响应状态判定的数据时效；失败可保留旧值，但必须标出过期和最后成功时间。
_Avoid_: 过期

## Runtime、凭据与恢复

**Runtime v2**：仅在 loopback 提供 JSON Lines 控制面的本机自动化能力，复用工作区资源、**PathPolicy**、唯一保存链和关闭状态机；不保留 v1 兼容层。
_Avoid_: Runtime、控制面、v1

**Runtime token**：Runtime 客户端认证凭据，与端点元数据分离；不同于**套餐查询凭据**，也不进入普通端口状态或诊断。
_Avoid_: token、API key

**决定请求（Decision Required）**：Runtime 写操作需要用户决定但未提供策略时返回的结构化结果，不弹模态框，也不自动选择保存或丢弃。
_Avoid_: 非交互冲突、决定错误、decision_required

**单实例移交**：后续启动把聚焦、打开项目、打开文件或新建终端意图交给既有窗口，不创建第二窗口或隐式项目。
_Avoid_: handover、第二实例

**凭据域（Credential Domain）**：真实凭据的存储与使用边界。真实值只存 Windows 凭据管理器，经凭据门面进入唯一使用链路，不进入普通状态、日志、备份或诊断。
_Avoid_: 密钥库、token 存储

**审计通道（Audit）**：安全写与哈希对账事件的专用通道，只记录操作、路径、来源、结果和必要指纹，不记录凭据或文件内容。
_Avoid_: 日志、audit log

**加密备份**：口令保护的两类别本地备份，只含获准设置／主题与工作区／界面状态；凭据、终端输出、历史和恢复材料不因此入包。
_Avoid_: 备份、快照

**恢复点（Restore Point）**：备份恢复前创建的可撤回本地状态。撤回前比较指纹，后续用户修改不得被静默覆盖。
_Avoid_: 备份、恢复快照

## 含混说法

- “工作区”必须按语境明确为应用工作区、Project 或 ProjectLayout，不作为第四层领域实体。
- “会话”必须明确为逻辑终端、PTY、活跃 Agent 关联或历史会话，不混用身份和生命周期。
- “路径相同”必须明确是词法路径、规范路径还是文件身份相同。
- “关闭”与“隐藏”不得混用：关闭销毁运行实例，隐藏可以保留实例；侧栏另有“从活动栏移除”，它移除入口并关闭视图，区别于隐藏整个侧栏。
- “token”必须明确为语义 token、Runtime token 或套餐查询凭据，后两者都是凭据且不得互相替代。
- “快照”必须明确为 ProjectSnapshot、Document 崩溃快照或只读快照；套餐用量应称用量快照，不共用清理与恢复语义。
- “分组”必须明确为项目分组或路径分组；路径分组不是项目。
- “缩放”必须明确为界面缩放、终端字号、编辑器字号或 Markdown 面板 zoom。
- “卸载”必须明确为退出卸载、集成停用或维护命令卸载；停用集成不等于退出卸载。
- “Diff 标记”必须明确为 Diff 行标记、行内差异还是编辑器行标。
