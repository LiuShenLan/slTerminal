# slterm_workspace（core 层）

> 稳定 ID、`ViewKey`、`ViewState`、布局 DTO 与关闭恢复的纯状态机。

## 决策与红线

- **纯工作区边界**：只承载稳定 ID、`ViewKey`、`ViewState`、布局 DTO 与关闭恢复状态机。原因：工作区身份、布局与恢复语义须保持单一权威。边界：上述能力必须保持纯状态与纯转换。
- **ViewState 注册解码**：DTO 使用独立版本与封闭 `ViewKeyKind`；各所属视图按 `ViewKeyKind` 注册接收完整 `ViewKey` 的原始 JSON 精确解码器，并可登记最小修复器；框架不开放任意持久字段。原因：同一类型的不同稳定身份可有不同持久字段，且重复字段不能先经 map 合并而被掩盖。边界：未知类型、未注册 schema、版本不支持、信封损坏和状态非法分别报告；修复器只能移除未知字段、丢弃非法/重复分区与归一非法值，结果仍须通过同一解码器；版本超前与 Key 不匹配不得修复；ViewState 绑定完整 `ViewKey`，同类型不同身份不得交叉写入，作用域只由该键推导且不重复序列化，瞬态字段不得登记。
- **面板身份不持久化**：`PanelId` 由 application 注入的实例纪元与分配器单调序列组成；分配器不可复制，关闭不回收，耗尽禁止回绕。原因：存活实例不得与持久 `ViewKey` 混用。边界：不提供持久文本解析，布局与恢复材料只保存 `ViewKey`。
- **项目布局单点**：`ProjectLayout` 统一维护泛型树、非空组、组内顺序与激活项；拆分必须带落点内容，原组与新组均保留 120×80 逻辑像素，空组立即移除，禁止跨项目或重复 `ViewKey`。原因：布局身份与几何必须只有一个权威，恢复不得产生孤儿组或重复视图。边界：几何操作接收根 viewport，在候选树完成空组塌缩后校验最终叶子尺寸，轴向切割只经 `slterm_split`；规范 DTO 只保存 `groups + tree`、稳定 ID、比例、视图与激活关系，树和组记录必须一一对应，不保存 `PanelId`、焦点或运行实体。
- **项目聚合单点**：`ProjectRegistry` 按导航顺序持有稳定 `ProjectId`、`CanonicalPath`、显示名、独立 `ProjectLayout`、根状态与单调终端编号；根路径不是身份，重复根只激活既有项，存在项目时恰好一个活跃项。原因：项目关联、导航与活跃关系不得在各视图分裂维护。边界：新增不自动创建面板；重命名去除首尾空白、拒绝空白与超过 80 字符的名称，显示名忽略大小写唯一，重名返回 `DuplicateDisplayName`；添加项目时同名自动追加消歧后缀，默认目录名及其消歧后缀不受该输入上限约束；排序不改活跃项；移除活跃项依次选择下一个、上一个；重定位只替换根关联并恢复就绪，冲突与失败不得部分改态；终端编号只递增且耗尽不回绕。持久恢复必须精确校验名称忽略大小写唯一、布局项目归属、项目身份、根与跨项目面板组身份唯一性及活跃关系，不得按重命名输入上限拒读合法默认名；布局经可变入口修改后须重新执行聚合校验。真实路径查重、Hooks 草稿与状态提交守卫由 application 在调用前完成，core 不执行 I/O。
- **项目一致快照**：`ProjectSnapshot` 在同一校验边界绑定 `ProjectRegistry`、`TerminalRecord` 与 Document 位置元数据；布局中的每个 Terminal `ViewKey` 必须对应同项目记录，Editor／Markdown／Diff `ViewKey` 必须对应 Document 记录，记录均不得脱离布局，项目内终端编号唯一且小于 `next_terminal_number`。新增、拆分、Document 打开、关闭、项目移除、激活与 RunIntent 更新的组合命令在克隆候选上完成布局与记录变更，拒绝损坏输入，完整校验成功后才返回候选，任何失败均保持原快照。Document 首开按 LanguageRegistry 的 Markdown 映射选择 Markdown 视图，其余使用 Editor；同项目既有 Editor／Markdown 优先按完整 ViewKey 复用，Diff／GitShow 不参与普通视图去重。同一 Document 可被多个项目引用；普通打开不得借同一 `DocumentId` 改绑位置，外部改名与另存为只经 `with_relocated_document` 候选重绑位置元数据且保持全部 `ViewKey` 不变；项目移除只清理失去全部引用的 Document。混合视图批量关闭必须经同一 `without_views` 候选一次移除全部目标，终端关闭复用该转换，由布局统一塌缩空组且只清理失去全部引用的 Document，禁止应用层逐条提交。启动恢复专用 `recover` 按持久树与组内顺序移除缺失或错项目的终端视图及缺失 Document 的视图，再移除失去布局引用的记录；身份重复、编号冲突及其他结构损坏仍拒绝。原因：布局与恢复元数据必须作为一份一致事实存取，不能出现第二写通道或跨结构半提交。边界：终端记录只含稳定身份、项目归属、编号、cwd、Shell、自定义标题、AgentSession 与运行意图，不含 PTY、输出或回滚；AgentSession 只保存宽松来源字符串、可选会话身份与原生文件位置，恢复命令由 AgentCatalog 严格构造。Document 记录只含稳定身份、规范位置与文件身份，不含正文；新增与拆分的 cwd 缺省取项目根，显式 cwd 必须按路径组件位于该项目根内，越界在候选阶段拒绝；`cwd_root_grant` 是调用方经 PathPolicy 校验后的显式项目外 cwd 根例外（Agent 文件树终端能力），未提供时不存在第二套越权通道；自定义标题拒绝空白与超过 128 个 Unicode 字符，清除使用 `None`；`Launch` 在可见时启动、隐藏时懒启动，`Exited` 不自动启动新 Shell。
- **Document 关闭收集**：`CloseTarget` 以 Terminal／Document 强类型身份进入同一 `CloseIntent`，禁止以 UUID 字符串混装。`collect_document_close` 从 ProjectSnapshot 计算全部 Editor／Markdown／Diff 引用并按 Document 去重；只有关闭最后引用且 Document 脏时才要求 Save／Discard，集合外引用禁止 Discard，干净或非最后引用均为 NotRequired。原因：内容守卫必须属于统一关闭主干，不能在视图层复制引用计数或绕过共享保存阶段。内容代次失配只允许经 `recollect` 以新 attempt 返回 Collect，并由调用方提交完整新意图；其他失败仍按原阶段 retry，禁止借 recollect 绕过破坏动作。边界：收集只产生纯关闭对象；实际保存、快照提交与 Panel 销毁仍由 application 按 CloseStage 执行。
- **关闭阶段是持久事实的唯一词汇**：`CloseStage` 的顺序是运行期协调器与启动自动推进共用的同一状态机；持久 `commit_status` 只表达已推进阶段，启动只能按既有阶段分类为提交前丢弃、可安全推进或待处理，不得自造阶段、跳级或从来源文件存在性推断完成。原因：重启后收敛必须与运行期推进同序，否则会把半完成清理当成已完成。边界：工作区 crate 不做 I/O；待处理与结果未知的关闭事实由 application 保留并只允许显式重试，自动推进只处理目标事实仍存在且无需用户数据决定的阶段。
- **ViewKey 规范 DTO**：使用独立版本、BTreeMap 键序和精确字段集；文件身份的 `u128` 部分使用规范十进制字符串，非 Unicode 路径拒绝编码。原因：逐字节重放与跨机恢复不能依赖 map 遍历、JSON 数值精度或有损路径转换。边界：未知 `kind` 与结构／领域损坏分别报错；恢复时重新校验全部领域值，`PanelId` 不进入 DTO。
- **固定 Diff 绑定 DTO**：与 ViewKey 各自独立版本；仓库路径与身份只经同一 crate 内编解码转换。原因：两种持久对象可独立演进，且不得产生第二份仓库身份事实。边界：固定旧路径与仓库绑定共同恢复，未知类型、版本与结构损坏分别报告。

## 验收与测试

- 定向测试：`cargo test -p slterm_workspace --test lib_tests <filter> -- --test-threads=1`；禁止 `--lib` 或裸 filter 直打默认 lib target。
