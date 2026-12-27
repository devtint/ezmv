//! The planning rules of ezmv.ps1, as a pure function of a [`Snapshot`].
//! Sizes and plan lines must stay the same as in ezmv.ps1; the parity test
//! (tests/Test-Planner.ps1) compares the two on a virtual disk.

use crate::model::*;

const TRUSTED_OWNERS: [&str; 2] = ["S-1-5-32-544", "S-1-5-18"];
const TEMP_LETTERS: [&str; 14] = [
    "T", "S", "R", "U", "V", "W", "X", "Y", "Z", "Q", "P", "O", "N", "M",
];

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub give_gb: Option<i64>,
    pub no_recovery_partition: bool,
}

/// One finding of the safety checks.
#[derive(Debug, Clone, PartialEq)]
pub enum Finding {
    Ok(String),
    Warning(String),
    /// ezmv.ps1 would refuse to run.
    Blocker(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub give_gb: i64,
    pub max_give_gb: i64,
    pub target_new: i64,
    pub donor_shrunk: i64,
    pub donor_final: i64,
    /// Size of the new recovery partition, if one is created.
    pub recovery_size: Option<i64>,
    pub temp_letter: Option<String>,
    pub steps: Vec<String>,
    pub result: String,
    /// The target, what is in between, and the data drive.
    pub before: Vec<Block>,
    pub after: Vec<Block>,
}

/// One partition in the before and after view.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub name: String,
    pub size: i64,
}

#[derive(Debug, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// Missing when there is at least one blocker.
    pub plan: Option<Plan>,
    /// An earlier run of ezmv.ps1 is not finished and can be continued.
    pub unfinished: bool,
}

impl Report {
    fn ok(&mut self, text: impl Into<String>) {
        self.findings.push(Finding::Ok(text.into()));
    }
    fn warn(&mut self, text: impl Into<String>) {
        self.findings.push(Finding::Warning(text.into()));
    }
    fn block(&mut self, text: impl Into<String>) {
        self.findings.push(Finding::Blocker(text.into()));
    }
    pub fn blocked(&self) -> bool {
        self.findings
            .iter()
            .any(|f| matches!(f, Finding::Blocker(_)))
    }
}

/// `1234.50`-style gigabytes with a thousands separator, rounded half up.
pub fn gb(bytes: i64) -> String {
    let hundredths = (bytes as i128 * 100 + GB as i128 / 2).div_euclid(GB as i128);
    let digits = (hundredths.abs() / 100).to_string();
    let mut whole = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            whole.push(',');
        }
        whole.push(c);
    }
    let sign = if hundredths < 0 { "-" } else { "" };
    format!("{sign}{whole}.{:02}", hundredths.abs() % 100)
}

fn floor_mb(bytes: i64) -> i64 {
    bytes.div_euclid(MB) * MB
}

/// Room the files need: 3% and 512 MB on top, rounded up to a whole MB.
fn room_needed(used: i64) -> i64 {
    ((used as f64 * 1.03 + (512 * MB) as f64) / MB as f64).ceil() as i64 * MB
}

/// The target, what sits after it, and the data drive.
pub struct Drives<'a> {
    pub target: &'a Partition,
    pub between: Vec<&'a Partition>,
    pub donor: &'a Partition,
}

/// Finds the data drive: the first basic partition with a letter after the
/// target. Everything in between has to be a recovery partition.
pub fn find_drives(layout: &Layout) -> Result<Drives<'_>, String> {
    let t = &layout.target_letter;
    if layout.disk.partition_style != "GPT" {
        return Err("Only GPT disks are supported.".into());
    }
    let target = layout
        .partitions
        .iter()
        .find(|p| p.letter.eq_ignore_ascii_case(t))
        .ok_or_else(|| format!("Drive {t}: was not found on the disk."))?;

    let mut after: Vec<&Partition> = layout
        .partitions
        .iter()
        .filter(|p| p.offset > target.offset)
        .collect();
    after.sort_by_key(|p| p.offset);
    let at = after
        .iter()
        .position(|p| !p.letter.is_empty() && p.kind == "Basic")
        .ok_or_else(|| {
            format!(
                "No data drive with a letter was found after {t}: on the same disk. \
                 If the space after {t}: is free, use ezmv.ps1 with -FromFreeSpace."
            )
        })?;
    let donor = after[at];
    after.truncate(at);
    if let Some(p) = after.iter().find(|p| !p.is_recovery()) {
        return Err(format!(
            "Partition {} ({}) sits between {t}: and {}: and is not a recovery partition.",
            p.number, p.kind, donor.letter
        ));
    }
    Ok(Drives {
        target,
        between: after,
        donor,
    })
}

/// Looks at a resume file left by ezmv.ps1. A plan made in the middle of a
/// run would describe a half-moved disk, so that is a blocker.
fn check_resume_file(file: &ResumeFile, report: &mut Report) {
    if !TRUSTED_OWNERS.contains(&file.owner.as_str()) {
        report.block(format!(
            "An ezmv resume file exists but is owned by {}, not by Administrators, so it may \
             have been tampered with. ezmv.ps1 will not run until it is checked and removed.",
            file.owner
        ));
        return;
    }
    let text = file.text.trim_start_matches('\u{feff}');
    let Ok(state) = serde_json::from_str::<serde_json::Value>(text) else {
        report.warn("A resume file exists but cannot be read; ezmv.ps1 ignores it.");
        return;
    };
    let flag = |name: &str| state[name].as_bool().unwrap_or(false);
    let phase = state["Phase"].as_i64().unwrap_or(0);
    if phase < 10 {
        report.unfinished = true;
        let steps = if state["Mode"] == "FromFree" { 3 } else { 10 };
        report.block(format!(
            "An ezmv run is not finished (step {phase} of {steps} done). Do not delete any \
             drive. Start ezmv.ps1 again to finish it, then plan a new one."
        ));
    } else if flag("BitLockerSuspended") || flag("WinReDisabled") {
        report.unfinished = true;
        report.block(
            "The last ezmv run still has to clean up (BitLocker or Windows Recovery). \
             Start ezmv.ps1 once to finish it.",
        );
    }
}

pub fn make_plan(snapshot: &Snapshot, options: &Options) -> Report {
    let mut report = Report::default();
    let layout = &snapshot.layout;
    if let Some(owner) = &layout.resume_folder_owner {
        if !TRUSTED_OWNERS.contains(&owner.as_str()) {
            report.block(format!(
                "The folder ProgramData\\ezmv is owned by {owner}, not by Administrators. \
                 ezmv.ps1 will not run until it is checked and removed."
            ));
        }
    }
    if let Some(file) = &layout.resume_file {
        check_resume_file(file, &mut report);
        if report.blocked() {
            return report;
        }
    }
    let drives = match find_drives(layout) {
        Ok(d) => d,
        Err(e) => {
            report.block(e);
            return report;
        }
    };
    let Some(details) = &snapshot.details else {
        report.block("The snapshot has no details about the data drive.");
        return report;
    };

    let win_re_between = run_checks(layout, &drives, details, &mut report);
    let locked = details
        .donor_bit_locker
        .as_ref()
        .is_some_and(|b| b.lock == "Locked");
    // The sizes of a drive that cannot be read mean nothing.
    if !locked && details.donor_volume.file_system == "NTFS" {
        let plan = size_plan(
            layout,
            &drives,
            details,
            options,
            win_re_between,
            &mut report,
        );
        if !report.blocked() {
            report.plan = plan;
        }
    }
    report
}

/// Every check that does not involve sizes. Returns whether Windows Recovery
/// lives on a partition that will be removed.
fn run_checks(layout: &Layout, drives: &Drives, details: &Details, report: &mut Report) -> bool {
    let t = &drives.target.letter;
    let d = &drives.donor.letter;

    if layout
        .system_letters
        .iter()
        .any(|l| l.eq_ignore_ascii_case(d))
    {
        report.block(format!(
            "{d}: holds Windows or its program data. ezmv would delete and recreate it, so it \
             cannot be the data drive."
        ));
    }
    if details.planner_on_donor {
        report.warn(format!(
            "You started this from {d}:, which will be deleted and recreated. Copy ezmv.ps1 to \
             another drive and run it from there."
        ));
    }

    if layout.disk.largest_free_extent > 64 * MB {
        report.block(format!(
            "The disk already has {} GB of unallocated space. If it is right after {t}:, use \
             ezmv.ps1 with -FromFreeSpace. Otherwise extend a drive into it first.",
            gb(layout.disk.largest_free_extent)
        ));
    }

    let locked = details
        .donor_bit_locker
        .as_ref()
        .is_some_and(|b| b.lock == "Locked");
    if locked {
        report.block(format!("{d}: is locked by BitLocker. Unlock it first."));
    } else if details.donor_volume.file_system != "NTFS" {
        let fs = match details.donor_volume.file_system.as_str() {
            "" => "not formatted",
            other => other,
        };
        report.block(format!("{d}: is {fs}, only NTFS is supported."));
    } else if details.donor_dirty {
        report.block(format!(
            "{d}: is marked as needing a disk check. Run  chkdsk {d}: /f  first."
        ));
    } else {
        report.ok("file system state: ok");
    }

    let on_donor = |path: &str| {
        path.get(..2)
            .is_some_and(|p| p.eq_ignore_ascii_case(&format!("{d}:")))
    };
    if details.page_files.iter().any(|p| on_donor(p)) {
        report.block(format!(
            "A page file is on {d}:. Move it to another drive (System > Advanced > \
             Performance > Virtual memory), then reboot."
        ));
    } else {
        report.ok("page file is not on the data drive: ok");
    }

    if details.programs.is_empty() {
        report.ok(format!("programs running from {d}: none"));
    } else {
        let mut text = format!(
            "{} program(s) are running from {d}:. Close them before the real run.",
            details.programs.len()
        );
        push_list(
            &mut text,
            details
                .programs
                .iter()
                .map(|p| format!("{}  ({})", p.name, p.path)),
        );
        report.warn(text);
    }

    if details.on_battery {
        report.warn("The computer is running on battery. Plug in the charger for the real run.");
    } else {
        report.ok("power: ok");
    }

    check_bitlocker(t, d, details, report);

    let win_re_between = details.win_re.as_ref().is_some_and(|w| {
        w.disk == layout.disk.number && drives.between.iter().any(|p| p.number == w.partition)
    });
    if win_re_between {
        report.ok(
            "Windows Recovery lives on the partition being removed: disabled during the work, \
             enabled again at the end",
        );
    } else if !drives.between.is_empty() {
        report.ok("the recovery partition in between is not in active use by Windows Recovery");
    }

    if details.links.is_empty() {
        report.ok("folder links: none");
    } else {
        let mut text = format!(
            "{} folder link(s) will NOT be recreated on the new drive:",
            details.links.len()
        );
        push_list(
            &mut text,
            details.links.iter().map(|l| format!("{d}:\\{l}")),
        );
        report.warn(text);
    }
    if details.unreadable_folders > 0 {
        report.warn(format!(
            "{} folder(s) could not be opened while looking for folder links.",
            details.unreadable_folders
        ));
    }
    win_re_between
}

fn check_bitlocker(t: &str, d: &str, details: &Details, report: &mut Report) {
    let target = details.target_bit_locker.as_ref();
    let donor = details.donor_bit_locker.as_ref();
    for (letter, volume) in [(t, target), (d, donor)] {
        if let Some(b) = volume.filter(|b| b.status.contains("InProgress")) {
            report.block(format!(
                "BitLocker is still encrypting or decrypting {letter}: ({}). Wait until it has \
                 finished.",
                b.status
            ));
        }
    }
    match target {
        Some(b) if b.protection == "On" => report.ok(format!(
            "BitLocker on {t}: is ON: suspended during the work, resumed at the end"
        )),
        Some(_) => report.ok(format!(
            "BitLocker on {t}: is off or already suspended: nothing to suspend"
        )),
        None => {}
    }
    match donor {
        Some(b) if b.status != "FullyDecrypted" => report.warn(format!(
            "BitLocker on {d}: is ON: the recreated {d}: will NOT be encrypted until you turn \
             it on again"
        )),
        Some(_) => report.ok(format!("BitLocker on {d}: is off: nothing to do")),
        None => {}
    }
    if target.is_none() && donor.is_none() {
        report.warn("BitLocker status could not be read.");
    }
}

/// Adds up to ten items below a finding.
fn push_list(text: &mut String, items: impl ExactSizeIterator<Item = String>) {
    let extra = items.len().saturating_sub(10);
    for item in items.take(10) {
        text.push_str("\n  ");
        text.push_str(&item);
    }
    if extra > 0 {
        text.push_str(&format!("\n  ... and {extra} more"));
    }
}

fn size_plan(
    layout: &Layout,
    drives: &Drives,
    details: &Details,
    options: &Options,
    win_re_between: bool,
    report: &mut Report,
) -> Option<Plan> {
    let Drives {
        target,
        between,
        donor,
    } = drives;
    let t = &target.letter;
    let d = &donor.letter;
    let used = details.donor_volume.size - details.donor_volume.free;
    let gap = donor.offset - target.end();
    let need = room_needed(used);

    // A new recovery partition replaces the one Windows Recovery lived on.
    let recovery_size = (win_re_between && !options.no_recovery_partition).then(|| {
        let largest = between.iter().map(|p| p.size).max().unwrap_or(0).max(GB);
        -floor_mb(-largest)
    });

    let staging = details.staging.as_ref();
    let donor_shrunk = match staging {
        Some(s) => {
            check_staging(s, details.staging_volume.as_ref(), d, need, report)?;
            donor.size
        }
        None => {
            let shrunk = floor_mb(donor.size - need);
            let Some(min) = details.donor_size_min else {
                report.block(format!(
                    "Windows did not say how far {d}: can shrink: {}",
                    details.donor_size_error
                ));
                return None;
            };
            if shrunk < min {
                report.block(format!(
                    "{d}: can only shrink to {} GB, but it must shrink to {} GB to make room \
                     for a temporary copy. Keep the temporary copy on another drive instead \
                     (--staging-path), or free up space on {d}: (shrink-unlock.ps1 can help).",
                    gb(min),
                    gb(shrunk)
                ));
                return None;
            }
            shrunk
        }
    };

    let max_give_gb = (gap + donor_shrunk - need - recovery_size.unwrap_or(0)).div_euclid(GB) - 1;
    if max_give_gb < 1 {
        report.block(if staging.is_some() {
            format!(
                "{d}: does not have enough room left for its own files after giving space \
                 away. Free up space on {d}: first."
            )
        } else {
            format!(
                "{d}: is too full for this method (the files must fit twice). Keep the \
                 temporary copy on another drive instead (--staging-path), or free up space \
                 on {d}:."
            )
        });
        return None;
    }
    let give_gb = options.give_gb.unwrap_or(max_give_gb.min(10));
    if !(1..=max_give_gb).contains(&give_gb) {
        report.block(format!("--give-gb must be between 1 and {max_give_gb}."));
        return None;
    }

    let mut temp_letter = None;
    let copy_name = match staging {
        Some(s) => s.path.clone(),
        None => {
            let free = TEMP_LETTERS.iter().find(|c| {
                !layout
                    .used_letters
                    .iter()
                    .any(|u| u.eq_ignore_ascii_case(c))
            });
            let Some(letter) = free else {
                report.block("No free drive letter is available for the temporary drive.");
                return None;
            };
            temp_letter = Some(letter.to_string());
            format!("{letter}:")
        }
    };

    let give = give_gb * GB;
    let target_new = target.size + give;
    let donor_final = donor.size + gap - give - recovery_size.unwrap_or(0);

    let mut steps = if staging.is_some() {
        vec![
            format!("(no shrinking needed: the copy goes to {copy_name})"),
            format!("Create the staging folder {copy_name}"),
        ]
    } else {
        vec![
            format!(
                "Shrink {d}: from {} GB to {} GB",
                gb(donor.size),
                gb(donor_shrunk)
            ),
            format!(
                "Create temporary drive {copy_name} ({} GB)",
                gb(donor.size - donor_shrunk)
            ),
        ]
    };
    steps.push(format!(
        "Copy {} GB of files to {copy_name} and verify",
        gb(used)
    ));
    steps.push(format!("DELETE the old {d}:"));
    steps.push(if between.is_empty() {
        "(no recovery partition to remove)".into()
    } else {
        format!(
            "DELETE {} recovery partition(s) between {t}: and {d}:",
            between.len()
        )
    });
    steps.push(format!(
        "Extend {t}: from {} GB to {} GB",
        gb(target.size),
        gb(target_new)
    ));
    steps.push(match recovery_size {
        Some(size) => format!(
            "Create a hidden recovery partition ({} GB) after {t}:, move Windows Recovery \
             onto it, and create a new {d}:",
            gb(size)
        ),
        None => format!("Create a new {d}:"),
    });
    steps.push("Copy the files back and verify".into());
    steps.push(format!("Delete {copy_name}"));
    steps.push(format!("Grow {d}: to about {} GB", gb(donor_final)));

    let block = |name: &str, size| Block {
        name: name.into(),
        size,
    };
    let (t_name, d_name) = (format!("{t}:"), format!("{d}:"));
    let mut before = vec![block(&t_name, target.size)];
    before.extend(between.iter().map(|p| block("Recovery", p.size)));
    before.push(block(&d_name, donor.size));
    let mut after = vec![block(&t_name, target_new)];
    after.extend(recovery_size.map(|size| block("Recovery", size)));
    after.push(block(&d_name, donor_final));

    Some(Plan {
        give_gb,
        max_give_gb,
        target_new,
        donor_shrunk,
        donor_final,
        recovery_size,
        temp_letter,
        steps,
        result: format!(
            "{t}: {} GB    {d}: about {} GB",
            gb(target_new),
            gb(donor_final)
        ),
        before,
        after,
    })
}

/// Returns `None` after reporting a blocker.
fn check_staging(
    staging: &Staging,
    volume: Option<&Volume>,
    donor: &str,
    need: i64,
    report: &mut Report,
) -> Option<()> {
    let letter = staging.path.get(..1).unwrap_or_default();
    let problem = if letter.eq_ignore_ascii_case(donor) {
        format!("The staging folder cannot be on {donor}:, which will be deleted and recreated.")
    } else if staging.through_link {
        format!(
            "The staging folder {} is, or sits under, a junction, link or mount point, so it \
             could really be on another drive. Use a plain folder.",
            staging.path
        )
    } else if let Some(v) = volume {
        if v.file_system != "NTFS" {
            format!(
                "The staging drive {letter}: is {}. It must be NTFS, or file permissions, dates \
                 and large files are lost.",
                v.file_system
            )
        } else if staging.in_use {
            format!(
                "The staging folder {} is not empty. Choose an empty or new folder.",
                staging.path
            )
        } else if v.free < need {
            format!(
                "The staging drive {letter}: has {} GB free, but {} GB is needed.",
                gb(v.free),
                gb(need)
            )
        } else {
            report.ok(format!(
                "staging folder: {} ({} GB free): ok",
                staging.path,
                gb(v.free)
            ));
            return Some(());
        }
    } else {
        format!("Drive {letter}: for the staging folder was not found.")
    };
    report.block(problem);
    None
}

/// The ezmv.ps1 command that carries out this plan.
pub fn ezmv_command(snapshot: &Snapshot, options: &Options, give_gb: i64) -> String {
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
