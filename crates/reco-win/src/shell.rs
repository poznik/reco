//! Проводник: корзина, установленные программы, их имена и значки.

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use windows::Win32::Foundation::{E_FAIL, HWND, SIZE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, ReleaseDC,
};
use windows::Win32::Storage::EnhancedStorage::{PKEY_ItemNameDisplay, PKEY_Link_TargetParsingPath};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::Shell::{
    BHID_SFObject, FILEOPERATION_FLAGS, FOF_NO_UI, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOLDERID_AppsFolder,
    FileOperation, IEnumIDList, IFileOperation, ILFree, IShellFolder2, IShellItem, IShellItemImageFactory,
    KF_FLAG_DEFAULT, SHCONTF_FOLDERS, SHCONTF_NONFOLDERS, SHCreateItemFromParsingName, SHGetKnownFolderItem,
    SIIGBF_ICONONLY,
};
use windows_core::{Error, HRESULT, HSTRING, Result, w};

/// Убирает папки в корзину. Чего корзина не принимает, остаётся на месте.
pub fn trash(paths: &[std::path::PathBuf]) -> Result<()> {
    unsafe {
        let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        work.SetOperationFlags(FILEOPERATION_FLAGS(FOF_NO_UI.0 | FOFX_RECYCLEONDELETE.0 | FOFX_EARLYFAILURE.0))?;
        for path in paths {
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None)?;
            work.DeleteItem(&item, None)?;
        }
        work.PerformOperations()?;
        if work.GetAnyOperationsAborted()?.as_bool() {
            return Err(Error::new(windows::Win32::Foundation::E_ABORT, "Windows не убрала папку в корзину"));
        }
    }
    Ok(())
}

/// Программа из меню «Пуск».
pub struct Program {
    pub name: String,
    pub path: String,
}

/// Установленные программы, у которых есть свой `exe`.
pub fn programs() -> Result<Vec<Program>> {
    unsafe {
        let all: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let folder: IShellFolder2 = all.BindToHandler(None, &BHID_SFObject)?;
        let mut list = None;
        folder.EnumObjects(HWND::default(), (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0) as u32, &mut list).ok()?;
        let list: IEnumIDList = list.ok_or_else(|| Error::from(E_FAIL))?;
        let mut found = Vec::new();
        loop {
            let mut one = [std::ptr::null_mut()];
            if list.Next(&mut one, None).0 != 0 {
                break;
            }
            let text = |key| folder.GetDetailsEx(one[0], key).map(|v| v.to_string()).unwrap_or_default();
            let (name, path) = (text(&PKEY_ItemNameDisplay), text(&PKEY_Link_TargetParsingPath));
            ILFree(Some(one[0]));
            // бывают ярлыки с переменными и на удалённые программы
            if !name.is_empty() && path.to_lowercase().ends_with(".exe") && Path::new(&path).is_file() {
                found.push(Program { name, path });
            }
        }
        found.sort_by_key(|p| p.name.to_lowercase());
        found.dedup_by(|a, b| a.path.eq_ignore_ascii_case(&b.path));
        Ok(found)
    }
}

/// Версия файла `exe`: три числа из его свойств.
pub fn version(path: &Path) -> Option<String> {
    unsafe {
        let file = HSTRING::from(path.as_os_str());
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&file, None, size, data.as_mut_ptr().cast()).ok()?;
        let (mut at, mut len) = (std::ptr::null_mut(), 0);
        let found = VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut at, &mut len).as_bool();
        if !found || (len as usize) < size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let info = at.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        let (high, low) = (info.dwFileVersionMS, info.dwFileVersionLS);
        Some(format!("{}.{}.{}", high >> 16, high & 0xffff, low >> 16))
    }
}

/// Название программы из свойств файла: «Контур.Толк» вместо `ktalk.exe`.
pub fn title(path: &str) -> Option<String> {
    unsafe {
        let file = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&file, None, size, data.as_mut_ptr().cast()).ok()?;
        let query = |what: &HSTRING| {
            let (mut at, mut len) = (std::ptr::null_mut(), 0);
            VerQueryValueW(data.as_ptr().cast(), what, &mut at, &mut len).as_bool().then_some((at, len))
        };
        let (at, len) = query(&w!("\\VarFileInfo\\Translation").to_hstring())?;
        if len < 4 {
            return None;
        }
        let language = std::slice::from_raw_parts(at.cast::<u16>(), 2);
        ["FileDescription", "ProductName"].iter().find_map(|key| {
            let name = format!("\\StringFileInfo\\{:04x}{:04x}\\{key}", language[0], language[1]);
            let (at, len) = query(&HSTRING::from(name))?;
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(at.cast::<u16>(), len as usize));
            let text = text.trim_end_matches('\0').trim().to_owned();
            (!text.is_empty()).then_some(text)
        })
    }
}

/// Крупнее этого Windows не растягивает старые значки, а кладёт их мелкими в рамку.
const PLAIN: u32 = 48;

const E_PENDING: HRESULT = HRESULT(0x8000_000A_u32 as i32);

static TURN: Mutex<()> = Mutex::new(());

/// Значок файла: BGRA с умноженной прозрачностью, строки сверху вниз.
pub fn icon(path: &Path, size: u32) -> Result<Vec<u8>> {
    // мелкие значки в самих программах часто с рваным краем, вдвое больший после уменьшения ровнее
    if size * 2 > PLAIN {
        return drawn(path, size);
    }
    let (big, side) = (drawn(path, size * 2)?, size as usize);
    let mut small = Vec::with_capacity(side * side * 4);
    for y in 0..side {
        for x in 0..side {
            let at = (y * 2 * side * 2 + x * 2) * 4;
            for c in at..at + 4 {
                let sum: u32 = [c, c + 4, c + side * 8, c + side * 8 + 4].iter().map(|i| u32::from(big[*i])).sum();
                small.push(((sum + 2) / 4) as u8);
            }
        }
    }
    Ok(small)
}

fn drawn(path: &Path, size: u32) -> Result<Vec<u8>> {
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None)?;
        let side = size as i32;
        // на одновременные просьбы Windows отвечает «ещё не готово», поэтому они идут по одной
        let bitmap = {
            let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
            let mut tries = 0;
            loop {
                match item.GetImage(SIZE { cx: side, cy: side }, SIIGBF_ICONONLY) {
                    Err(e) if e.code() == E_PENDING && tries < 20 => tries += 1,
                    done => break done?,
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        };
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: side,
                biHeight: -side,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (size * size * 4) as usize];
        let screen = GetDC(None);
        let rows = GetDIBits(screen, bitmap, 0, size, Some(pixels.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        ReleaseDC(None, screen);
        let _ = DeleteObject(bitmap.into());
        if rows != side {
            return Err(Error::from_thread());
        }
        // цвета приходят неумноженными, без этого по краю светлая рваная кайма
        for dot in pixels.as_chunks_mut::<4>().0 {
            let alpha = u32::from(dot[3]);
            for c in &mut dot[..3] {
                *c = ((u32::from(*c) * alpha + 127) / 255) as u8;
            }
        }
        Ok(pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::Com;

    #[test]
    fn имя_и_значок_программы() {
        let _com = Com::for_windows().unwrap();
        let explorer = r"C:\Windows\explorer.exe";
        assert!(title(explorer).is_some_and(|t| t.len() > 3));
        for size in [16, 20, 24, 28, 32, 56] {
            let pixels = icon(Path::new(explorer), size).unwrap();
            assert_eq!(pixels.len(), (size * size * 4) as usize);
            assert!(pixels.iter().skip(3).step_by(4).any(|a| *a == 255), "значок {size} пустой");
            assert!(
                pixels.as_chunks::<4>().0.iter().all(|p| p[..3].iter().all(|c| *c <= p[3])),
                "у значка {size} светлая кайма"
            );
        }
        assert!(version(Path::new(explorer)).is_some_and(|v| v.split('.').count() == 3));
        assert!(version(Path::new(r"C:\Windows\win.ini")).is_none());
        assert!(title(r"C:\нет такого.exe").is_none());
        assert!(programs().unwrap().iter().all(|p| Path::new(&p.path).is_absolute()));
        // при сборке через tools/build.py папка LOCALAPPDATA чужая, и список бывает пустым
    }

    #[test]
    fn значки_по_нескольку_сразу() {
        let ask = |name: &'static str| {
            std::thread::spawn(move || {
                let _com = Com::for_windows().unwrap();
                icon(&Path::new(r"C:\Windows\System32").join(name), 16).map(|_| ())
            })
        };
        let all = ["notepad.exe", "cmd.exe", "charmap.exe", "odbcad32.exe", "msinfo32.exe", "mstsc.exe"].map(ask);
        for one in all {
            one.join().unwrap().unwrap();
        }
    }

    #[test]
    fn папка_уходит_в_корзину() {
        let _com = Com::for_windows().unwrap();
        let dir = std::env::temp_dir().join(format!("reco-корзина-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "проверка").unwrap();
        trash(std::slice::from_ref(&dir)).unwrap();
        assert!(!dir.exists());
        assert!(trash(&[dir]).is_err());
    }
}
