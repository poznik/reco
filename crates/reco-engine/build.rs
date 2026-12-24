//! Вшивает номер коммита: по журналу должно быть видно, какая версия ошиблась.

use std::process::Command;

fn main() {
    let git = |args: &[&str]| {
        let out = Command::new("git").args(args).output().ok().filter(|o| o.status.success())?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    let build = git(&["describe", "--always", "--dirty=+"]).unwrap_or_else(|| "без git".into());
    println!("cargo:rustc-env=RECO_BUILD={build}");
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        println!("cargo:rerun-if-changed={dir}/HEAD");
        println!("cargo:rerun-if-changed={dir}/index");
    }
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=../reco-core/src");
    println!("cargo:rerun-if-changed=../reco-win/src");
    println!("cargo:rerun-if-changed=../reco/src");
}
