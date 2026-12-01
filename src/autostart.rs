use std::{ffi::OsString, io, path::PathBuf};

use winreg::{enums::{HKEY_CURRENT_USER, KEY_SET_VALUE}, RegKey};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "Window Island";

fn installed_executable() -> io::Result<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|local| PathBuf::from(local).join("WindowIsland").join("window-island.exe"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is unavailable"))
}

fn command(path: &std::path::Path) -> OsString {
    let mut command = OsString::from("\"");
    command.push(path);
    command.push("\"");
    command
}

pub fn enabled() -> bool {
    let Ok(path) = installed_executable() else { return false };
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|key| key.get_value::<OsString, _>(VALUE_NAME))
        .is_ok_and(|value| value == command(&path))
}

pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let path = installed_executable()?;
        if !path.metadata()?.is_file() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "Installed executable is unavailable"));
        }
        let (run, _) = user.create_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)?;
        return run.set_value(VALUE_NAME, &command(&path));
    }

    match user.open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)
        .and_then(|run| run.delete_value(VALUE_NAME))
    {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
