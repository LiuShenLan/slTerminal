//! 生产终端启动入口测试：持久化路径重建必须保留受管集成参数。

use std::str::FromStr;

use slterm_path::CanonicalPath;
use slterm_workspace::{ProjectId, RunIntent, TerminalId, TerminalMetadata, TerminalRecord};

use super::{TerminalLaunch, local_launch};

fn record_with_shell(dir: &std::path::Path, shell_name: &str) -> TerminalRecord {
    let cwd = CanonicalPath::new(dir.to_path_buf()).expect("临时目录应可规范化");
    let shell_path = dir.join(shell_name);
    std::fs::write(&shell_path, b"").expect("写假 shell 失败");
    let shell = CanonicalPath::new(shell_path).expect("假 shell 应可规范化");
    TerminalRecord::new(
        TerminalId::from_str("00000000-0000-7000-8000-000000000001").unwrap(),
        ProjectId::from_str("00000000-0000-7000-8000-000000000002").unwrap(),
        1,
        cwd,
        shell,
        TerminalMetadata::new(None, None),
        RunIntent::Launch,
    )
    .expect("终端记录应合法")
}

fn launched_shell(record: &TerminalRecord) -> slterm_terminal::tty::Shell {
    match local_launch(record).expect("本地启动应成功") {
        TerminalLaunch::Local {
            shell: Some(shell), ..
        } => shell,
        _ => panic!("期望带 shell 的本地启动"),
    }
}

#[test]
fn local_launch_carries_integration_arguments_for_pwsh() {
    let dir = tempfile::tempdir().unwrap();
    let record = record_with_shell(dir.path(), "pwsh.exe");
    let shell = launched_shell(&record);
    assert!(
        shell.args().iter().any(|arg| arg == "-EncodedCommand"),
        "生产启动必须携带 PowerShell 集成参数，实际: {:?}",
        shell.args()
    );
}

#[test]
fn local_launch_cmd_has_no_integration_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let record = record_with_shell(dir.path(), "cmd.exe");
    let shell = launched_shell(&record);
    assert!(
        shell.args().is_empty(),
        "cmd 不得携带集成参数，实际: {:?}",
        shell.args()
    );
}
