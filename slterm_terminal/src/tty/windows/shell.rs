//! Shell 探测链与 PowerShell 集成注入（旧栈 `pty/shell.rs` 语义资产并入）。
//!
//! 探测策略：`pwsh.exe` → `powershell.exe` → `cmd.exe` 真实创建与 500ms 存活回退。
//! PowerShell 经 `-EncodedCommand`（UTF-16LE Base64）内联集成脚本，消除
//! `%APPDATA%` 文件写入——避免 AMSI/ASR 误杀。禁止 `-NoProfile`：
//! 用户 profile 必须先于集成脚本原生加载，否则 conda init 等 profile 钩子
//! 失效（conda activate 报错或静默空转）。
//!
//! 白名单深检：仅放行 `pwsh.exe`/`powershell.exe`/`cmd.exe`；
//! 含路径分隔符的输入只信任 PATH 解析出的真实路径——canonicalize 双失败时
//! 以 Win32 句柄级文件身份（volume serial + file index）比对，任一侧证据
//! 缺失即拒绝，字符串永不构成放行依据。
//!
//! 白名单的边界：只管「交互 shell 选择」（settings/默认探测）。`-e` 显式
//! 命令走 `resolve_explicit_command` 通道（不卡三家名单，论证见该函数与
//! `Options::explicit_command`）。裸名解析统一走 `which_full_path` 的
//! PATHEXT 补全（dir-major，与 cmd 口径一致）。

use std::io::Error;
use std::os::windows::{ffi::OsStrExt, process::CommandExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetFileInformationByHandle, OPEN_EXISTING,
};

use crate::tty::Shell;

/// 允许的 shell 白名单（仅文件名，不区分大小写）。
const ALLOWED_SHELLS: &[&str] = &["pwsh.exe", "powershell.exe", "cmd.exe"];

/// Shell 种类（白名单三值 + `Other` 兜底）。
///
/// 供壳按种类分派启动等待策略：pwsh/powershell 有 shell integration
/// （OSC 133;A 提示符信号），cmd/Other 无 → 固定延迟兜底。`Other` 经
/// 白名单拒绝，运行中不可达——无 integration 假设是闸门的安全侧。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Pwsh,
    PowerShell,
    Cmd,
    Other,
}

/// 从 shell 程序路径推导种类（纯函数，文件名不区分大小写）。
pub fn shell_kind_of(program: &str) -> ShellKind {
    let filename = Path::new(program)
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or(program)
        .to_ascii_lowercase();
    match filename.as_str() {
        "pwsh.exe" => ShellKind::Pwsh,
        "powershell.exe" => ShellKind::PowerShell,
        "cmd.exe" => ShellKind::Cmd,
        _ => ShellKind::Other,
    }
}

/// 真实创建候选并观察稳定窗；无论通过与否都不留下子进程。
fn probe_process(program: &str, args: &[&str], stable_window: Duration) -> Result<bool, Error> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // GUI 启动探测不得闪现控制台窗口。
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .spawn()?;
    let deadline = Instant::now() + stable_window;
    loop {
        if child.try_wait()?.is_some() {
            return Ok(false);
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(10)));
    }
    // 截止时间附近退出同样算失败，不能凭上一次轮询放行。
    if child.try_wait()?.is_some() {
        return Ok(false);
    }
    if let Err(error) = child.kill() {
        if child.try_wait()?.is_some() {
            return Ok(false);
        }
        return Err(error);
    }
    child.wait()?;
    Ok(true)
}

fn probe_shell_program(program: &str) -> Result<bool, Error> {
    let args: &[&str] = match shell_kind_of(program) {
        ShellKind::Pwsh | ShellKind::PowerShell => &["-NoLogo", "-NoProfile", "-NonInteractive"],
        ShellKind::Cmd => &["/d", "/q", "/k"],
        ShellKind::Other => return Ok(false),
    };
    probe_process(program, args, Duration::from_millis(500))
}

fn resolve_default_shell_with(
    mut find: impl FnMut(&str) -> Option<String>,
    mut probe: impl FnMut(&str) -> bool,
) -> Result<Shell, Error> {
    for name in ["pwsh.exe", "powershell.exe"] {
        if let Some(path) = find(name)
            && probe(&path)
        {
            return Ok(build_pwsh_command(&path));
        }
    }
    let cmd = find("cmd.exe")
        .or_else(|| system32_exe_path("cmd.exe"))
        .unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".to_owned());
    if probe(&cmd) {
        return Ok(Shell::new(cmd, Vec::new()));
    }
    Err(Error::other("默认 Shell 均未能通过 500 毫秒存活探测"))
}

/// 由已通过白名单校验的 Shell 程序路径构造受管启动命令。
///
/// 与 [`resolve_shell`] 共用同一集成注入规则；用于生产新建/恢复终端只
/// 持有持久化路径、需要重建 program+args 的场景。白名单校验由调用方依据
/// 持久化事实保证，本函数不执行路径探测或 I/O。
pub fn shell_from_program(program: &str) -> Shell {
    match shell_kind_of(program) {
        ShellKind::Pwsh | ShellKind::PowerShell => build_pwsh_command(program),
        _ => Shell::new(program.to_owned(), Vec::new()),
    }
}

/// 解析 shell 程序：`Some` 走白名单校验后原样采用；`None` 按真实存活探测链回退。
///
/// 返回的 `Shell.program` 恒为完整路径（短名经 `which_full_path` 解析），
/// 保证 `CreateProcessW` 命令行定位可执行文件不依赖调用方 cwd。
/// 显式 pwsh/powershell 与默认链一致携带受管集成参数：生产终端与恢复
/// 都经本入口重建 Shell，不能因来源不同丢失 OSC 133/7 集成。
pub fn resolve_shell(user_shell: Option<&str>) -> Result<Shell, Error> {
    let shell = if let Some(shell) = user_shell {
        let program = if shell.contains('\\') || shell.contains('/') {
            shell.to_owned()
        } else {
            which_full_path(shell).unwrap_or_else(|| shell.to_owned())
        };
        shell_from_program(&program)
    } else {
        resolve_default_shell_with(which_full_path, |program| {
            match probe_shell_program(program) {
                Ok(stable) => stable,
                Err(error) => {
                    log::warn!("默认 Shell 探测失败: {error}");
                    false
                }
            }
        })?
    };

    validate_shell_allowlist(shell.program())?;
    Ok(shell)
}

/// Shell 白名单校验——仅允许 `pwsh.exe` / `powershell.exe` / `cmd.exe`。
///
/// - 纯文件名输入：命中白名单即放行。
/// - 含路径分隔符的输入——canonicalize 用户路径，与
///   `which_full_path(文件名)` 解析结果比对，一致才放行，杜绝
///   `C:\project\cmd.exe` 式绕过。文件名不在白名单时：经 PATH 解析出完整
///   路径后再比较文件名。
/// - 系统目录兜底：PATH 解析失败时 `%SystemRoot%\System32\<文件名>`（系统
///   目录，二进制可信）经身份比对一致同样放行——resolve_shell 的 cmd 回退
///   即使用该路径，校验须与之自洽，否则合法回退被确定性拒绝。
pub(crate) fn validate_shell_allowlist(program: &str) -> Result<(), Error> {
    let filename = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program);

    let filename_lower = filename.to_lowercase();
    let in_allowlist = ALLOWED_SHELLS.iter().any(|a| filename_lower == *a);

    if !in_allowlist {
        // PATHEXT 补全通道:裸名无扩展名("pwsh")经 which 补全命中白名单
        // 文件名("pwsh.exe")视为白名单命中;补全出的文件本名仍不在白名单
        // 才拒绝。
        match which_full_path(filename) {
            Some(resolved) => {
                let resolved_name = Path::new(&resolved)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&resolved);
                if ALLOWED_SHELLS
                    .iter()
                    .any(|a| resolved_name.to_lowercase() == *a)
                {
                    return Ok(());
                }
                return Err(Error::other(format!(
                    "不允许的 shell 程序: {program}。仅支持 pwsh.exe, powershell.exe, cmd.exe"
                )));
            }
            None => {
                // 消息区分:裸名解析失败 = PATH 里根本没有;含路径分隔符的
                // 输入 = 路径伪造面,报白名单拒绝(威胁语义)。
                if !(program.contains('\\') || program.contains('/')) {
                    return Err(Error::new(
                        std::io::ErrorKind::NotFound,
                        format!("PATH 中找不到 shell 程序: {filename}"),
                    ));
                }
                return Err(Error::other(format!(
                    "不允许的 shell 程序: {program}。仅支持 pwsh.exe, powershell.exe, cmd.exe"
                )));
            }
        }
    }

    if !(program.contains('\\') || program.contains('/')) {
        return Ok(());
    }

    // 含路径分隔符——只信任 PATH 解析出的真实路径；PATH 解析失败
    // 回退系统目录比对。
    let resolved = match which_full_path(filename) {
        Some(path) => path,
        None => match system32_exe_path(filename) {
            Some(path) => path,
            None => {
                return Err(Error::other(format!(
                    "不允许的 shell 程序: {program}。仅支持 PATH 解析出的 pwsh.exe, powershell.exe, cmd.exe"
                )));
            }
        },
    };
    if !paths_match(program, &resolved) {
        return Err(Error::other(format!(
            "不允许的 shell 程序: {program}。仅支持 PATH 解析出的 pwsh.exe, powershell.exe, cmd.exe"
        )));
    }

    Ok(())
}

/// Win32 句柄级文件身份（替代字符串回退比对）。
///
/// 身份 = (volume serial number, file index)——同一卷上唯一标识一个文件。
/// 普通打开（不带 `FILE_FLAG_OPEN_REPARSE_POINT`）跟随 symlink 等 reparse
/// point 到真实目标，取得目标文件身份。注意：应用执行别名（APPEXECLINK）
/// 无法被普通 `CreateFileW` 打开——实测 os error 1920
/// （`ERROR_CANT_ACCESS_FILE`）——本函数对 alias 恒 `None`；alias 的身份
/// 证据经 `reparse_entry_identity` 补充路径获取。任一侧打开/查询失败 →
/// `None`：句柄级证据缺失即整体拒绝，绝不降级字符串比对。
fn file_identity(path: &str) -> Option<(u32, u64)> {
    query_identity(path, FILE_GENERIC_READ, FILE_ATTRIBUTE_NORMAL)
}

/// Win32 reparse 点文件条目身份（AEL alias 场景的补充证据路径）。
///
/// alias 文件条目本身可经 `FILE_FLAG_OPEN_REPARSE_POINT` +
/// `FILE_READ_ATTRIBUTES` 打开——条目身份 = (volume serial, file index)，
/// 两侧指向同一 alias 条目时必然相等，构成不依赖字符串的句柄级证据
/// （真实路径两侧相同 ⇔ 条目身份相同，大小写/格式差异被身份口径吸收）。
fn reparse_entry_identity(path: &str) -> Option<(u32, u64)> {
    query_identity(
        path,
        FILE_READ_ATTRIBUTES,
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
    )
}

/// 以给定访问权/标志打开文件并查询句柄级身份（`file_identity` 与
/// `reparse_entry_identity` 的共用底件）。
fn query_identity(
    path: &str,
    access: u32,
    flags: windows_sys::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
) -> Option<(u32, u64)> {
    let wide: Vec<u16> = std::ffi::OsStr::new(path)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let queried = GetFileInformationByHandle(handle, &mut info);
        let _ = CloseHandle(handle);
        if queried == 0 {
            return None;
        }
    }
    let index = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
    Some((info.dwVolumeSerialNumber, index))
}

/// 比较 program 与 PATH 解析结果是否指向同一可执行文件（判定核心）。
///
/// 1) canonicalize 双成功 → 精确比较（拉平 8.3 短名/`..`/symlink 差异）；
/// 2) 双侧均失败（应用执行别名/特殊 ACL——CreateProcess 可运行但普通文件
///    API 打开失败，os error 1920 场景）→ Win32 句柄级文件身份比对
///    （volume serial + file index；真实文件取普通句柄身份，alias 类
///    reparse 条目取条目身份——两侧证据齐且相等才放行，任一侧证据缺失
///    即拒绝，不降级字符串）；
/// 3) 单侧失败即拒绝（收窄保留为纵深一层）。
fn paths_match(program: &str, resolved: &str) -> bool {
    match (
        std::fs::canonicalize(program),
        std::fs::canonicalize(resolved),
    ) {
        (Ok(cp), Ok(cr)) => cp
            .to_string_lossy()
            .eq_ignore_ascii_case(&cr.to_string_lossy()),
        (Err(_), Err(_)) => fallback_identity_match(program, resolved),
        _ => false,
    }
}

/// 双侧 canonicalize 失败的回退比对：每侧证据 = 普通句柄身份优先（真实
/// 文件/硬链接），普通打开失败（AEL alias 类条目）补 reparse 条目身份；
/// 两侧证据齐且相等才放行——合法 alias 用例两侧同一条目身份必然相等；
/// 同名不同条目身份不等、不存在路径两侧证据皆缺，一律拒绝。
fn fallback_identity_match(program: &str, resolved: &str) -> bool {
    let identity = |p: &str| file_identity(p).or_else(|| reparse_entry_identity(p));
    match (identity(program), identity(resolved)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// 为 PowerShell 构建带集成脚本的启动参数。
///
/// `-NoLogo -NoExit -EncodedCommand <base64(UTF-16LE script)>`；脚本经
/// `include_str!` 嵌入，不写磁盘。禁止 `-NoProfile`：用户 profile
/// 必须先于集成脚本原生加载。
fn build_pwsh_command(pwsh_path: &str) -> Shell {
    Shell::new(
        pwsh_path.to_owned(),
        vec![
            "-NoLogo".to_owned(),
            "-NoExit".to_owned(),
            "-EncodedCommand".to_owned(),
            encode_utf16le_base64(shell_integration_script()),
        ],
    )
}

/// 将字符串编码为 UTF-16LE 后 Base64（PowerShell `-EncodedCommand` 要求
/// UTF-16LE 无 BOM + 标准 Base64）。
fn encode_utf16le_base64(script: &str) -> String {
    let bytes: Vec<u8> = script
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .collect();
    base64::engine::general_purpose::STANDARD.encode(&bytes)
}

/// 在 PATH 中查找可执行文件，返回第一个匹配目录的完整路径。
///
/// 名字已含扩展名（`pwsh.exe`）时精确匹配；裸名（`node`）按 PATHEXT 顺序
/// 补全（SearchPathW/cmd 口径：逐目录 × 逐扩展名，靠前目录赢靠后目录，
/// 同目录内 PATHEXT 序决定）。PATHEXT 缺失时取 Windows 默认四件。
fn which_full_path(name: &str) -> Option<String> {
    let path_var = std::env::var("PATH").ok()?;
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&path_var).collect();

    // 已含扩展名不补 PATHEXT(Win32 语义:带扩展名的名字按原样解析)。
    let has_extension = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.contains('.'));
    if has_extension {
        return dirs
            .iter()
            .map(|dir| dir.join(name))
            .find(|full| full.exists())
            .map(|p| p.to_string_lossy().into_owned());
    }

    for dir in &dirs {
        for ext in &pathext_extensions() {
            let full = dir.join(format!("{name}{ext}"));
            if full.exists() {
                return Some(full.to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// PATHEXT 扩展名表(大写原样,逐目录拼接由文件系统大小写不敏感兜底)。
/// 环境变量缺失/全空时回退 Windows 默认四件(与 cmd 的缺省口径一致)。
fn pathext_extensions() -> Vec<String> {
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_default()
        .split(';')
        .filter(|e| !e.is_empty())
        .map(|e| {
            if e.starts_with('.') {
                e.to_owned()
            } else {
                format!(".{e}")
            }
        })
        .collect();
    if exts.is_empty() {
        vec![".COM".into(), ".EXE".into(), ".BAT".into(), ".CMD".into()]
    } else {
        exts
    }
}

/// 显式命令通道(`-e` CLI 直给)的命令解析:不卡三家白名单。
///
/// 白名单防的是「配置注入偷换 shell」——settings 文件等信任边界
/// 外的数据;`-e` 显式命令是用户本人在命令行当场指定的程序,能写 CLI
/// 参数的攻击者已具任意执行能力,白名单在此不构成防御。本通道职责收窄为
/// 存在性校验 + 裸名 PATH 完整路径化(含 PATHEXT 补全),让「找不到」
/// 给出确定消息,而非 CreateProcessW 的裸 os error。
pub fn resolve_explicit_command(program: &str) -> Result<String, Error> {
    if program.contains('\\') || program.contains('/') {
        // 用户给了路径:原样采用(CreateProcessW 语义),只做存在性校验。
        if Path::new(program).exists() {
            Ok(program.to_owned())
        } else {
            Err(Error::new(
                std::io::ErrorKind::NotFound,
                format!("命令不存在: {program}"),
            ))
        }
    } else {
        which_full_path(program).ok_or_else(|| {
            Error::new(
                std::io::ErrorKind::NotFound,
                format!("PATH 中找不到命令: {program}"),
            )
        })
    }
}

/// 系统目录（%SystemRoot%\System32）下可执行文件的路径。
///
/// resolve_shell 的 cmd 回退与 validate_shell_allowlist 的系统目录兜底共用，
/// 保证两侧路径一致（Windows 可安装在非 C: 盘，优先环境变量解析，缺失时
/// 才硬编码 C:\Windows 兜底）。文件不存在返回 None。
fn system32_exe_path(name: &str) -> Option<String> {
    let root = std::env::var("SystemRoot")
        .or_else(|_| std::env::var("WINDIR"))
        .unwrap_or_else(|_| r"C:\Windows".to_owned());
    let path = Path::new(&root).join("System32").join(name);
    if path.exists() {
        Some(path.to_string_lossy().into_owned())
    } else {
        None
    }
}

/// Shell 集成脚本（`include_str!` 嵌入，分发的 exe 不依赖外部脚本路径）。
fn shell_integration_script() -> &'static str {
    include_str!("shell-integration.ps1")
}

#[cfg(test)]
mod shell_tests {
    use super::*;

    // ─── PATH 可控测试辅助 ───
    //
    // 用例组通过整体替换 PATH 环境变量驱动回退顺序与解析行为。环境变量全局
    // 可变，依赖单元层全量 `--test-threads=1` 门禁（串行执行无污染）。

    #[test]
    fn all_default_shell_probe_failures_return_error() {
        let error =
            resolve_default_shell_with(|name| Some(format!(r"C:\shells\{name}")), |_| false)
                .expect_err("全部候选探测失败必须报错");
        assert!(error.to_string().contains("500"));
    }

    // ─── encode_utf16le_base64（载体编码）───

    #[test]
    fn encode_utf16le_base64_roundtrip() {
        let original = "Write-Host 'hello'";
        let encoded = encode_utf16le_base64(original);
        let decoded_bytes = base64::engine::general_purpose::STANDARD
            .decode(&encoded)
            .expect("base64 解码失败");
        let u16s: Vec<u16> = decoded_bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let decoded = String::from_utf16(&u16s).expect("UTF-16 解码失败");
        assert_eq!(decoded, original);
    }

    // ─── validate_shell_allowlist 正反族───

    #[test]
    fn allowlist_rejects_unknown_shell() {
        let result = validate_shell_allowlist("evil.exe");
        assert!(result.is_err(), "evil.exe 不在白名单中，应拒绝");
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("evil.exe"), "错误消息应包含被拒绝的程序名");
    }

    // ─── paths_match / file_identity 句柄级身份族───

    #[test]
    fn paths_match_single_side_failure_rejected() {
        // 单侧 canonicalize 失败即拒绝（字符串比对无法证明文件身份）。
        let real = which_full_path("cmd.exe")
            .or_else(|| system32_exe_path("cmd.exe"))
            .expect("测试机应存在 cmd.exe");
        let nonexistent = r"C:\__slterm_no_such_dir__\cmd.exe";
        assert!(
            !std::path::Path::new(nonexistent).exists(),
            "前提：不存在路径不应存在"
        );
        assert!(!paths_match(&real, nonexistent), "单侧失败应拒绝");
        assert!(!paths_match(nonexistent, &real), "单侧失败应拒绝");
    }

    // ─── 真实应用执行别名测试（条件空跑）───
    //
    // 应用执行别名的「exists 为真、canonicalize 失败（os error 1920）」属性
    // 无法用 tempdir 模拟。本机装有 Store 版 PowerShell 7 时
    // %LOCALAPPDATA%\Microsoft\WindowsApps\pwsh.exe 即真实 alias——PATH 收敛
    // 后 canonicalize 失败 → 句柄级身份比对放行（两侧同一 alias 条目）。
    // 无 alias 的机器条件不满足，用例空跑不失败。

    // ─── shell_kind_of 纯函数 ───

    // ─── resolve_shell 探测链回退顺序（PATH 注入驱动）───

    // ─── which_full_path 族 ───

    // ─── PATHEXT 补全族(裸名解析)───
    //
    // 断言纪律:补全返回的是「目录 + 裸名 + PATHEXT 书写形态扩展名」的拼接
    // 路径(与 SearchPathW 同语义),扩展名大小写跟随 PATHEXT 原文而非磁盘
    // 真实形态——一律按大小写不敏感断言。

    // ─── 白名单消息区分族(PATH 找不到 vs 不在白名单)───

    // ─── resolve_explicit_command 族(显式命令通道,不卡白名单)───

    // ─── 集成脚本嵌入 ───
}
