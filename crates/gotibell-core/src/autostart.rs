//! The XDG autostart entry.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use ashpd::desktop::background::Background;

use crate::APP_ID;
use crate::config::{Paths, remove_if_present, write_atomic};

pub fn file_path(paths: &Paths) -> PathBuf {
    paths.autostart_dir().join(format!("{APP_ID}.desktop"))
}

/// Enables autostart for the running executable, or disables it.
pub fn set(paths: &Paths, enabled: bool) -> io::Result<()> {
    if enabled {
        write(paths, &installed_path(std::env::current_exe()?))
    } else {
        remove(paths)
    }
}

/// Asks the desktop to start the Flatpak at login, or to stop doing so. A
/// sandbox cannot write the entry itself. May wait for an answer by the user.
pub(crate) async fn set_by_portal(enabled: bool) -> Result<(), String> {
    let allowed = Background::request()
        .reason("Shows new messages from your Gotify server")
        .auto_start(enabled)
        .command(["gotibell-kde", "--background"])
        .send()
        .await
        .and_then(|request| request.response())
        .map_err(|e| e.to_string())?
        .auto_start();
    if enabled && !allowed {
        return Err("the desktop did not allow it".to_owned());
    }
    Ok(())
}

/// Linux appends " (deleted)" when an upgrade replaced the running binary.
fn installed_path(exe: PathBuf) -> PathBuf {
    match exe.as_os_str().as_bytes().strip_suffix(b" (deleted)") {
        Some(path) => OsString::from_vec(path.to_vec()).into(),
        None => exe,
    }
}

/// Writes the entry that starts `exe --background` at login.
pub fn write(paths: &Paths, exe: &Path) -> io::Result<()> {
    let exe = exe
        .to_str()
        .filter(|s| !s.chars().any(char::is_control) && !s.contains('='))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the program path cannot be used in a desktop entry",
            )
        })?;
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Gotibell\nIcon={APP_ID}\n\
         Exec={} --background\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        quote_exec(exe)
    );
    write_atomic(&file_path(paths), entry.as_bytes())
}

pub fn remove(paths: &Paths) -> io::Result<()> {
    remove_if_present(&file_path(paths))
}

/// Quotes one `Exec` argument as the Desktop Entry Specification requires.
fn quote_exec(arg: &str) -> String {
    const RESERVED: &str = " \"'\\><~|&;$*?#()`";
    let quoted = if arg.chars().any(|c| RESERVED.contains(c)) {
        let mut out = String::from("\"");
        for c in arg.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
        out
    } else {
        arg.to_owned()
    };
    // Field codes, then the escaping that applies to every string value.
    quoted.replace('%', "%%").replace('\\', "\\\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgraded_binary_keeps_its_path() {
        for (current, installed) in [
            ("/usr/bin/gotibell-kde (deleted)", "/usr/bin/gotibell-kde"),
            ("/usr/bin/gotibell-kde", "/usr/bin/gotibell-kde"),
            ("/a (deleted)/x", "/a (deleted)/x"),
        ] {
            assert_eq!(installed_path(current.into()), Path::new(installed));
        }
    }

    #[test]
    fn exec_quoting() {
        assert_eq!(quote_exec("/usr/bin/gotibell-kde"), "/usr/bin/gotibell-kde");
        assert_eq!(quote_exec("/a b/x"), "\"/a b/x\"");
        assert_eq!(quote_exec("/a$b"), r#""/a\\$b""#);
        assert_eq!(quote_exec("/a\\b"), r#""/a\\\\b""#);
        assert_eq!(quote_exec("/100%"), "/100%%");
    }

    #[test]
    fn write_and_remove() {
        let dir = std::env::temp_dir().join(format!("gotibell-autostart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::new(dir.join("c"), dir.join("s"), dir.join("a"));
        write(&paths, Path::new("/opt/my apps/gotibell-kde")).unwrap();
        let text = std::fs::read_to_string(file_path(&paths)).unwrap();
        assert!(text.contains("\nExec=\"/opt/my apps/gotibell-kde\" --background\n"));
        assert!(file_path(&paths).ends_with("a/io.github.reanz1.gotibell.desktop"));
        assert!(write(&paths, Path::new("/a\nExec=evil")).is_err());
        remove(&paths).unwrap();
        remove(&paths).unwrap();
        assert!(!file_path(&paths).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
