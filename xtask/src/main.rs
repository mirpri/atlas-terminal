use std::fs;
use std::process::{Command, exit};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let targets: Vec<(&str, &str)> = if args.iter().any(|a| a == "--all") {
        vec![
            ("x64", "x86_64-pc-windows-msvc"),
            ("arm64", "aarch64-pc-windows-msvc"),
        ]
    } else if args.iter().any(|a| a == "--x64") {
        vec![("x64", "x86_64-pc-windows-msvc")]
    } else if args.iter().any(|a| a == "--arm64") {
        vec![("arm64", "aarch64-pc-windows-msvc")]
    } else if cfg!(target_arch = "aarch64") {
        vec![("arm64", "aarch64-pc-windows-msvc")]
    } else {
        vec![("x64", "x86_64-pc-windows-msvc")]
    };

    let cargo_toml = fs::read_to_string("Cargo.toml").expect("failed to read Cargo.toml");
    let version = cargo_toml
        .lines()
        .find_map(|l| {
            let t = l.trim();
            t.strip_prefix("version")?.trim_start().strip_prefix('=')?.trim().strip_prefix('"')?.strip_suffix('"')
        })
        .unwrap_or("0.2.53")
        .to_string();

    fs::create_dir_all("dist").expect("failed to create dist/");

    for (arch, target) in targets {
        println!("==> Building release ({arch}: {target})...");
        let status = Command::new("cargo")
            .args(["build", "--release", "--target", target])
            .status()
            .expect("failed to run cargo build");
        if !status.success() {
            exit(status.code().unwrap_or(1));
        }

        let bin_dir = format!("target\\{target}\\release");
        let out_msi = format!("dist\\AtlasTerminal-Setup-{version}-{arch}.msi");
        println!("==> Packaging {out_msi}...");
        let status = Command::new("wix")
            .args([
                "build",
                "installer\\atlas-terminal.wxs",
                "-arch",
                arch,
                "-d",
                &format!("Version={version}"),
                "-d",
                &format!("BinDir={bin_dir}"),
                "-o",
                &out_msi,
            ])
            .status()
            .expect("failed to run wix build (is WiX installed?)");
        if !status.success() {
            exit(status.code().unwrap_or(1));
        }
        println!("==> Done: {out_msi}");
    }
}
