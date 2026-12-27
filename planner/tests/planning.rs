use ezmv_plan::model::*;
use ezmv_plan::plan::{gb, make_plan, Block, Finding, Options, Plan, Report};

/// C: 200 GB | recovery 800 MB (in use) | D: 275 GB, 80 GB used | recovery
fn laptop() -> Snapshot {
    serde_json::from_str(include_str!("laptop.json")).unwrap()
}

fn details(s: &mut Snapshot) -> &mut Details {
    s.details.as_mut().unwrap()
}

fn report(s: &Snapshot) -> Report {
    make_plan(s, &Options::default())
}

fn plan(s: &Snapshot) -> Plan {
    let r = report(s);
    r.plan.unwrap_or_else(|| panic!("{:?}", r.findings))
}

#[track_caller]
fn assert_blocked(s: &Snapshot, text: &str) {
    let r = report(s);
    assert!(r.plan.is_none());
    let found = r
        .findings
        .iter()
        .any(|f| matches!(f, Finding::Blocker(t) if t.contains(text)));
    assert!(found, "no blocker with {text:?} in {:?}", r.findings);
}

#[track_caller]
fn assert_warned(s: &Snapshot, text: &str) {
    let r = report(s);
    assert!(r.plan.is_some(), "{:?}", r.findings);
    let found = r
        .findings
        .iter()
        .any(|f| matches!(f, Finding::Warning(t) if t.contains(text)));
    assert!(found, "no warning with {text:?} in {:?}", r.findings);
}

fn with_staging(path: &str) -> Snapshot {
    let mut s = laptop();
    let d = details(&mut s);
    d.donor_size_min = None;
    d.staging_volume = Some(Volume {
        file_system: "NTFS".into(),
        label: "USB".into(),
        size: 1000 * GB,
        free: 900 * GB,
    });
    d.staging = Some(Staging {
        path: path.into(),
        through_link: false,
        in_use: false,
    });
    s
}

#[test]
fn sizes_of_the_usual_laptop() {
    // need     = ceil(80 * 1.03 GB + 512 MB) = 82.9 GB -> 84890 MB
    // shrunk   = 275 GB - 84890 MB           = 196710 MB
    // max give = floor((800 + 196710 - 84890 - 1024) MB in GB) - 1 = 107
    let p = plan(&laptop());
    assert_eq!(p.donor_shrunk, 196_710 * MB);
    assert_eq!(p.max_give_gb, 107);
    assert_eq!(p.give_gb, 10);
    assert_eq!(p.target_new, 210 * GB);
    assert_eq!(p.recovery_size, Some(GB));
    assert_eq!(p.donor_final, (275 * 1024 + 800 - 10 * 1024 - 1024) * MB);
    assert_eq!(p.temp_letter.as_deref(), Some("T"));
    let sizes = |blocks: &[Block]| blocks.iter().map(|b| b.size).collect::<Vec<_>>();
    assert_eq!(sizes(&p.before), [200 * GB, 800 * MB, 275 * GB]);
    assert_eq!(sizes(&p.after), [210 * GB, GB, p.donor_final]);
    // nothing is lost or invented
    assert_eq!(
        sizes(&p.before).iter().sum::<i64>(),
        sizes(&p.after).iter().sum::<i64>()
    );
    assert_eq!(
        p.steps,
        [
            "Shrink D: from 275.00 GB to 192.10 GB",
            "Create temporary drive T: (82.90 GB)",
            "Copy 80.00 GB of files to T: and verify",
            "DELETE the old D:",
            "DELETE 1 recovery partition(s) between C: and D:",
            "Extend C: from 200.00 GB to 210.00 GB",
            "Create a hidden recovery partition (1.00 GB) after C:, move Windows Recovery onto it, and create a new D:",
            "Copy the files back and verify",
            "Delete T:",
            "Grow D: to about 264.78 GB",
        ]
    );
}

#[test]
fn give_gb_limits() {
    let s = laptop();
    let with = |n| {
        let options = Options {
            give_gb: Some(n),
            ..Options::default()
        };
        make_plan(&s, &options).plan
    };
    assert!(with(0).is_none());
    assert!(with(-1).is_none());
    assert_eq!(with(1).unwrap().target_new, 201 * GB);
    assert_eq!(with(107).unwrap().target_new, 307 * GB);
    assert!(with(108).is_none());
    assert!(with(i64::MAX).is_none());
}

#[test]
fn recovery_partition_choices() {
    let options = Options {
        no_recovery_partition: true,
        ..Options::default()
    };
    let p = make_plan(&laptop(), &options).plan.unwrap();
    assert_eq!(p.recovery_size, None);
    assert_eq!(p.max_give_gb, 108);
    assert_eq!(p.steps[6], "Create a new D:");

    // Windows Recovery lives on the partition behind D:, which stays
    let mut s = laptop();
    details(&mut s).win_re = Some(WinRe {
        disk: 0,
        partition: 6,
    });
    assert_eq!(plan(&s).recovery_size, None);

    // same partition number, other disk
    details(&mut s).win_re = Some(WinRe {
        disk: 1,
        partition: 4,
    });
    assert_eq!(plan(&s).recovery_size, None);

    // a larger old partition is replaced by one that is at least as large
    let mut s = laptop();
    let (old, new) = (800 * MB, 1500 * MB + 1);
    s.layout.partitions[3].size = new;
    s.layout.partitions[4].offset += new - old;
    assert_eq!(plan(&s).recovery_size, Some(1501 * MB));
}

#[test]
fn drives_that_touch() {
    let mut s = laptop();
    s.layout.partitions.remove(3);
    s.layout.partitions[3].offset -= 800 * MB;
    details(&mut s).win_re = None;
    let p = plan(&s);
    assert_eq!(p.steps[4], "(no recovery partition to remove)");
    assert_eq!(p.donor_final, 265 * GB);
}

#[test]
fn layouts_that_are_refused() {
    let mut s = laptop();
    s.layout.disk.partition_style = "MBR".into();
    assert_blocked(&s, "GPT");

    let mut s = laptop();
    s.layout.partitions[4].letter.clear();
    assert_blocked(&s, "No data drive");

    let mut s = laptop();
    s.layout.partitions[3].gpt_type = "{0fc63daf-8483-4772-8e79-3d69d8477de4}".into();
    assert_blocked(&s, "not a recovery partition");

    let mut s = laptop();
    s.layout.disk.largest_free_extent = 65 * MB;
    assert_blocked(&s, "unallocated");

    let mut s = laptop();
    s.layout.used_letters = ('A'..='Z').map(String::from).collect();
    assert_blocked(&s, "No free drive letter");
}

#[test]
fn the_windows_drive_is_never_the_data_drive() {
    let mut s = laptop();
    s.layout.target_letter = "E".into();
    s.layout.partitions[2].letter = "E".into();
    s.layout.partitions[4].letter = "C".into();
    assert_blocked(&s, "C: holds Windows");

    let mut s = laptop();
    s.layout.system_letters = vec!["C".into(), "d".into()];
    assert_blocked(&s, "D: holds Windows or its program data");
}

#[test]
fn drive_states_that_are_refused() {
    let mut s = laptop();
    details(&mut s).donor_volume.file_system = "exFAT".into();
    assert_blocked(&s, "exFAT");

    let mut s = laptop();
    details(&mut s).donor_dirty = true;
    assert_blocked(&s, "chkdsk D: /f");

    let mut s = laptop();
    details(&mut s).page_files = vec![r"d:\pagefile.sys".into()];
    assert_blocked(&s, "page file");

    let mut s = laptop();
    let b = details(&mut s).donor_bit_locker.as_mut().unwrap();
    b.lock = "Locked".into();
    assert_blocked(&s, "locked");

    let mut s = laptop();
    let b = details(&mut s).target_bit_locker.as_mut().unwrap();
    b.status = "EncryptionInProgress".into();
    assert_blocked(&s, "still encrypting or decrypting C:");
}

#[test]
fn every_blocker_is_reported_at_once() {
    let mut s = laptop();
    s.layout.disk.largest_free_extent = GB;
    details(&mut s).donor_dirty = true;
    details(&mut s).donor_size_min = Some(270 * GB);
    assert_blocked(&s, "unallocated");
    assert_blocked(&s, "chkdsk");
    assert_blocked(&s, "can only shrink to 270.00 GB");
}

#[test]
fn too_full_or_stuck() {
    let mut s = laptop();
    details(&mut s).donor_volume.free = 130 * GB;
    assert_blocked(&s, "must fit twice");

    let mut s = laptop();
    let d = details(&mut s);
    d.donor_size_min = None;
    d.donor_size_error = "Access denied".into();
    assert_blocked(&s, "Access denied");
}

#[test]
fn staging_folder() {
    let s = with_staging(r"E:\ezmv-staging");
    let p = plan(&s);
    assert_eq!(p.temp_letter, None);
    assert_eq!(p.donor_shrunk, 275 * GB);
    assert_eq!(
        p.steps[0],
        r"(no shrinking needed: the copy goes to E:\ezmv-staging)"
    );
    assert_eq!(p.steps[8], r"Delete E:\ezmv-staging");

    // more than half full is fine with a staging folder
    let mut s = with_staging(r"E:\x");
    details(&mut s).donor_volume.free = 60 * GB;
    plan(&s);

    assert_blocked(&with_staging(r"D:\x"), "cannot be on D:");

    let mut s = with_staging(r"E:\x");
    details(&mut s).staging.as_mut().unwrap().through_link = true;
    assert_blocked(&s, "junction");

    let mut s = with_staging(r"E:\x");
    details(&mut s).staging.as_mut().unwrap().in_use = true;
    assert_blocked(&s, "not empty");

    let mut s = with_staging(r"E:\x");
    details(&mut s).staging_volume.as_mut().unwrap().free = 50 * GB;
    assert_blocked(&s, "50.00 GB free, but 82.90 GB is needed");

    let mut s = with_staging(r"E:\x");
    details(&mut s).staging_volume = None;
    assert_blocked(&s, "was not found");
}

#[test]
fn warnings_do_not_stop_the_plan() {
    let mut s = laptop();
    let d = details(&mut s);
    d.on_battery = true;
    d.planner_on_donor = true;
    d.links = (0..12).map(|i| format!("link{i}")).collect();
    d.programs = vec![Program {
        name: "game".into(),
        path: r"D:\game.exe".into(),
    }];
    d.donor_bit_locker.as_mut().unwrap().status = "FullyEncrypted".into();
    assert_warned(&s, "You started this from D:");
    assert_warned(&s, "battery");
    assert_warned(&s, "... and 2 more");
    assert_warned(&s, r"game  (D:\game.exe)");
    assert_warned(&s, "will NOT be encrypted");
}

#[test]
fn resume_files() {
    let with = |text: &str, owner: &str| {
        let mut s = laptop();
        s.layout.resume_file = Some(ResumeFile {
            text: text.into(),
            owner: owner.into(),
        });
        s
    };
    let admins = "S-1-5-32-544";
    assert_blocked(&with(r#"{"Phase":5}"#, admins), "step 5 of 10");
    assert_blocked(
        &with(r#"{"Phase":1,"Mode":"FromFree"}"#, admins),
        "step 1 of 3",
    );
    assert_blocked(&with("\u{feff}{\"Phase\":5}", admins), "step 5 of 10");
    assert_blocked(
        &with(r#"{"Phase":10,"BitLockerSuspended":true}"#, admins),
        "clean up",
    );
    assert!(report(&with(r#"{"Phase":5}"#, admins)).unfinished);
    assert!(!report(&with(r#"{"Phase":10}"#, admins)).unfinished);
    let planted = with(r#"{"Phase":5}"#, "S-1-5-21-1-1001");
    assert!(!report(&planted).unfinished);
    assert_blocked(&planted, "tampered");
    assert_warned(&with("not json", admins), "cannot be read");
    plan(&with(r#"{"Phase":10}"#, admins));

    let mut s = laptop();
    s.layout.resume_folder_owner = Some(admins.into());
    plan(&s);
    s.layout.resume_folder_owner = Some("S-1-5-21-1-1001".into());
    assert_blocked(&s, "not by Administrators");
}

#[test]
fn gigabytes() {
    assert_eq!(gb(0), "0.00");
    assert_eq!(gb(GB), "1.00");
    assert_eq!(gb(GB + GB / 2), "1.50");
    assert_eq!(gb(1234567 * GB), "1,234,567.00");
    assert_eq!(gb(-5 * GB), "-5.00");
}
