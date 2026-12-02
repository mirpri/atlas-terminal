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
            t.strip_prefix("version")?
                .trim_start()
                .strip_prefix('=')?
                .trim()
                .strip_prefix('"')?
                .strip_suffix('"')
        })
        .unwrap_or("0.2.53")
        .to_string();

    for (arch, target) in targets {
        let status = Command::new("powershell.exe")
            // Use Windows PowerShell's matching PKI modules when launched from PowerShell 7.
            .env_remove("PSModulePath")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                "installer\\build-local-msi.ps1",
                "-Architecture",
                arch,
                "-Target",
                target,
                "-Version",
                &version,
            ])
            .status()
            .expect("failed to run the local Windows MSI build");
        if !status.success() {
            exit(status.code().unwrap_or(1));
        }
    }
}
