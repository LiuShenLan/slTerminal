# slterm_path（core 层）

> 纯 `AppPaths`、路径与授权规则核心，不读取环境或执行 I/O。

## 决策与红线

- **纯路径边界**：只承载 `AppPaths`、路径与授权规则。原因：路径与授权语义须可脱离系统环境独立验证。边界：不得读取环境变量或执行 I/O。
- **词法路径比较单点**：组件级比较忽略分隔符方向与末尾分隔符，Windows 忽略 ASCII 大小写；`lexical_covers` 用于覆盖预检与归属判定，`lexical_key` 用于缓存与持久身份。原因：字符串前缀或大小写敏感比较会让同一目录分裂成多个身份。边界：键只用于比较，不还原为真实路径；含父目录跳转的目标在覆盖判定中整体拒绝。

## 验收与测试

- 定向测试：`cargo test -p slterm_path --test lib_tests <filter> -- --test-threads=1`；禁止 `--lib` 或裸 filter 直打默认 lib target。
