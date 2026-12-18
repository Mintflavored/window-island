mod dxgi_fps;

use std::{io::{self, Read, Write}, time::Duration};

fn main() -> io::Result<()> {
    let pid = std::env::args().nth(1).and_then(|arg| arg.parse::<u32>().ok())
        .filter(|&pid| pid != 0).ok_or(io::ErrorKind::InvalidInput)?;
    io::stdin().read_exact(&mut [0])?;
    let capture = dxgi_fps::Capture::start(pid)?;
    let (closed, stop) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = io::stdin().read(&mut [0]);
        let _ = closed.send(());
    });
    let mut output = io::stdout().lock();
    writeln!(output, "Application,ProcessID,SwapChainAddress,MsBetweenPresents")?;
    while matches!(stop.recv_timeout(Duration::from_secs(1)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
        if let Some(fps) = capture.sample().filter(|&fps| fps > 0.0) {
            writeln!(output, "DXGI,{pid},0x1,{:.6}", 1000.0 / fps)?;
            output.flush()?;
        }
    }
    Ok(())
}
