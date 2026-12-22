//! 构建脚本:i18n 静态生成与版本串注入。

use std::env;
use std::path::Path;

#[path = "build/file_icons.rs"]
mod file_icons;
#[path = "build/i18n.rs"]
mod i18n;

fn main() {
    // 生成器自身也是输入:模块文件变更同样触发重跑。
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build/i18n.rs");
    println!("cargo:rerun-if-changed=build/file_icons.rs");
    let manifest = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).to_path_buf();
    let icon_index = manifest.join("../assets/file-icons-index.json");
    println!("cargo:rerun-if-changed={}", icon_index.display());
    file_icons::generate(
        &icon_index,
        &Path::new(&env::var("OUT_DIR").unwrap()).join("file_icons_data.rs"),
    );
    println!("cargo:rerun-if-changed=build/i18n/catalog.rs");
    // 翻译目录是生成器的直接输入:漏掉本行会让新增键在增量构建里留下
    // 不存在的 Message 变体(必须 clean 才可见)。
    println!("cargo:rerun-if-changed=i18n");
    // 「关于」页经 include_str! 嵌入仓库根许可与第三方声明；文件变化必须重编。
    println!("cargo:rerun-if-changed=../LICENSE");
    println!("cargo:rerun-if-changed=../THIRD-PARTY-NOTICES");
    i18n::generate(
        &Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("i18n"),
        &Path::new(&env::var("OUT_DIR").unwrap()).join("translations.rs"),
    )
    .unwrap_or_else(|error| panic!("translation catalog validation failed: {error}"));

    embed_windows_icon();
}

/// Windows exe 资源组 ID 固定为 1；GPUI class icon 与 WM_SETICON 都取同一帧集。
/// 测试二进制同样链接资源，`WM_GETICON` 集成用例才能验证真实设置路径。
fn embed_windows_icon() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let root = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("..");
    let resource = root.join("assets/app-icon.rc");
    let icon = root.join("assets/app-icon.ico");
    println!("cargo:rerun-if-changed={}", resource.display());
    println!("cargo:rerun-if-changed={}", icon.display());
    embed_resource::compile_for_everything(resource, embed_resource::NONE)
        .manifest_optional()
        .unwrap_or_else(|error| panic!("Windows icon resource embed failed: {error}"));
}
