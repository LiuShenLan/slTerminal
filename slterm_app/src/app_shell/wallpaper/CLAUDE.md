# 窗口视效 / 壁纸

> 窗口材质、透明度与壁纸的背景合成；平台调用只消费纯函数计划。

## 决策与红线

- **双通道互斥**：Mica/MicaAlt 走 DWM `DWMWA_SYSTEMBACKDROP_TYPE`（22621+），Aero/Acrylic 走 `SetWindowCompositionAttribute`；1809（17763）+ 的 Mica 回退 `Blurred` AccentPolicy，更老系统纯透明。每档都把另一通道写回中性值——双通道同开时 DWM 行为未定义，Acrylic 可能被 backdrop 吞没。原因：材质通道必须单点裁决。边界：gate/动作计划是纯函数 `background_appearance_for`/`material_plan`，真实 Win32 调用只消费计划。
- **`None` 也保留透明交换链**：GPUI Windows 渲染器按背景外观选清屏 alpha，`Opaque` 固定 alpha=1，会盖死窗口透明度；透明交换链 + WCA 全零 = 无材质。原因：`None` 档仍需窗口透明度。边界：透明交换链只用于 `None`，其他档位不叠加。
- **透明度纪律**：`opacity` 只乘壳底色 token（background/sidebar/title_bar 及分隔线）；终端默认格透明，由同一壳底色层透出（当前无独立终端卡底色，避免同区域二次 alpha），文字前景恒不透明。重算前把基线 alpha 归一到 1，滑块拖动/异步壁纸就绪可高频重复调用而不层层相乘。
- **壁纸有界加载**：文件 64 MiB、解码 128 MiB、纹理 8 MiB、长边 2048（预览 512 边）为契约值；单 job 串行，UI 线程零文件 I/O。代际失配（`generation != version`）整帧丢弃，不做协作式中断；文件戳（mtime+字节）不变即复用纹理。解码失败保留旧纹理/空壁纸并投递应用内 typed 警告，不静默。
- **设置页预览**：外观页经同一有界解码管线产出缩略图，按运行值路径推进代次；加载中显示占位，失败显示封闭文案，清除写空路径归一无壁纸。预览不形成第二份持久配置。
- **图层语义**：壁纸在底色之上、单元格之下；`cover_chrome` 决定整窗层（`window_layer`）或终端内容区卡层（`card_layer`），两层互斥绘制。`background_image_opacity` 独立于窗口 opacity。
- **静默约束**：`refresh` 只改背景外观、启动后台解码，任何路径不得 show/activate/聚焦窗口；首窗形态由开窗链独占（门禁用例 `visual_effects_never_show_or_activate_windows`）。

## 验收与测试

- 命令见 `.claude/docs/operations/commands.md`。
- 必测面：`background_appearance_gate_matrix_follows_windows_builds`、`material_plan_keeps_the_two_native_channels_mutually_exclusive`、壁纸有界加载与代际失配丢弃、`shell_opacity_only_dims_surfaces_and_is_idempotent`、`visual_effects_never_show_or_activate_windows`。
- 真实 DWM 合成与材质观感由构建产物人工验收；边界见 `.claude/docs/testing/exemptions.md`。

## 操作

- 修改材质档位：先改纯函数 gate/计划，再改平台调用；补 gate 矩阵用例。
- 修改壁纸上限：属契约数值变更，须评审并补有界加载用例。
- 透明度只乘表面 token；禁止对文字前景乘 alpha。
