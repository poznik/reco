//! Именованный канал: по одной строке JSON в каждую сторону. Открыть его может только тот же
//! пользователь на том же ПК.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::FromRawHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_core::{HSTRING, PWSTR, Result};

/// Длиннее строк не бывает: это либо сбой, либо чужая программа.
const LIMIT: u64 = 16 * 1024 * 1024;
/// Сервер узнаёт, кто пришёл, но действовать от его имени не может.
const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;

/// Полное имя канала. Папка в имени отличает настоящую копию от проверочных.
pub fn full_name(name: &str) -> String {
    format!(r"\\.\pipe\{}", name.replace('\\', "/").to_lowercase())
}

/// Канал рабочей копии с такой папкой.
pub fn of_home(home: &std::path::Path) -> String {
    full_name(&format!("reco {}", home.display()))
}

struct Security(PSECURITY_DESCRIPTOR);

impl Security {
    /// Доступ только владельцу процесса.
    fn own() -> Result<Self> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
            // SID не длиннее 68 байт; массив из u64 даёт нужное выравнивание
            let (mut data, mut size) = ([0u64; 32], 0);
            let got = GetTokenInformation(
                token,
                TokenUser,
                Some(data.as_mut_ptr().cast()),
                size_of_val(&data) as u32,
                &mut size,
            );
            let _ = CloseHandle(token);
            got?;
            let mut sid = PWSTR::null();
            ConvertSidToStringSidW((*data.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut sid)?;
            let text = sid.to_string().unwrap_or_default();
            LocalFree(Some(HLOCAL(sid.as_ptr().cast())));
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            let rule = HSTRING::from(format!("D:P(A;;GA;;;{text})"));
            ConvertStringSecurityDescriptorToSecurityDescriptorW(&rule, SDDL_REVISION_1, &mut descriptor, None)?;
            Ok(Self(descriptor))
        }
    }
}

impl Drop for Security {
    fn drop(&mut self) {
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

pub struct Server {
    name: HSTRING,
    security: Security,
    /// Свободный конец, который ждёт следующего клиента.
    ready: HANDLE,
}

unsafe impl Send for Server {}

impl Server {
    /// Ошибка — канал с таким именем уже кто-то держит.
    pub fn open(name: &str) -> Result<Self> {
        let (name, security) = (HSTRING::from(name), Security::own()?);
        let ready = Self::end(&name, &security, true)?;
        Ok(Self { name, security, ready })
    }

    fn end(name: &HSTRING, security: &Security, first: bool) -> Result<HANDLE> {
        let rights = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: security.0.0,
            bInheritHandle: false.into(),
        };
        let mode = if first { PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE } else { PIPE_ACCESS_DUPLEX };
        let kind = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let pipe =
            unsafe { CreateNamedPipeW(name, mode, kind, PIPE_UNLIMITED_INSTANCES, 65_536, 65_536, 0, Some(&rights)) };
        if pipe.is_invalid() { Err(windows_core::Error::from_thread()) } else { Ok(pipe) }
    }

    /// Ждёт следующего клиента.
    pub fn accept(&mut self) -> Result<Guest> {
        if let Err(e) = unsafe { ConnectNamedPipe(self.ready, None) }
            && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
        {
            return Err(e);
        }
        let next = Self::end(&self.name, &self.security, false)?;
        let pipe = std::mem::replace(&mut self.ready, next);
        Ok(Guest(BufReader::new(unsafe { File::from_raw_handle(pipe.0) })))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.ready) };
    }
}

/// Клиент, который ждёт ответа.
pub struct Guest(BufReader<File>);

impl Guest {
    pub fn read(&mut self) -> io::Result<String> {
        line(&mut self.0)
    }

    pub fn answer(mut self, text: &str) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        let pipe = self.0.get_mut();
        pipe.write_all(text.as_bytes())?;
        pipe.write_all(b"\n")?;
        // без этого Windows выбросит то, что клиент не успел прочитать
        unsafe { FlushFileBuffers(HANDLE(pipe.as_raw_handle()))? };
        Ok(())
    }
}

fn line(from: &mut BufReader<File>) -> io::Result<String> {
    let mut text = String::new();
    from.by_ref().take(LIMIT).read_line(&mut text)?;
    if text.ends_with('\n') { Ok(text) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
}

/// Спрашивает и ждёт ответа. `NotFound` — на том конце никого нет.
pub fn ask(name: &str, text: &str) -> io::Result<String> {
    let started = Instant::now();
    let pipe = loop {
        match OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION).open(name) {
            Err(e)
                if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) && started.elapsed() < Duration::from_secs(3) =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            other => break other?,
        }
    };
    (&pipe).write_all(format!("{}\n", text.replace('\n', " ")).as_bytes())?;
    line(&mut BufReader::new(pipe))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn вопросы_одновременно_и_занятое_имя() {
        let name = full_name(&format!("reco проверка {}", std::process::id()));
        assert_eq!(ask(&name, "x").unwrap_err().kind(), io::ErrorKind::NotFound);
        let mut server = Server::open(&name).unwrap();
        assert!(Server::open(&name).is_err(), "второй сервер с тем же именем");
        std::thread::spawn(move || {
            while let Ok(mut guest) = server.accept() {
                std::thread::spawn(move || {
                    let text = guest.read().unwrap();
                    guest.answer(&text.trim().repeat(2)).unwrap();
                });
            }
        });
        let long = "ж".repeat(200_000);
        let asks: Vec<_> = (0..20)
            .map(|i| {
                let (name, text) = (name.clone(), format!("{i}{long}"));
                std::thread::spawn(move || assert_eq!(ask(&name, &text).unwrap().trim(), text.repeat(2)))
            })
            .collect();
        asks.into_iter().for_each(|a| a.join().unwrap());
    }
}
