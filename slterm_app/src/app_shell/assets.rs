//! 内嵌资产桥：自有 UI 图标与 CLI logo 先查编译期嵌入，再回落组件库资产。
//!
//! 自有资产不读取工作区或安装目录 `assets/`；发布包可另带散装资产用于
//! 合规与诊断，但运行时真值始终是这里的静态字节。
//!
//! 内嵌 Maple 字体常驻于此：系统等宽字体无 NF 图标码点，内嵌字形同源是
//! 跨机器截图/UI 测试可比对的前提。

use std::borrow::Cow;
use std::collections::BTreeSet;

use gpui::{AssetSource, Result, SharedString};
use slterm_agents::AgentKind;
use slterm_settings::AgentRootId;

/// 内嵌字体的族名(配置默认字体族即取此值)。
pub const REQUIRED_FONT_FAMILY: &str = "Maple Mono Normal NF CN";

/// 内嵌 Maple 字节的唯一静态面:壳内注册统一取这份,防多份字库漂移。
pub static REQUIRED_FONT_BYTES: &[u8] =
    include_bytes!("../../assets/fonts/MapleMonoNormal-NF-CN-Regular.ttf");

/// 自有资产路径与编译期字节的唯一登记表。
struct EmbeddedAsset {
    path: &'static str,
    bytes: &'static [u8],
}

const EMBEDDED_ASSETS: &[EmbeddedAsset] = &[
    EmbeddedAsset {
        path: "icons/app-icon.png",
        bytes: include_bytes!("../../../assets/app-icon.png"),
    },
    EmbeddedAsset {
        path: "icons/side-view-nav.svg",
        bytes: include_bytes!("../../../assets/icons/side-view-nav.svg"),
    },
    EmbeddedAsset {
        path: "icons/side-view-agent-history.svg",
        bytes: include_bytes!("../../../assets/icons/side-view-agent-history.svg"),
    },
    EmbeddedAsset {
        path: "icons/side-view-commit.svg",
        bytes: include_bytes!("../../../assets/icons/side-view-commit.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/claude.svg",
        bytes: include_bytes!("../../../assets/cli-svg/claude.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/codex.svg",
        bytes: include_bytes!("../../../assets/cli-svg/codex.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/gemini.svg",
        bytes: include_bytes!("../../../assets/cli-svg/gemini.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/amp.svg",
        bytes: include_bytes!("../../../assets/cli-svg/amp.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/opencode.svg",
        bytes: include_bytes!("../../../assets/cli-svg/opencode.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/github-copilot.svg",
        bytes: include_bytes!("../../../assets/cli-svg/github-copilot.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/cursor.svg",
        bytes: include_bytes!("../../../assets/cli-svg/cursor.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/goose.svg",
        bytes: include_bytes!("../../../assets/cli-svg/goose.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/pi.svg",
        bytes: include_bytes!("../../../assets/cli-svg/pi.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/hermes.svg",
        bytes: include_bytes!("../../../assets/cli-svg/hermes.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/antigravity.svg",
        bytes: include_bytes!("../../../assets/cli-svg/antigravity.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/grok.svg",
        bytes: include_bytes!("../../../assets/cli-svg/grok.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/qwen.svg",
        bytes: include_bytes!("../../../assets/cli-svg/qwen.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/cline.svg",
        bytes: include_bytes!("../../../assets/cli-svg/cline.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/devin.svg",
        bytes: include_bytes!("../../../assets/cli-svg/devin.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/kimi.svg",
        bytes: include_bytes!("../../../assets/cli-svg/kimi.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/kiro.svg",
        bytes: include_bytes!("../../../assets/cli-svg/kiro.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/kilocode.svg",
        bytes: include_bytes!("../../../assets/cli-svg/kilocode.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/qoder.svg",
        bytes: include_bytes!("../../../assets/cli-svg/qoder.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/trae.svg",
        bytes: include_bytes!("../../../assets/cli-svg/trae.svg"),
    },
    EmbeddedAsset {
        path: "icons/cli/codebuddy.svg",
        bytes: include_bytes!("../../../assets/cli-svg/codebuddy.svg"),
    },
];

/// CLI logo 的 application 侧单点映射；未登记品牌显式回退通用 Agent 图标。
/// 没有可再分发品牌资产的 CLI：长期使用通用机器人图标。
/// 新增 `AgentKind` 若没有 logo，必须显式加入本表，不能静默回退。
#[cfg(test)]
const GENERIC_AGENT_LOGO_KINDS: &[AgentKind] = &[
    AgentKind::Aider,
    AgentKind::Droid,
    AgentKind::Auggie,
    AgentKind::Vibe,
    AgentKind::OhMyPi,
    AgentKind::Maki,
];

pub(crate) fn agent_logo_path(kind: AgentKind) -> Option<&'static str> {
    match kind {
        AgentKind::Claude => Some("icons/cli/claude.svg"),
        AgentKind::Codex => Some("icons/cli/codex.svg"),
        AgentKind::Gemini => Some("icons/cli/gemini.svg"),
        AgentKind::Aider | AgentKind::Droid | AgentKind::Auggie | AgentKind::Vibe => None,
        AgentKind::Amp => Some("icons/cli/amp.svg"),
        AgentKind::OpenCode => Some("icons/cli/opencode.svg"),
        AgentKind::Copilot => Some("icons/cli/github-copilot.svg"),
        AgentKind::Cursor => Some("icons/cli/cursor.svg"),
        AgentKind::Goose => Some("icons/cli/goose.svg"),
        AgentKind::Pi => Some("icons/cli/pi.svg"),
        AgentKind::Hermes => Some("icons/cli/hermes.svg"),
        AgentKind::Antigravity => Some("icons/cli/antigravity.svg"),
        AgentKind::Grok => Some("icons/cli/grok.svg"),
        AgentKind::Qwen => Some("icons/cli/qwen.svg"),
        AgentKind::OhMyPi | AgentKind::Maki => None,
        AgentKind::Cline => Some("icons/cli/cline.svg"),
        AgentKind::Devin => Some("icons/cli/devin.svg"),
        AgentKind::Kimi => Some("icons/cli/kimi.svg"),
        AgentKind::Kiro => Some("icons/cli/kiro.svg"),
        AgentKind::Kilo => Some("icons/cli/kilocode.svg"),
        AgentKind::Qoder => Some("icons/cli/qoder.svg"),
        AgentKind::Trae => Some("icons/cli/trae.svg"),
        AgentKind::CodeBuddy => Some("icons/cli/codebuddy.svg"),
    }
}

/// 内置根身份 → AgentKind；只用于 Logo 展示，不反向修改领域身份。
pub(crate) fn builtin_agent_kind(root_id: AgentRootId) -> Option<AgentKind> {
    AgentKind::ALL
        .into_iter()
        .find(|kind| kind.builtin_root_id() == root_id)
}

/// 未发现组没有根身份，只按内置展示名回退品牌 Logo。
pub(crate) fn agent_logo_for_display_name(name: &str) -> Option<&'static str> {
    AgentKind::ALL
        .into_iter()
        .find(|kind| kind.display_name() == name)
        .and_then(agent_logo_path)
}

fn embedded_asset(path: &str) -> Option<&'static [u8]> {
    if let Some(bytes) = EMBEDDED_ASSETS
        .iter()
        .find(|asset| asset.path == path)
        .map(|asset| asset.bytes)
    {
        return Some(bytes);
    }
    super::file_icons_data::FILE_ICON_ASSETS
        .binary_search_by(|(candidate, _)| (*candidate).cmp(path))
        .ok()
        .map(|index| super::file_icons_data::FILE_ICON_ASSETS[index].1)
}

/// 组件库资产桥：自有资产先查、未命中再回落。
pub struct SltermAssets;

impl AssetSource for SltermAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = embedded_asset(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_component_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let local = EMBEDDED_ASSETS
            .iter()
            .map(|asset| asset.path)
            .chain(
                super::file_icons_data::FILE_ICON_ASSETS
                    .iter()
                    .map(|(path, _)| *path),
            )
            .filter(|asset_path| asset_path.starts_with(path))
            .map(SharedString::from)
            .collect::<BTreeSet<_>>();
        match gpui_component_assets::Assets.list(path) {
            Ok(component) => Ok(local
                .into_iter()
                .chain(component)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect()),
            Err(_) if !local.is_empty() => Ok(local.into_iter().collect()),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod assets_tests {
    use super::*;

    #[test]
    fn bundled_font_bytes_are_a_nonempty_truetype_face() {
        // 真型字体魔数(0x00010000)钉住内嵌链路,防路径改写后静默断供。
        assert!(REQUIRED_FONT_BYTES.len() > 1024);
        assert_eq!(&REQUIRED_FONT_BYTES[..4], &[0x00, 0x01, 0x00, 0x00]);
        assert_eq!(REQUIRED_FONT_FAMILY, "Maple Mono Normal NF CN");
    }

    #[test]
    fn asset_bridge_prefers_embedded_then_component_assets() {
        let source = SltermAssets;
        let own = source.load("icons/side-view-nav.svg").unwrap().unwrap();
        assert!(own.windows(12).any(|window| window == b"currentColor"));
        assert!(source.load("icons/app-icon.png").unwrap().is_some());
        // 组件库自带图标继续可达；两边都未命中仍报错。
        assert!(source.load("icons/arrow-down.svg").unwrap().is_some());
        assert!(source.load("icons/definitely-not-here.svg").is_err());
    }

    #[test]
    fn asset_list_merges_own_and_component_entries_without_duplicates() {
        let source = SltermAssets;
        let names = source.list("icons/").unwrap();
        assert!(names.iter().any(|name| name == "icons/side-view-nav.svg"));
        assert!(names.iter().any(|name| name == "icons/arrow-down.svg"));
        let unique = names.iter().collect::<BTreeSet<_>>();
        assert_eq!(unique.len(), names.len(), "资产列表必须去重");
        assert!(names.iter().any(|name| name == "icons/cli/claude.svg"));
    }

    #[test]
    fn every_embedded_cli_logo_loads_and_mapping_is_complete() {
        let source = SltermAssets;
        for kind in AgentKind::ALL {
            if let Some(path) = agent_logo_path(kind) {
                assert!(
                    source.load(path).unwrap().is_some(),
                    "{kind:?} 映射的 logo 必须编译期嵌入: {path}"
                );
            }
        }
        assert_eq!(
            agent_logo_path(AgentKind::Claude),
            Some("icons/cli/claude.svg")
        );
        assert_eq!(agent_logo_path(AgentKind::Aider), None, "缺失品牌显式回退");
        for kind in AgentKind::ALL {
            assert_eq!(
                agent_logo_path(kind).is_none(),
                GENERIC_AGENT_LOGO_KINDS.contains(&kind),
                "{kind:?} 的 logo 回退必须与显式登记一致"
            );
        }
        assert_eq!(
            agent_logo_path(AgentKind::Copilot),
            Some("icons/cli/github-copilot.svg"),
            "资产名差异只在映射表解释"
        );
        assert_eq!(
            agent_logo_for_display_name(AgentKind::Claude.display_name()),
            Some("icons/cli/claude.svg")
        );
        for kind in AgentKind::ALL {
            assert_eq!(builtin_agent_kind(kind.builtin_root_id()), Some(kind));
        }
    }

    #[test]
    fn embedded_file_icons_load_and_cover_mapping_targets() {
        use super::super::file_icons_data::{
            DEFAULT_FILE_ICON, DEFAULT_FOLDER_ICON, DEFAULT_FOLDER_OPENED_ICON, FILE_EXTENSIONS,
            FILE_ICON_ASSETS, FILE_NAMES, FOLDER_NAMES,
        };

        let source = SltermAssets;
        let paths = FILE_ICON_ASSETS
            .iter()
            .map(|(path, _)| *path)
            .collect::<BTreeSet<_>>();
        assert!(!FILE_ICON_ASSETS.is_empty());
        for (path, bytes) in FILE_ICON_ASSETS {
            assert!(!bytes.is_empty(), "{path} 不得为空");
            let loaded = source.load(path).unwrap().expect("内嵌图标必须可加载");
            assert_eq!(loaded.as_ref(), *bytes);
            assert_eq!(bytes.windows(4).next(), Some(b"<svg".as_slice()), "{path}");
        }
        for path in [
            DEFAULT_FILE_ICON,
            DEFAULT_FOLDER_ICON,
            DEFAULT_FOLDER_OPENED_ICON,
        ] {
            assert!(paths.contains(path));
        }
        for (_, path) in FILE_NAMES.iter().chain(FILE_EXTENSIONS.iter()) {
            assert!(paths.contains(path), "映射目标缺少内嵌资产: {path}");
        }
        for (_, closed, opened) in FOLDER_NAMES {
            assert!(paths.contains(closed), "映射目标缺少内嵌资产: {closed}");
            assert!(paths.contains(opened), "映射目标缺少内嵌资产: {opened}");
        }
        let listed = source.list("icons/file-icons/").unwrap();
        assert!(listed.iter().any(|name| name == DEFAULT_FILE_ICON));
        assert_eq!(
            listed.iter().collect::<BTreeSet<_>>().len(),
            listed.len(),
            "资产列表必须去重"
        );
    }
}
