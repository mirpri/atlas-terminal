//! Embedded Fluent Regular controls and monochrome tool and distribution marks.
//! Embedded into the binary via `include_bytes!` and served to GPUI's SVG renderer.

use std::borrow::Cow;
use std::path::Path;
use gpui::{AssetSource, Result, SharedString, Styled, Svg, px, svg};

macro_rules! icon_assets {
    ($(($const_name:ident, $path:literal)),+ $(,)?) => {
        $(#[allow(dead_code)] pub const $const_name: &str = concat!("icons/", $path, ".svg");)+

        pub struct IconsAssets;

        impl AssetSource for IconsAssets {
            fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
                Ok(match path {
                    $(concat!("icons/", $path, ".svg") => Some(Cow::Borrowed(
                        include_bytes!(concat!("../assets/icons/", $path, ".svg")).as_slice(),
                    )),)+
                    _ => None,
                })
            }

            fn list(&self, path: &str) -> Result<Vec<SharedString>> {
                let all = [$(concat!("icons/", $path, ".svg")),+];
                Ok(all
                    .iter()
                    .filter(|p| p.starts_with(path))
                    .map(|p| SharedString::from(*p))
                    .collect())
            }
        }
    };
}

icon_assets![
    (TERMINAL, "terminal"),
    (PLUS, "plus"),
    (CLOSE, "close"),
    (SETTINGS, "settings"),
    (SEARCH, "magnifer"),
    (PEN, "pen"),
    (REFRESH, "refresh"),
    (SPLIT_COLUMNS, "split-columns"),
    (SPLIT_ROWS, "split-rows"),
    (FOLDER, "folder"),
    (SUN, "sun"),
    (MOON, "moon"),
    (CLAUDE_MARK, "claude-mark"),
    (OPENCODE_MARK, "opencode-mark"),
    (CURSOR_MARK, "cursor-mark"),
    (ANTIGRAVITY_MARK, "antigravity-mark"),
    (CODEX_MARK, "codex-mark"),
    (COPILOT_MARK, "copilot-mark"),
    (PI_MARK, "pi-mark"),
    (OMP_MARK, "omp-mark"),
    (GROK_MARK, "grok-mark"),
    (YAZI_MARK, "yazi-mark"),
    (NEOVIM_MARK, "neovim-mark"),
    (VIM_MARK, "vim-mark"),
    (BTOP_MARK, "btop-mark"),
    (NUSHELL_MARK, "nushell-mark"),
    (STARSHIP_MARK, "starship-mark"),
    (PYTHON_MARK, "python-mark"),
    (NODE_MARK, "node-mark"),
    (PNPM_MARK, "pnpm-mark"),
    (NPM_MARK, "npm-mark"),
    (BUN_MARK, "bun-mark"),
    (DENO_MARK, "deno-mark"),
    (WINDOW_MINIMIZE, "window-minimize"),
    (WINDOW_MAXIMIZE, "window-maximize"),
    (WINDOW_RESTORE, "window-restore"),
    (WINDOW_CLOSE, "window-close"),
    (CHEVRON_LEFT, "chevron-left"),
    (CHEVRON_RIGHT, "chevron-right"),
    (CHEVRON_UP, "chevron-up"),
    (CHEVRON_DOWN, "chevron-down"),
    (DROPDOWN_ARROW, "dropdown-arrow"),
    (ATLAS_MARK, "atlas-mark"),
    (MINUS, "minus"),
    (KEYBOARD, "keyboard"),
    (SLIDERS, "sliders"),
    (CHECK, "check"),
    (POWERSHELL, "powershell"),
    (UBUNTU, "ubuntu"),
    (ARCH, "arch"),
    (DEBIAN, "debian"),
    (FEDORA, "fedora"),
    (KALI, "kali"),
    (ALPINE, "alpine"),
    (OPENSUSE, "opensuse"),
    (LINUX_MINT, "linux-mint"),
    (NIXOS, "nixos"),
    (POP_OS, "pop-os"),
    (ROCKY, "rocky"),
    (ALMA, "alma"),
    (GENTOO, "gentoo"),
    (DOCKER, "docker"),
    (LINUX, "linux"),
    (CMD, "cmd"),
    (GIT, "git"),
    (LINK, "link"),
    (SIDEBAR_LEFT, "sidebar-left"),
    (CARGO, "cargo"),
    (PACKAGE, "package"),
    (SPARKLE, "sparkle"),
    (RADAR, "radar"),
    (CLOUD_DOWNLOAD, "cloud-download"),
    (WINDOW, "window"),
    (WINDOW_NEW, "window-new"),
    (SATELLITE, "satellite"),
    (INFO, "info"),
    (ARROW_RIGHT, "arrow-right"),
];

pub fn tool_brand(command: &str) -> Option<(&'static str, &'static str)> {
    Some(match command {
        "agy" | "antigravity" => ("Antigravity", ANTIGRAVITY_MARK),
        "opencode" | "open-code" => ("OpenCode", OPENCODE_MARK),
        "claude" => ("Claude Code", CLAUDE_MARK),
        "codex" => ("Codex", CODEX_MARK),
        "copilot" => ("GitHub Copilot CLI", COPILOT_MARK),
        "pi" => ("Pi", PI_MARK),
        "omp" => ("Oh My Pi", OMP_MARK),
        "grok" => ("Grok Build", GROK_MARK),
        "cursor" => ("Cursor", CURSOR_MARK),
        "yazi" => ("Yazi", YAZI_MARK),
        "nvim" => ("Neovim", NEOVIM_MARK),
        "vim" => ("Vim", VIM_MARK),
        "lazygit" => ("LazyGit", GIT),
        "git" => ("Git", GIT),
        "btop" | "btop4win" => ("btop", BTOP_MARK),
        "nu" => ("Nushell", NUSHELL_MARK),
        "starship" => ("Starship", STARSHIP_MARK),
        "cargo" => ("Cargo", CARGO),
        "rustc" => ("Rustc", CARGO),
        "python" | "python3" => ("Python", PYTHON_MARK),
        "node" => ("Node", NODE_MARK),
        "pnpm" => ("pnpm", PNPM_MARK),
        "npm" => ("npm", NPM_MARK),
        "bun" => ("Bun", BUN_MARK),
        "deno" => ("Deno", DENO_MARK),
        "docker" => ("Docker", DOCKER),
        "fastfetch" => ("Fastfetch", RADAR),
        "oh-my-posh" => ("Oh My Posh", TERMINAL),
        "htop" => ("htop", RADAR),
        "ssh" => ("ssh", LINK),
        _ => return None,
    })
}

pub fn executable_icon(path: &str) -> &'static str {
    Path::new(path)
        .file_stem()
        .and_then(|name| name.to_str())
        .map_or(TERMINAL, |name| {
            let name = name.to_ascii_lowercase();
            tool_brand(&name).map_or_else(|| shell_icon(&name), |(_, icon)| icon)
        })
}

pub fn shell_icon(id: &str) -> &'static str {
    match id {
        "pwsh" | "powershell" | "windows-powershell" => POWERSHELL,
        "cmd" => CMD,
        "gitbash" => GIT,
        "nu" => NUSHELL_MARK,
        _ => TERMINAL,
    }
}

/// Render an embedded vector icon element.
pub fn icon(path: &'static str) -> Svg {
    svg().path(path).flex_none()
}

pub fn window_control(path: &'static str) -> Svg {
    icon(path).size(px(16.0))
}
