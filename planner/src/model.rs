//! What the planner knows about a computer. The structs mirror the JSON that
//! `layout.ps1` and `details.ps1` print.

use serde::{Deserialize, Serialize};

pub const MB: i64 = 1 << 20;
pub const GB: i64 = 1 << 30;

const RECOVERY_GPT_TYPE: &str = "{de94bba4-06d1-4d40-a16a-bfd50179d6ac}";

/// Everything one plan is based on. Can be saved to and loaded from a file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Snapshot {
    pub layout: Layout,
    /// Missing when no usable data drive was found on the disk.
    pub details: Option<Details>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Layout {
    pub disk: Disk,
    pub target_letter: String,
    /// In disk order.
    pub partitions: Vec<Partition>,
    pub used_letters: Vec<String>,
    pub resume_file: Option<ResumeFile>,
    /// Owner (SID) of the folder ezmv.ps1 keeps its resume file in, if it exists.
    pub resume_folder_owner: Option<String>,
    /// Drives that hold Windows and its ProgramData folder.
    pub system_letters: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Disk {
    pub number: i64,
    pub name: String,
    pub size: i64,
    pub partition_style: String,
    pub largest_free_extent: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Partition {
    pub number: i64,
    pub letter: String,
    #[serde(rename = "Type")]
    pub kind: String,
    pub gpt_type: String,
    pub offset: i64,
    pub size: i64,
}

impl Partition {
    pub fn end(&self) -> i64 {
        self.offset + self.size
    }

    pub fn is_recovery(&self) -> bool {
        self.gpt_type.eq_ignore_ascii_case(RECOVERY_GPT_TYPE)
    }
}

/// The raw resume file of an ezmv.ps1 run.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ResumeFile {
    pub text: String,
    pub owner: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Details {
    pub donor_volume: Volume,
    pub donor_dirty: bool,
    /// Smallest size Windows can shrink the data drive to. Not asked for when
    /// a staging folder is used.
    pub donor_size_min: Option<i64>,
    pub donor_size_error: String,
    pub page_files: Vec<String>,
    pub programs: Vec<Program>,
    pub on_battery: bool,
    pub target_bit_locker: Option<BitLocker>,
    pub donor_bit_locker: Option<BitLocker>,
    pub win_re: Option<WinRe>,
    pub staging_volume: Option<Volume>,

    // Filled in by Rust, not by the PowerShell query.
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub unreadable_folders: usize,
    #[serde(default)]
    pub staging: Option<Staging>,
    /// The planner was started from, or is stored on, the data drive.
    #[serde(default)]
    pub planner_on_donor: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Volume {
    pub file_system: String,
    pub label: String,
    pub size: i64,
    pub free: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Program {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct BitLocker {
    pub protection: String,
    pub status: String,
    pub lock: String,
}

/// Where Windows Recovery is enabled.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct WinRe {
    pub disk: i64,
    pub partition: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Staging {
    /// Full folder path, for example `E:\ezmv-staging`.
    pub path: String,
    /// The folder, or one above it, is a junction, link or mount point.
    pub through_link: bool,
    pub in_use: bool,
}
