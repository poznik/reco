//! Ключи сервисов в хранилище учётных данных Windows. В настройках и журнале их нет.

use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
};
use windows::Win32::System::Console::{
    CONSOLE_MODE, ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
};
use windows_core::{HSTRING, PWSTR, Result};

fn target(name: &str) -> HSTRING {
    format!("Reco: {name}").into()
}

pub fn read(name: &str) -> Option<String> {
    unsafe {
        let mut found = std::ptr::null_mut();
        CredReadW(&target(name), CRED_TYPE_GENERIC, None, &mut found).ok()?;
        let c = &*found;
        let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
        let key = String::from_utf8(bytes.to_vec()).ok();
        CredFree(found.cast());
        key
    }
}

/// `None` удаляет ключ.
pub fn write(name: &str, key: Option<&str>) -> Result<()> {
    let target = target(name);
    let Some(key) = key else {
        let done = unsafe { CredDeleteW(&target, CRED_TYPE_GENERIC, None) };
        return done.or_else(|e| if e.code() == ERROR_NOT_FOUND.to_hresult() { Ok(()) } else { Err(e) });
    };
    let user = HSTRING::from("ключ");
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_ptr().cast_mut()),
        UserName: PWSTR(user.as_ptr().cast_mut()),
        CredentialBlobSize: key.len() as u32,
        CredentialBlob: key.as_ptr().cast_mut(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    unsafe { CredWriteW(&credential, 0) }
}

/// Спрашивает ключ в консоли. Набранное не видно.
pub fn ask(prompt: &str) -> std::io::Result<String> {
    use std::io::Write;
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    unsafe {
        let input = GetStdHandle(STD_INPUT_HANDLE)?;
        let mut mode = CONSOLE_MODE::default();
        let console = GetConsoleMode(input, &mut mode).is_ok();
        if console {
            SetConsoleMode(input, mode & !ENABLE_ECHO_INPUT)?;
        }
        let done = std::io::stdin().read_line(&mut line);
        if console {
            SetConsoleMode(input, mode)?;
            println!();
        }
        done?;
    }
    Ok(line.trim().to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn ключ_сохраняется_и_удаляется() {
        let name = format!("проверка {}", std::process::id());
        super::write(&name, Some("не настоящий")).unwrap();
        assert_eq!(super::read(&name).as_deref(), Some("не настоящий"));
        super::write(&name, None).unwrap();
        super::write(&name, None).unwrap();
        assert_eq!(super::read(&name), None);
    }
}
