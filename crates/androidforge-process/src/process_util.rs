use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Return true when a process with the given PID exists.
///
/// Windows uses a direct `OpenProcess` query instead of spawning
/// `tasklist.exe` per call: polling loops and per-session listing used to
/// pay a process spawn (~15ms) hundreds of times per command.
pub fn process_exists(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError},
            System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        };
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            // ACCESS_DENIED means the process exists but is not queryable;
            // INVALID_PARAMETER (87) and friends mean it does not.
            return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
        }
        unsafe { CloseHandle(handle) };
        true
    }
    #[cfg(not(windows))]
    {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
}

/// Best-effort image name for a local process. Used before destructive signals
/// to reduce PID-reuse risk. Returns `None` when the identity cannot be read.
pub fn process_image_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        };
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let mut buffer = vec![0u16; 1024];
        let mut len = buffer.len() as u32;
        let mut result =
            unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len) };
        if result == 0 && len as usize == buffer.len() {
            buffer.resize(32768, 0);
            len = buffer.len() as u32;
            result =
                unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len) };
        }
        unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
        if result == 0 {
            return None;
        }
        let full_path = String::from_utf16_lossy(&buffer[..len as usize]);
        let name = full_path.rsplit(['\\', '/']).next().unwrap_or("").trim();
        (!name.is_empty()).then(|| name.to_string())
    }
    #[cfg(not(windows))]
    {
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
    }
}

/// Terminate only if the live image name matches one of expected substrings (case-insensitive).
/// Returns false (and does not signal) when identity cannot be positively verified. Guards PID-reuse kills.
pub fn kill_tree_verified(pid: u32, expected: &[&str]) -> bool {
    if pid == 0 || expected.is_empty() {
        return false;
    }
    let Some(image) = process_image_name(pid) else {
        return false;
    };
    let lower = image.to_ascii_lowercase();
    let image_stem = lower
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(&lower)
        .strip_suffix(".exe")
        .unwrap_or(&lower);
    let matches = expected.iter().any(|e| {
        let normalized = e
            .to_ascii_lowercase()
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(e)
            .strip_suffix(".exe")
            .unwrap_or(e)
            .to_string();
        image_stem == normalized || lower == normalized
    });
    if !matches {
        return false;
    }
    kill_tree(pid);
    true
}

/// Terminate a process and its descendants.
///
/// On Windows `taskkill /T /F` is used. This is a native utility, not a shell,
/// and it is the only reliable tree termination available without attaching a
/// Job Object to every short-lived command.
pub fn kill_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        use std::os::windows::process::CommandExt;
        let mut child = match Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            Ok(child) => child,
            Err(_) => return,
        };
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if started.elapsed() > Duration::from_secs(8) {
                        let _ = child.kill();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => break,
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        std::thread::sleep(Duration::from_millis(150));
        let _ = Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_name_is_available_for_this_test_process() {
        let name = process_image_name(std::process::id()).expect("current process image");
        assert!(!name.trim().is_empty());
    }
}
