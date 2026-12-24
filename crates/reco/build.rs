//! Значок, имя программы и манифест: по ним Windows подписывает уведомления.

#[allow(dead_code)]
#[path = "src/icon.rs"]
mod icon;

use std::path::Path;

const WINDOW: &str = "../../ui/windows/Reco.App/Assets/reco.ico";

fn ico(path: &Path) -> std::io::Result<()> {
    let sizes = [16u32, 20, 24, 32, 48, 64, 128, 256];
    let mut head = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut body = Vec::new();
    for size in sizes {
        let pixels = icon::draw(icon::Icon::App, size, true, 0);
        let mask = (size.div_ceil(32) * 4 * size) as usize;
        let length = (40 + pixels.len() + mask) as u32;
        head.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        head.extend(length.to_le_bytes());
        head.extend((6 + 16 * sizes.len() as u32 + body.len() as u32).to_le_bytes());
        for v in [40, size, size * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
            body.extend(v.to_le_bytes());
        }
        // в файле строки идут снизу вверх
        pixels.chunks((size * 4) as usize).rev().for_each(|row| body.extend(row));
        body.extend(std::iter::repeat_n(0, mask));
    }
    head.extend(body);
    std::fs::write(path, head)
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=reco.manifest");
    println!("cargo:rerun-if-changed={WINDOW}");
    let path = Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("reco.ico");
    ico(&path).expect("значок");
    // у окна и установщика свой файл: сборка его не правит, только замечает расхождение
    if std::fs::read(&path).ok() != std::fs::read(WINDOW).ok() {
        println!("cargo:warning=знак сменился, обнови {WINDOW} копией {}", path.display());
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon(path.to_str().expect("путь")).set_manifest_file("reco.manifest");
    for key in ["ProductName", "FileDescription"] {
        res.set(key, "Reco");
    }
    res.compile().expect("ресурсы");
}
