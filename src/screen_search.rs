use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{
    ffi::c_void,
    io::{Read, Write},
    net::TcpListener,
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    ptr::null_mut,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use winit::event_loop::EventLoopProxy;

use crate::{screen_ocr::{self, LanguageChoice}, screen_translation};
type H = *mut c_void;

#[derive(Clone, Copy)]
pub enum Mode {
    Lens,
    Text(LanguageChoice),
    Translate(TranslationMode),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TranslationMode {
    Once,
    Area,
    Monitor,
}

pub enum Event {
    Status(String),
    CopyText(String),
    ClearStatus,
}

impl From<&str> for Event {
    fn from(message: &str) -> Self {
        Self::Status(message.to_owned())
    }
}
#[link(name = "user32")]
extern "system" {
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn OpenClipboard(owner: H) -> i32;
    fn GetClipboardData(format: u32) -> H;
    fn CloseClipboard() -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GlobalLock(memory: H) -> H;
    fn GlobalUnlock(memory: H) -> i32;
    fn GlobalSize(memory: H) -> usize;
}
fn read_u16(data: &[u8], index: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        data.get(index..index + 2)?.try_into().ok()?,
    ))
}
fn read_u32(data: &[u8], index: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(index..index + 4)?.try_into().ok()?,
    ))
}
fn dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    let header = read_u32(dib, 0)? as usize;
    if !matches!(header, 40 | 108 | 124) || dib.len() < header {
        return None;
    }
    let bits = read_u16(dib, 14)? as usize;
    if !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32) {
        return None;
    }
    let compression = read_u32(dib, 16)?;
    if !matches!(compression, 0 | 3 | 6) {
        return None;
    }
    let colors = read_u32(dib, 32)? as usize;
    let palette = if colors > 0 {
        colors
    } else if bits <= 8 {
        1usize << bits
    } else {
        0
    };
    let masks = if header == 40 && compression == 3 {
        12
    } else if header == 40 && compression == 6 {
        16
    } else {
        0
    };
    let offset = 14usize
        .checked_add(header)?
        .checked_add(masks)?
        .checked_add(palette.checked_mul(4)?)?;
    let length = 14usize.checked_add(dib.len())?;
    if offset >= length || length > u32::MAX as usize {
        return None;
    }
    let mut output = Vec::with_capacity(length);
    output.extend_from_slice(b"BM");
    output.extend_from_slice(&(length as u32).to_le_bytes());
    output.extend_from_slice(&[0; 4]);
    output.extend_from_slice(&(offset as u32).to_le_bytes());
    output.extend_from_slice(dib);
    Some(output)
}
fn clipboard_image() -> Option<Vec<u8>> {
    unsafe {
        if IsClipboardFormatAvailable(8) == 0 || OpenClipboard(null_mut()) == 0 {
            return None;
        }
        let memory = GetClipboardData(8);
        let size = if memory.is_null() {
            0
        } else {
            GlobalSize(memory)
        };
        let data = if size > 0 && size <= 64 * 1024 * 1024 {
            let pointer = GlobalLock(memory);
            if pointer.is_null() {
                None
            } else {
                let bytes = std::slice::from_raw_parts(pointer as *const u8, size).to_vec();
                GlobalUnlock(memory);
                Some(bytes)
            }
        } else {
            None
        };
        CloseClipboard();
        let bmp = dib_to_bmp(&data?)?;
        let image = skia_safe::Image::from_encoded(skia_safe::Data::new_copy(&bmp))?;
        image
            .encode(None, skia_safe::EncodedImageFormat::PNG, None)
            .map(|data| data.as_bytes().to_vec())
    }
}
pub(super) fn powershell_script(script: &str) -> Option<Command> {
    let script = script.trim_start_matches('\u{feff}');
    let root = std::env::var_os("SystemRoot")?;
    let mut command = Command::new(
        std::path::PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe"),
    );
    command.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-STA"])
        .creation_flags(0x0800_0000);
    if script.encode_utf16().count() > 11_000 {
        // Keep the command line below the Windows limit for larger embedded scripts.
        let encoded = STANDARD.encode(script);
        let launcher = format!(
            "& ([ScriptBlock]::Create([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded}'))))"
        );
        command.args(["-Command", &launcher]);
    } else {
        let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        command.args(["-EncodedCommand", &STANDARD.encode(bytes)]);
    }
    Some(command)
}

fn launch_selection(mode: Mode) -> Result<Child, &'static str> {
    let script = include_str!("../assets/screen_selection.ps1").trim_start_matches('\u{feff}');
    let script = match mode {
        Mode::Lens => std::borrow::Cow::Borrowed(script),
        Mode::Text(_) => std::borrow::Cow::Owned(format!("& {{\n{script}\n}} -ReturnImage")),
        Mode::Translate(mode) => {
            let args = match mode {
                TranslationMode::Once => "-ReturnImage -IncludeBounds",
                TranslationMode::Area => "-BoundsOnly",
                TranslationMode::Monitor => "-BoundsOnly -PickMonitor",
            };
            std::borrow::Cow::Owned(format!("& {{\n{script}\n}} {args}"))
        }
    };
    powershell_script(&script).ok_or("Не удалось открыть выделение экрана")?
    .stdin(Stdio::null())
    .stdout(match mode {
        Mode::Lens => Stdio::null(),
        Mode::Text(_) | Mode::Translate(_) => Stdio::piped(),
    })
    .stderr(Stdio::null())
    .spawn()
    .map_err(|_| "Не удалось открыть выделение экрана")
}
fn browser_upload(image: &[u8]) -> Result<(), &'static str> {
    let mut random = [0u8; 24];
    getrandom::fill(&mut random).map_err(|_| "Не удалось подготовить поиск")?;
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(random);
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|_| "Не удалось открыть поиск")?;
    listener
        .set_nonblocking(true)
        .map_err(|_| "Не удалось открыть поиск")?;
    let port = listener
        .local_addr()
        .map_err(|_| "Не удалось открыть поиск")?
        .port();
    let url = format!("http://127.0.0.1:{}/{}", port, token);
    crate::spotify::open_browser(&url).map_err(|_| "Не удалось открыть браузер")?;
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut request = [0u8; 2048];
                let n = stream.read(&mut request).unwrap_or(0);
                let line = std::str::from_utf8(&request[..n])
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or("");
                if line.split_whitespace().take(2).collect::<Vec<_>>()
                    != ["GET", &format!("/{}", token)]
                {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
                let encoded = STANDARD.encode(image);
                let html = format!(
                    r#"<!doctype html><meta charset="utf-8"><title>Поиск изображения</title><p>Открываем Google Lens…</p><form id="search" action="https://lens.google.com/v3/upload" method="post" enctype="multipart/form-data"><input id="image" name="encoded_image" type="file"></form><script>const b=atob('{}');const a=new Uint8Array(b.length);for(let i=0;i<b.length;i++)a[i]=b.charCodeAt(i);const d=new DataTransfer();d.items.add(new File([a],'selection.png',{{type:'image/png'}}));document.getElementById('image').files=d.files;document.getElementById('search').submit();</script>"#,
                    encoded
                );
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", html.len());
                stream
                    .write_all(response.as_bytes())
                    .and_then(|_| stream.write_all(html.as_bytes()))
                    .map_err(|_| "Не удалось передать изображение браузеру")?;
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50))
            }
            Err(_) => return Err("Не удалось открыть поиск"),
        }
    }
    Err("Браузер не открыл поиск")
}
pub fn start(mode: Mode, proxy: EventLoopProxy<()>, tx: Sender<Event>, busy: Arc<AtomicBool>) {
    if busy.swap(true, Ordering::AcqRel) {
        return;
    }
    thread::spawn(move || {
        let report = |message: &str| {
            let _ = tx.send(message.into());
            let _ = proxy.send_event(());
        };
        report(if matches!(mode, Mode::Translate(TranslationMode::Monitor)) {
            "Кликни по монитору · Esc — отмена"
        } else {
            "Выдели область · Esc — отмена"
        });
        let mut selection = match launch_selection(mode) {
            Ok(child) => child,
            Err(error) => {
                report(error);
                busy.store(false, Ordering::Release);
                return;
            }
        };
        // Read while the child runs so large selections can drain the pipe.
        let output = selection.stdout.take().map(|stdout| thread::spawn(move || {
            const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
            let mut image = Vec::new();
            stdout.take(MAX_IMAGE_BYTES + 1).read_to_end(&mut image).ok()?;
            (!image.is_empty() && image.len() as u64 <= MAX_IMAGE_BYTES).then_some(image)
        }));
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match selection.try_wait() {
                Ok(Some(status)) if status.success() => {
                    match mode {
                        Mode::Lens => match clipboard_image() {
                            Some(image) => {
                                report("Открываем Google Lens…");
                                match browser_upload(&image) {
                                    Ok(()) => report("Поиск открыт в браузере"),
                                    Err(error) => report(error),
                                }
                            }
                            None => report("Изображение не получено"),
                        },
                        Mode::Text(_) | Mode::Translate(_) => {
                            let image = output.and_then(|reader| reader.join().ok().flatten());
                            let event = if let Some(image) = image {
                                report("Распознаём текст…");
                                match mode {
                                    Mode::Text(language) => screen_ocr::recognize(&image, language)
                                        .map(Event::CopyText)
                                        .unwrap_or_else(Event::from),
                                    Mode::Translate(mode) => {
                                        let result = if mode == TranslationMode::Once {
                                            screen_translation::show(&image, report)
                                        } else {
                                            screen_translation::show_live(&image, mode, report)
                                        };
                                        result.map(|()| Event::ClearStatus).unwrap_or_else(Event::from)
                                    }
                                    Mode::Lens => unreachable!(),
                                }
                            } else {
                                "Изображение не получено".into()
                            };
                            let _ = tx.send(event);
                            let _ = proxy.send_event(());
                        }
                    }
                    break;
                }
                Ok(Some(status)) if status.code() == Some(2) => {
                    report("Выделение отменено");
                    break;
                }
                Ok(Some(_)) | Err(_) => {
                    report("Не удалось выделить область");
                    break;
                }
                Ok(None) if Instant::now() >= deadline => {
                    let _ = selection.kill();
                    let _ = selection.wait();
                    report("Время выделения истекло");
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(50)),
            }
        }
        busy.store(false, Ordering::Release);
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipboard_bitmap_decodes_and_encodes_as_png() {
        let mut dib = vec![0u8; 44];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1i32.to_le_bytes());
        dib[8..12].copy_from_slice(&1i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib[40..44].copy_from_slice(&[0, 0, 255, 255]);
        let bmp = dib_to_bmp(&dib).unwrap();
        let image = skia_safe::Image::from_encoded(skia_safe::Data::new_copy(&bmp)).unwrap();
        let png = image
            .encode(None, skia_safe::EncodedImageFormat::PNG, None)
            .unwrap();
        assert!(png.as_bytes().starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn validates_clipboard_dib_headers() {
        assert!(dib_to_bmp(&[0; 12]).is_none());
        let mut dib = vec![0u8; 44];
        dib[..4].copy_from_slice(&40u32.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        let bmp = dib_to_bmp(&dib).unwrap();
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(read_u32(&bmp, 10), Some(54));
    }
}

#[cfg(test)]
pub(crate) fn benchmark_image_upload(png: &[u8]) {
    let image = skia_safe::Image::from_encoded(skia_safe::Data::new_copy(png)).unwrap();
    let bytes = image.encode(None, skia_safe::EncodedImageFormat::PNG, None).unwrap();
    std::hint::black_box(STANDARD.encode(bytes.as_bytes()));
}
