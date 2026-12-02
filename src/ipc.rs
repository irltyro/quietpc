use anyhow::{Context, Result, bail};
use std::ffi::CString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

use crate::protocol::{Request, Response};

pub fn bind_listener(path: &Path, uid: u32, gid: u32) -> Result<UnixListener> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("создание каталога {}", parent.display()))?;
    }
    if path.exists() {
        fs::remove_file(path).ok();
    }
    let listener = UnixListener::bind(path).with_context(|| format!("bind {}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o660))
        .with_context(|| format!("chmod {}", path.display()))?;
    let c_path =
        CString::new(path.as_os_str().as_encoded_bytes()).context("некорректный путь сокета")?;
    let rc = unsafe { libc::chown(c_path.as_ptr(), uid, gid) };
    if rc != 0 {
        log::warn!(
            "не удалось сменить владельца сокета на {uid}:{gid}: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(listener)
}

pub fn peer_uid(stream: &UnixStream) -> std::io::Result<u32> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut _ as *mut libc::c_void,
            &mut len,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(cred.uid)
}

pub fn read_request(stream: &UnixStream) -> Result<Request> {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        bail!("пустой запрос");
    }
    let request = serde_json::from_str(line.trim())
        .with_context(|| format!("некорректный запрос: {}", line.trim()))?;
    Ok(request)
}

pub fn write_response(stream: &mut UnixStream, response: &Response) -> Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(10))).ok();
    let mut line = serde_json::to_string(response)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()?;
    Ok(())
}

pub fn request(socket: &Path, request: &Request, timeout: Duration) -> Result<Response> {
    let mut stream = UnixStream::connect(socket)
        .with_context(|| format!("демон не запущен? нет сокета {}", socket.display()))?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_write_timeout(Some(timeout)).ok();
    let mut line = serde_json::to_string(request)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    reader.read_line(&mut response)?;
    if response.trim().is_empty() {
        bail!("демон закрыл соединение без ответа");
    }
    let response: Response = serde_json::from_str(response.trim())
        .with_context(|| format!("некорректный ответ демона: {}", response.trim()))?;
    if !response.ok {
        bail!(
            "{}",
            response
                .error
                .unwrap_or_else(|| "неизвестная ошибка демона".into())
        );
    }
    Ok(response)
}

pub fn try_status(socket: &Path) -> Option<crate::protocol::Snapshot> {
    let response = request(socket, &Request::Status, Duration::from_secs(3)).ok()?;
    let data = response.data?;
    serde_json::from_value(data).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_credentials_match_uid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sock");
        let listener = bind_listener(&path, 1000, 1000).unwrap();
        let client = UnixStream::connect(&path).unwrap();
        let (server, _) = listener.accept().unwrap();
        let uid = peer_uid(&server).unwrap();
        assert_eq!(uid, unsafe { libc::getuid() });
        drop(client);
    }
}
