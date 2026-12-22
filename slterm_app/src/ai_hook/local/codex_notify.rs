//! codex legacy notify 槽:安装、链式共存与可逆移除。
use std::path::PathBuf;

use super::{announce, env_dir, helper_command, home_subdir, parse_toml, write_atomic};
use crate::ai_hook::installation::{desired_codex_notify, stripped_codex_notify};

// ─── codex notify(config.toml)─────────────────────────────────────────

/// codex 家目录:`$CODEX_HOME`,否则 `~/.codex`。
pub(super) fn codex_config_dir() -> Option<PathBuf> {
    env_dir("CODEX_HOME").or_else(|| home_subdir(&[".codex"]))
}

pub(super) fn codex_config_path() -> Option<PathBuf> {
    Some(codex_config_dir()?.join("config.toml"))
}

/// 把 codex 的 `notify` 接到 slterm-hook。codex 只有一个 notify 槽位,可能
/// 已被占(如 OpenAI 自家 computer-use notifier)——占用的槽位是包装而
/// 非驱逐:slterm-hook 先转发进管道,再经 `--chain` 带同载荷调起原程序。
/// toml_edit 保文件格式与注释。幂等;helper 搬路径后在原处自愈。返回是否
/// 写了文件。
pub(super) fn ensure_codex_notify() -> std::io::Result<bool> {
    let Some(path) = codex_config_path() else {
        return Ok(false);
    };
    if !path.is_file() {
        return Ok(false);
    }
    let Some(_lock) = crate::atomic_file::try_lock(&path)? else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "Codex configuration is busy",
        ));
    };
    let raw = std::fs::read_to_string(&path)?;
    let Some(helper) = helper_command() else {
        return Err(std::io::Error::other("Codex hook helper unavailable"));
    };

    let mut doc = parse_toml(&raw)?;
    let current = notify_arguments(&doc);
    let Some(desired) = desired_codex_notify(&current, &helper) else {
        return Ok(false);
    };
    write_notify(&mut doc, &desired);
    super::write_toml_with_backup(&path, &doc)?;
    log::info!("ai_hook: codex notify wired in {}", path.display());
    announce();
    Ok(true)
}

pub(super) fn notify_arguments(doc: &toml_edit::DocumentMut) -> Vec<String> {
    doc.get("notify")
        .and_then(|value| value.as_array())
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn write_notify(doc: &mut toml_edit::DocumentMut, args: &[String]) {
    let mut array = toml_edit::Array::new();
    for arg in args {
        array.push(arg.as_str());
    }
    doc["notify"] = toml_edit::value(array);
}

/// `ensure_codex_notify` 的逆操作:被包装的原 notifier 从 `--chain` 尾
/// 恢复;notify 键是我们创建的则整键删除。
pub(super) fn remove_codex_notify() -> std::io::Result<bool> {
    let Some(path) = codex_config_path() else {
        return Ok(false);
    };
    if !path.is_file() {
        return Ok(false);
    }
    let Some(_lock) = crate::atomic_file::try_lock(&path)? else {
        return Err(std::io::Error::other("Codex configuration is busy"));
    };
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(_) => return Ok(false),
    };
    let mut doc = parse_toml(&raw)?;
    let current = notify_arguments(&doc);
    let Some(restored) = stripped_codex_notify(&current) else {
        return Ok(false);
    };
    if restored.is_empty() {
        doc.as_table_mut().remove("notify");
    } else {
        write_notify(&mut doc, &restored);
    }
    write_atomic(&path, &doc.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod codex_notify_tests {
    use super::desired_codex_notify;

    const HELPER: &str = "C:/Program Files/slTerminal/runtime/slterm-hook.exe";

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn our_stale_helper_path_heals_and_keeps_the_chain_tail() {
        let current = argv(&[
            "D:/old/slterm-hook.exe",
            "codex",
            "--chain",
            "C:/cua/cua.exe",
        ]);
        assert_eq!(
            desired_codex_notify(&current, HELPER),
            Some(argv(&[HELPER, "codex", "--chain", "C:/cua/cua.exe"]))
        );
    }

    // #38 的核心形态:codex-computer-use 重新注册时把我们的 chain JSON
    // 编码进 --previous-notify。我们不在最外层,但已在链中——再包一层
    // 就进入互相包装、反斜杠每轮翻倍的指数爆炸。

    #[test]
    fn an_unknown_wrapper_encoding_never_grows_another_hook_layer() {
        let current = argv(&["foreign.exe", "--notify", "encoded:slterm-hook.exe:payload"]);
        assert_eq!(desired_codex_notify(&current, HELPER), None);
    }

    // 兜底:即使标记检测失手(比如未来某个包装器改了我们的文件名),
    // 病态膨胀也会被字节预算拦住,config.toml 不会被写到 codex 起不来。
    #[test]
    fn an_oversized_result_is_refused() {
        let ballooned = "\\".repeat(64 * 1024);
        let current = argv(&["C:/cua/codex-computer-use.exe", &ballooned]);
        assert_eq!(desired_codex_notify(&current, HELPER), None);
    }
}
