//! Reads the state of this computer. Nothing in here writes anything: the
//! two PowerShell queries only use Get- commands (plus a refresh of Windows'
//! own disk list), and the folder walk only lists names.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::de::DeserializeOwned;

use crate::model::*;
use crate::plan;

const LAYOUT_QUERY: &str = include_str!("layout.ps1");
const DETAILS_QUERY: &str = include_str!("details.ps1");

/// Reads everything a plan needs. `staging` is a path from
/// [`normalize_staging`].
pub fn collect(target: &str, staging: Option<&str>) -> Result<Snapshot, String> {
    let layout: Layout = query(LAYOUT_QUERY, &[("EZMV_TARGET", target)])?;
    // Without a usable data drive the plan stops there and says why.
    let donor = match plan::find_drives(&layout) {
        Ok(drives) => drives.donor.letter.clone(),
        Err(_) => {
            return Ok(Snapshot {
                layout,
                details: None,
            })
        }
    };

    let pid = std::process::id().to_string();
    let mut vars = vec![
        ("EZMV_PID", pid.as_str()),
        ("EZMV_TARGET", target),
        ("EZMV_DONOR", donor.as_str()),
    ];
    if let Some(path) = staging {
        vars.push(("EZMV_STAGING", &path[..1]));
    }
    let mut details: Details = query(DETAILS_QUERY, &vars)?;
    (details.links, details.unreadable_folders) = find_links(Path::new(&format!(r"\\?\{donor}:\")));
    details.planner_on_donor = [std::env::current_exe(), std::env::current_dir()]
        .iter()
        .flatten()
        .any(|path| is_on_drive(&path.to_string_lossy(), &donor));
    details.staging = staging.map(|path| Staging {
        path: path.into(),
        through_link: through_link(Path::new(path)),
        in_use: in_use(Path::new(path)),
    });
    Ok(Snapshot {
        layout,
        details: Some(details),
    })
}

/// Whether a path like `D:\x` or `\\?\D:\x` is on the drive.
fn is_on_drive(path: &str, letter: &str) -> bool {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    path.get(..2)
        .is_some_and(|p| p.eq_ignore_ascii_case(&format!("{letter}:")))
}

/// Windows PowerShell 5.1 without a window or profile. The full path is used,
/// so a program of the same name elsewhere is never started.
pub fn powershell() -> Command {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let exe = PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut command = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .args(["-NoProfile", "-NonInteractive"])
        // When started from PowerShell 7 this points to modules that Windows
        // PowerShell cannot load.
        .env_remove("PSModulePath");
    command
}

fn query<T: DeserializeOwned>(script: &str, vars: &[(&str, &str)]) -> Result<T, String> {
    let output = powershell()
        .args(["-ExecutionPolicy", "RemoteSigned", "-Command", script])
        .env_remove("EZMV_STAGING")
        .envs(vars.iter().copied())
        .output()
        .map_err(|e| format!("Could not start Windows PowerShell: {e}"))?;
    parse_answer(&output.stdout).map_err(|e| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        format!("{e}\n{}", stderr.trim()).trim_end().to_string()
    })
}

/// Parses the JSON of a query, or returns the error it reported.
fn parse_answer<T: DeserializeOwned>(stdout: &[u8]) -> Result<T, String> {
    let answer: serde_json::Value = serde_json::from_slice(stdout)
        .map_err(|e| format!("Windows PowerShell gave an answer that is not JSON: {e}"))?;
    if answer["NotAdmin"] == true {
        return Err("Administrator rights are needed to read the disk layout. \
                    Open Terminal or PowerShell with \"Run as administrator\" and try again."
            .into());
    }
    if let Some(message) = answer["Error"].as_str() {
        return Err(message.trim().to_string());
    }
    serde_json::from_value(answer).map_err(|e| format!("Unexpected answer from Windows: {e}"))
}

/// Turns user input into a clean staging folder path. A bare drive (`E:`)
/// means a folder named `ezmv-staging` on it, as in ezmv.ps1.
pub fn normalize_staging(raw: &str) -> Result<String, String> {
    let path = raw.trim().replace('/', r"\");
    let b = path.as_bytes();
    let bad =
        || "--staging-path must be a full folder path on a local drive, like E:\\ezmv-staging.";
    if b.len() < 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
        return Err(bad().into());
    }
    if b.len() > 2 && b[2] != b'\\' {
        return Err(bad().into());
    }
    let parts: Vec<&str> = path[2..].split('\\').filter(|p| !p.is_empty()).collect();
    if parts.iter().any(|p| *p == "." || *p == "..") {
        return Err(bad().into());
    }
    if parts.is_empty() {
        return Ok(format!(r"{}\ezmv-staging", &path[..2]));
    }
    Ok(format!(r"{}\{}", &path[..2], parts.join(r"\")))
}

#[cfg(windows)]
fn is_link(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

#[cfg(windows)]
fn is_folder_entry(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0
}

#[cfg(not(windows))]
fn is_folder_entry(meta: &fs::Metadata) -> bool {
    meta.is_dir() || meta.file_type().is_symlink()
}

/// Lists the folder links under `root` without following them, and counts
/// the folders that could not be opened.
fn find_links(root: &Path) -> (Vec<String>, usize) {
    let mut links = Vec::new();
    let mut unreadable = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            unreadable += 1;
            continue;
        };
        for entry in entries {
            // on Windows this is the entry itself, never what a link points to
            let Ok((entry, meta)) = entry.and_then(|e| e.metadata().map(|m| (e, m))) else {
                unreadable += 1;
                continue;
            };
            if !is_folder_entry(&meta) {
                continue;
            }
            let name = entry.file_name();
            let system = ["System Volume Information", "$RECYCLE.BIN"]
                .iter()
                .any(|s| name.eq_ignore_ascii_case(s));
            if dir == root && system {
                continue;
            }
            let path = entry.path();
            if is_link(&meta) {
                let relative = path.strip_prefix(root).unwrap_or(&path);
                links.push(relative.to_string_lossy().into_owned());
            } else {
                stack.push(path);
            }
        }
    }
    links.sort();
    (links, unreadable)
}

fn through_link(path: &Path) -> bool {
    path.ancestors()
        .filter(|p| p.parent().is_some()) // not the drive itself
        .any(|p| fs::symlink_metadata(p).is_ok_and(|m| is_link(&m)))
}

/// True when the folder exists and is not an empty folder.
fn in_use(path: &Path) -> bool {
    match fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_some(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_are_safe_to_pass_as_an_argument() {
        for script in [LAYOUT_QUERY, DETAILS_QUERY] {
            let code: Vec<&str> = script.lines().filter(|l| !l.starts_with('#')).collect();
            assert!(!code.join("\n").contains('"'));
            // Windows allows 32767 characters for a whole command line
            assert!(script.len() < 20_000);
        }
    }

    #[test]
    fn staging_paths() {
        let ok = |s: &str| normalize_staging(s).unwrap();
        assert_eq!(ok("E:"), r"E:\ezmv-staging");
        assert_eq!(ok(r" E:\ "), r"E:\ezmv-staging");
        assert_eq!(ok(r"E:\my copy\"), r"E:\my copy");
        assert_eq!(ok("E:/a/b"), r"E:\a\b");
        for bad in [
            "",
            "E",
            "E:folder",
            r"\\server\share",
            r"E:\a\..\b",
            "folder",
            "é:",
        ] {
            assert!(normalize_staging(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn drives_of_paths() {
        assert!(is_on_drive(r"d:\ezmv", "D"));
        assert!(is_on_drive(r"\\?\D:\ezmv", "D"));
        assert!(!is_on_drive(r"C:\D:", "D"));
        assert!(!is_on_drive(r"\\server\d", "D"));
    }

    #[test]
    fn answers() {
        let e = parse_answer::<Layout>(br#"{"Error":"No MSFT_Partition objects found"}"#);
        assert_eq!(e.unwrap_err(), "No MSFT_Partition objects found");
        let e = parse_answer::<Layout>(br#"{"NotAdmin":true}"#);
        assert!(e.unwrap_err().contains("Administrator"));
        assert!(parse_answer::<Layout>(b"").is_err());
        assert!(parse_answer::<Layout>(b"{}").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_listed_and_not_followed() {
        let root = std::env::temp_dir().join(format!("ezmv-plan-test-{}", std::process::id()));
        let outside = root.join("outside");
        let data = root.join("data");
        fs::create_dir_all(data.join("sub/deep")).unwrap();
        fs::create_dir_all(data.join("$RECYCLE.BIN")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, outside.join("inner")).unwrap();
        std::os::unix::fs::symlink(&outside, data.join("sub/link")).unwrap();
        std::os::unix::fs::symlink(&outside, data.join("$RECYCLE.BIN/link")).unwrap();

        let found = find_links(&data);
        let linked = through_link(&data.join("sub/link/new"));
        let plain = through_link(&data.join("sub/new"));
        let used = (
            in_use(&data),
            in_use(&data.join("sub/deep")),
            in_use(&data.join("none")),
        );
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(found, (vec!["sub/link".to_string()], 0));
        assert!(linked && !plain);
        assert_eq!(used, (true, false, false));
    }
}
