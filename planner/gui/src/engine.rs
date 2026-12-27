//! Runs ezmv.ps1, which does the real work. The script is part of this
//! program and is handed to PowerShell through its standard input, so there is
//! no file that another program could change on the way.

use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

const SCRIPT: &str = include_str!("../../../ezmv.ps1");

/// What to run.
#[derive(Debug, Clone, PartialEq)]
pub enum Task {
    Move {
        target: String,
        give_gb: i64,
        staging: Option<String>,
    },
    /// Finish a run that was interrupted.
    Continue,
}

/// A run in progress.
pub trait Job {
    /// Everything printed so far, and whether it ended (true = success).
    fn poll(&mut self) -> (String, Option<bool>);
}

pub type Engine = Box<dyn Fn(&Task) -> Result<Box<dyn Job>, String>>;

/// Where a run is, worked out from what ezmv.ps1 printed.
#[derive(Debug, Default, PartialEq)]
pub struct Progress {
    pub step: u32,
    pub steps: u32,
    /// Why it stopped.
    pub stopped: Option<String>,
    /// Where the files are, after it stopped.
    pub state: Option<String>,
}

impl Progress {
    pub fn read(output: &str) -> Self {
        let mut p = Progress::default();
        for line in output.lines().map(str::trim) {
            if let Some(rest) = line.strip_prefix("==> Step ") {
                let numbers = rest.split(':').next().unwrap_or_default();
                if let Some((step, steps)) = numbers.split_once('/') {
                    if let (Ok(step), Ok(steps)) = (step.parse(), steps.trim().parse()) {
                        (p.step, p.steps) = (step, steps);
                    }
                }
            } else if let Some(rest) = line.strip_prefix("STOPPED: ") {
                p.stopped = Some(rest.into());
            } else if let Some(rest) = line.strip_prefix("Current state: ") {
                p.state = Some(rest.into());
            }
        }
        p
    }
}

/// The PowerShell command for a task. It must not contain double quotes.
fn command_line(task: &Task) -> Result<String, String> {
    let arguments = match task {
        Task::Continue => "-Yes".to_string(),
        Task::Move {
            target,
            give_gb,
            staging,
        } => {
            let letter = |l: &str| l.len() == 1 && l.as_bytes()[0].is_ascii_alphabetic();
            let staging_ok = staging.as_ref().is_none_or(|l| letter(l));
            if !letter(target) || !staging_ok || *give_gb < 1 {
                return Err("The choices do not make sense.".into());
            }
            let staging = staging.as_ref().map_or(String::new(), |l| {
                format!(" -StagingPath {l}:\\ezmv-staging")
            });
            format!("-Yes -Target {target} -GiveGB {give_gb}{staging}")
        }
    };
    // The lock lives as long as the run, even if this window is gone.
    Ok(format!(
        "$lock = New-Object Threading.Mutex($false, 'Global\\ezmv-run')
         try {{ $free = $lock.WaitOne(0) }} catch [Threading.AbandonedMutexException] {{ $free = $true }}
         if (-not $free) {{ Write-Host 'STOPPED: ezmv is already running.'; exit 1 }}
         $script = [scriptblock]::Create(@($input) -join [Environment]::NewLine)
         & $script {arguments}
         exit $LASTEXITCODE"
    ))
}

struct Process {
    child: Child,
    output: PathBuf,
}

/// Starts ezmv.ps1 without a window. Its output goes to a file and not to a
/// pipe, so the run does not break if this program is killed.
pub fn start(task: &Task) -> Result<Box<dyn Job>, String> {
    if !cfg!(windows) {
        return Err("This only works on Windows.".into());
    }
    let command_line = command_line(task)?;
    let time = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis());
    let name = format!("ezmv-ui-{}-{time}.log", std::process::id());
    let output = std::env::temp_dir().join(name);
    let file = File::create_new(&output).map_err(|e| format!("{}: {e}", output.display()))?;
    let errors = file.try_clone().map_err(|e| e.to_string())?;

    let mut command: Command = ezmv_plan::collect::powershell();
    let mut child = command
        .args(["-ExecutionPolicy", "Bypass", "-Command", &command_line])
        .stdin(Stdio::piped())
        .stdout(file)
        .stderr(errors)
        .spawn()
        .map_err(|e| format!("Could not start PowerShell: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("PowerShell has no input")?;
    // in the background, because it waits until PowerShell reads
    std::thread::spawn(move || {
        use std::io::Write;
        let _ = stdin.write_all(SCRIPT.as_bytes());
    });
    Ok(Box::new(Process { child, output }))
}

impl Job for Process {
    fn poll(&mut self) -> (String, Option<bool>) {
        // the exit is checked first, so the text read after it is complete
        let ended = match self.child.try_wait() {
            Ok(None) => None,
            Ok(Some(status)) => Some(status.success()),
            Err(_) => Some(false),
        };
        let bytes = std::fs::read(&self.output).unwrap_or_default();
        (String::from_utf8_lossy(&bytes).into_owned(), ended)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_survives_the_way_to_powershell() {
        // Windows PowerShell reads its input in an old code page
        assert!(SCRIPT.is_ascii());
        assert!(SCRIPT.contains("$EzmvVersion"));
    }

    #[test]
    fn command_lines() {
        let task = |target: &str, give_gb, staging: Option<&str>| Task::Move {
            target: target.into(),
            give_gb,
            staging: staging.map(String::from),
        };
        let line = command_line(&task("C", 12, Some("E"))).unwrap();
        assert!(line.contains("-Yes -Target C -GiveGB 12 -StagingPath E:\\ezmv-staging\n"));
        assert!(!line.contains('"'));
        assert!(!command_line(&task("C", 12, None))
            .unwrap()
            .contains("Staging"));
        assert!(!command_line(&Task::Continue).unwrap().contains("-Target"));
        assert!(command_line(&task("C; x", 12, None)).is_err());
        assert!(command_line(&task("C", 0, None)).is_err());
        assert!(command_line(&task("C", 12, Some("E:"))).is_err());
    }

    #[test]
    fn progress() {
        assert_eq!(Progress::read(""), Progress::default());
        let p = Progress::read("x\r\n==> Step 1/10: shrinking D:\r\n==> Step 3/10: copying\r\n");
        assert_eq!((p.step, p.steps, p.stopped), (3, 10, None));
        let p = Progress::read(
            "==> Step 4/10: x\n==> Final sync: y\nSTOPPED: no\n\nCurrent state: safe: D:\n",
        );
        assert_eq!(p.step, 4);
        assert_eq!(p.stopped.as_deref(), Some("no"));
        assert_eq!(p.state.as_deref(), Some("safe: D:"));
    }
}
