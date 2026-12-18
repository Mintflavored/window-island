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
const SERVICE_UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\WindowIsland.FpsCollector_is1";

#[link(name = "kernel32")]
extern "system" {
    fn PeekNamedPipe(pipe: HANDLE, buffer: *mut std::ffi::c_void, length: u32,
        read: *mut u32, available: *mut u32, left: *mut u32) -> i32;
}

pub(super) fn installed() -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(SERVICE_KEY).is_ok()
}

pub(super) fn setup_available() -> bool {
    option_env!("WINDOW_ISLAND_FPS_SETUP_SHA256").is_some()
        && (!installed() || !winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(SERVICE_UNINSTALL, winreg::enums::KEY_READ | winreg::enums::KEY_WOW64_64KEY)
            .and_then(|key| key.get_value::<String, _>("DisplayVersion"))
            .is_ok_and(|version| version == "1.1.0"))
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
#[ignore = "requires permission to trace DXGI and opens a visible Direct3D test window"]
fn fps_measures_presenting_window() {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::{
        application::ApplicationHandler, dpi::PhysicalSize, event::WindowEvent,
        event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
        platform::windows::{EventLoopBuilderExtWindows, WindowAttributesExtWindows},
        window::{Window, WindowAttributes, WindowId},
    };

    #[derive(Default)]
    struct Probe {
        window: Option<Window>,
        gpu: Option<super::gpu_renderer::D3dGpu>,
        capture: Option<super::dxgi_fps::Capture>,
        started: Option<Instant>,
        measured: Option<f64>,
        keep_open: bool,
    }

    impl ApplicationHandler for Probe {
        fn resumed(&mut self, el: &ActiveEventLoop) {
            let attrs = WindowAttributes::default().with_title("Window Island · FPS test")
                .with_inner_size(PhysicalSize::new(220, 100))
                .with_no_redirection_bitmap(true);
            let window = el.create_window(attrs).unwrap();
            let RawWindowHandle::Win32(handle) = window.window_handle().unwrap().as_raw() else {
                panic!("expected a Win32 window");
            };
            self.gpu = Some(super::gpu_renderer::D3dGpu::new(handle.hwnd.get() as _, 220, 100).unwrap());
            self.window = Some(window);
            self.started = Some(Instant::now());
            self.capture = Some(super::dxgi_fps::Capture::start(std::process::id()).unwrap());
        }

        fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
            if event == WindowEvent::CloseRequested {
                el.exit();
            }
        }

        fn about_to_wait(&mut self, el: &ActiveEventLoop) {
            let Some(started) = self.started else { return };
            let elapsed = started.elapsed();
            let gpu = self.gpu.as_mut().unwrap();
            let gray = 30 + (elapsed.as_millis() / 16 % 24) as u8 * 4;
            gpu.canvas().clear(skia_safe::Color::from_rgb(gray, gray, gray));
            gpu.present().unwrap();
            if self.measured.is_none() && elapsed >= Duration::from_secs(2) {
                self.measured = self.capture.as_ref().and_then(super::dxgi_fps::Capture::sample);
            }
            if (self.measured.is_some() && !self.keep_open) || elapsed >= Duration::from_secs(8) {
                el.exit();
            } else {
                el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(16)));
            }
        }
    }

    let mut probe = Probe {
        keep_open: std::env::var_os("WINDOW_ISLAND_FPS_KEEP_FIXTURE").is_some(),
        ..Default::default()
    };
    EventLoop::builder().with_any_thread(true).build().unwrap().run_app(&mut probe).unwrap();
    let measured = probe.measured.expect("the visible Direct3D window should produce FPS");
    assert!((10.0..=140.0).contains(&measured), "unexpected FPS: {measured:.1}");
    eprintln!("Measured {measured:.1} FPS from live Direct3D presentations");
}
