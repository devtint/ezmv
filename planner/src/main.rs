use std::fmt::Write as _;
use std::io::{ErrorKind, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

use ezmv_plan::collect;
use ezmv_plan::model::Snapshot;
use ezmv_plan::plan::{self, gb, Block, Finding, Options, Report};

/// Adds a line to a string (which cannot fail).
macro_rules! line {
    ($out:expr, $($arg:tt)*) => {
        let _ = writeln!($out, $($arg)*);
    };
}

/// Shows what ezmv would do to give free space from the data drive to the
/// drive on its left. Never changes the disk.
///
/// Exit code: 0 = a plan is possible, 1 = something blocks it, 2 = error.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Drive letter that should grow (default: the Windows drive)
    #[arg(short, long, value_parser = parse_letter)]
    target: Option<String>,

    /// How many GB to move (default: 10, or less if there is less)
    #[arg(short, long)]
    give_gb: Option<i64>,

    /// Plan with the temporary copy in this folder on another NTFS drive
    #[arg(short, long)]
    staging_path: Option<String>,

    /// Plan without creating a new recovery partition
    #[arg(long)]
    no_recovery_partition: bool,

    /// Save what was detected to a JSON file (it contains folder and program names)
    #[arg(long, value_name = "FILE", conflicts_with = "from_snapshot")]
    save_snapshot: Option<PathBuf>,

    /// Plan from a saved JSON file instead of this computer
    #[arg(long, value_name = "FILE", conflicts_with_all = ["target", "staging_path"])]
    from_snapshot: Option<PathBuf>,
}

fn parse_letter(raw: &str) -> Result<String, String> {
    let letter = raw.trim().trim_end_matches('\\').trim_end_matches(':');
    if letter.len() == 1 && letter.as_bytes()[0].is_ascii_alphabetic() {
        Ok(letter.to_ascii_uppercase())
    } else {
        Err("not a drive letter".into())
    }
}

fn main() -> ExitCode {
    match run(&Args::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(message) => {
            eprintln!("ezmv-plan: {message}");
            ExitCode::from(2)
        }
    }
}

/// Returns whether a plan is possible.
fn run(args: &Args) -> Result<bool, String> {
    let snapshot = load(args)?;
    if let Some(path) = &args.save_snapshot {
        let json = serde_json::to_string_pretty(&snapshot).map_err(|e| e.to_string())?;
        std::fs::File::create_new(path)
            .and_then(|mut f| f.write_all(json.as_bytes()))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let options = Options {
        give_gb: args.give_gb,
        no_recovery_partition: args.no_recovery_partition,
    };
    let report = plan::make_plan(&snapshot, &options);
    let mut out = String::new();
    write_layout(&mut out, &snapshot);
    write_report(&mut out, &report);
    if let Some(plan) = &report.plan {
        line!(
            out,
            "\nTo do it for real, back up your data and run as administrator:"
        );
        line!(out, "  {}", ezmv_command(&snapshot, &options, plan.give_gb));
    }
    match std::io::stdout().write_all(out.as_bytes()) {
        // the reader closed early, for example  | select -first 5
        Err(e) if e.kind() != ErrorKind::BrokenPipe => return Err(e.to_string()),
        _ => {}
    }
    Ok(report.plan.is_some())
}

fn load(args: &Args) -> Result<Snapshot, String> {
    if let Some(path) = &args.from_snapshot {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        return serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()));
    }
    if !cfg!(windows) {
        return Err("reading the disk only works on Windows (use --from-snapshot here)".into());
    }
    let target = match &args.target {
        Some(letter) => letter.clone(),
        None => parse_letter(&std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()))?,
    };
    let staging = args
        .staging_path
        .as_deref()
        .map(collect::normalize_staging)
        .transpose()?;
    eprintln!("Reading the disk layout, this can take a minute...");
    collect::collect(&target, staging.as_deref())
}

fn write_layout(out: &mut String, snapshot: &Snapshot) {
    let layout = &snapshot.layout;
    let disk = &layout.disk;
    line!(
        out,
        "ezmv-plan {}: read-only, nothing is changed\n",
        env!("CARGO_PKG_VERSION")
    );
    line!(
        out,
        "Disk {} ({}, {} GB)",
        disk.number,
        disk.name,
        gb(disk.size)
    );
    line!(
        out,
        "  {:>2}  {:<6}  {:<10}  {:>10}  {:>10}",
        "#",
        "Letter",
        "Type",
        "Size GB",
        "Offset GB"
    );
    for p in &layout.partitions {
        line!(
            out,
            "  {:>2}  {:<6}  {:<10}  {:>10}  {:>10}",
            p.number,
            p.letter,
            p.kind,
            gb(p.size),
            gb(p.offset)
        );
    }
    if let (Ok(drives), Some(details)) = (plan::find_drives(layout), &snapshot.details) {
        let v = &details.donor_volume;
        line!(out, "\nTarget drive:  {}:", drives.target.letter);
        line!(
            out,
            "Data drive:    {}:  \"{}\"  {} GB, {} GB used",
            drives.donor.letter,
            v.label,
            gb(drives.donor.size),
            gb(v.size - v.free)
        );
    }
}

fn write_report(out: &mut String, report: &Report) {
    line!(out, "\nSafety checks");
    for finding in &report.findings {
        let (mark, text) = match finding {
            Finding::Ok(t) => ("  ", t),
            Finding::Warning(t) => ("! ", t),
            Finding::Blocker(t) => ("X ", t),
        };
        line!(out, "  {mark}{}", text.replace('\n', "\n    "));
    }
    let Some(plan) = &report.plan else {
        line!(out, "\nNo plan: fix the lines marked X first.");
        return;
    };
    line!(
        out,
        "\nPlan: give {} GB (possible: 1 to {} GB)",
        plan.give_gb,
        plan.max_give_gb
    );
    for (i, step) in plan.steps.iter().enumerate() {
        line!(out, "  {:>2}. {step}", i + 1);
    }
    line!(out, "\n  Before:  {}", draw(&plan.before));
    line!(out, "  After:   {}", draw(&plan.after));
    line!(out, "\n  Result:  {}", plan.result);
    line!(
        out,
        "\n  Lost in the process: restore points and shadow copies on the data drive, its"
    );
    line!(
        out,
        "  recycle bin, folder links on it, and its BitLocker encryption."
    );
}

/// `| C: 200.00 GB | Recovery 0.78 GB | D: 275.00 GB |`
fn draw(blocks: &[Block]) -> String {
    let mut text = String::from("|");
    for b in blocks {
        text.push_str(&format!(" {} {} GB |", b.name, gb(b.size)));
    }
    text
}

/// The ezmv.ps1 command that carries out this plan.
fn ezmv_command(snapshot: &Snapshot, options: &Options, give_gb: i64) -> String {
    let mut command = format!(
        "powershell -ExecutionPolicy Bypass -File .\\ezmv.ps1 -Target {} -GiveGB {give_gb}",
        snapshot.layout.target_letter
    );
    if let Some(s) = snapshot.details.as_ref().and_then(|d| d.staging.as_ref()) {
        command.push_str(&format!(" -StagingPath \"{}\"", s.path));
    }
    if options.no_recovery_partition {
        command.push_str(" -NoRecoveryPartition");
    }
    command
}
