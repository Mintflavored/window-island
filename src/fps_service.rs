use std::{
    fs::OpenOptions,
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    time::{Duration, Instant},
};
use sha2::{Digest, Sha256};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
        System::{
            Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE},
            Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE},
        },
        UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
    },
};

const PIPE: &str = r"\\.\pipe\WindowIsland.Fps.v1";
const SERVICE_KEY: &str = r"SYSTEM\CurrentControlSet\Services\WindowIslandFps";

#[link(name = "kernel32")]
extern "system" {
    fn PeekNamedPipe(pipe: HANDLE, buffer: *mut std::ffi::c_void, length: u32,
        read: *mut u32, available: *mut u32, left: *mut u32) -> i32;
}

pub(super) fn installed() -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(SERVICE_KEY).is_ok()
}

pub(super) fn fps(pid: u32) -> io::Result<Option<f64>> {
    // Request just data access. Generic write also permits creating server instances.
    let mut pipe = OpenOptions::new().read(true).write(true)
        .access_mode(0x0010_0003)
        .security_qos_flags(0x0001_0000) // SECURITY_IDENTIFICATION
        .open(PIPE)?;
    pipe.write_all(&pid.to_le_bytes())?;
    let deadline = Instant::now() + Duration::from_millis(450);
    loop {
        let mut bytes = 0;
        if unsafe { PeekNamedPipe(HANDLE(pipe.as_raw_handle()), std::ptr::null_mut(),
            0, std::ptr::null_mut(), &mut bytes, std::ptr::null_mut()) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if bytes >= 8 { break; }
        if Instant::now() >= deadline { return Err(io::ErrorKind::TimedOut.into()); }
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut reply = [0; 8];
    pipe.read_exact(&mut reply)?;
    let _ = pipe.write_all(&[1]);
    let fps = f64::from_le_bytes(reply);
    match fps {
        -1.0 => Ok(None),
        -3.0 => Err(io::Error::new(io::ErrorKind::PermissionDenied, "FPS target is in a different Windows session")),
        -4.0 => Err(io::Error::new(io::ErrorKind::PermissionDenied, "FPS engine could not open ETW")),
        value if value.is_finite() && value >= 0.0 => Ok(Some(value)),
        _ => Err(io::Error::other("FPS engine did not start or exited")),
    }
}

pub(super) fn install() -> io::Result<()> {
    let expected = option_env!("WINDOW_ISLAND_FPS_SETUP_SHA256")
        .ok_or_else(|| io::Error::other("FPS setup is included in the Window Island installer"))?;
    let executable = std::env::current_exe()?;
    let directory = executable.parent().ok_or_else(|| io::Error::other("Window Island directory unavailable"))?;
    let installer = directory.join("tools").join("WindowIsland-FPS-Setup.exe");
    // Deny writes and deletion while validating and starting the exact file.
    let mut file = OpenOptions::new().read(true).share_mode(1).open(&installer)?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    if !format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(expected) {
        return Err(io::Error::other("FPS setup SHA-256 mismatch"));
    }
    let wide = |path: &Path| path.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let path = wide(&installer);
    let working_dir = wide(directory);
    let mut launch = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(path.as_ptr()),
        lpParameters: w!("/VERYSILENT /SUPPRESSMSGBOXES /NORESTART"),
        lpDirectory: PCWSTR(working_dir.as_ptr()),
        nShow: 0,
        ..Default::default()
    };
    let launch_result = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
            .ok().map_err(io::Error::other)?;
        let result = ShellExecuteExW(&mut launch);
        CoUninitialize();
        result
    };
    launch_result.map_err(io::Error::other)?;
    if launch.hProcess.is_invalid() { return Err(io::Error::other("FPS setup did not start")); }
    let result = unsafe {
        let mut code = 1;
        let waited = WaitForSingleObject(launch.hProcess, INFINITE);
        let result = GetExitCodeProcess(launch.hProcess, &mut code);
        let _ = CloseHandle(launch.hProcess);
        if waited == WAIT_OBJECT_0 && result.is_ok() && code == 0 && installed() {
            Ok(())
        } else {
            Err(io::Error::other(format!("FPS setup exited with {code}")))
        }
    };
    drop(file);
    result
}

#[test]
#[ignore = "requires the installed Window Island FPS service"]
fn fps_service_answers_current_session() {
    assert!(installed());
    fps(std::process::id()).expect("query Window Island FPS from a regular process");
}
