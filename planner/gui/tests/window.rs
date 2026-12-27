use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::Role;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use ezmv_plan::model::*;
use ezmv_ui::engine::{self, Engine, Job, Task};
use ezmv_ui::{read_computer, App, Source};

type Window = Harness<'static, App>;

fn laptop() -> Snapshot {
    serde_json::from_str(include_str!("../../tests/laptop.json")).unwrap()
}

fn open(source: Source, engine: Engine) -> Window {
    let mut window = Harness::builder()
        .with_size([760.0, 1200.0])
        .build_eframe(move |cc| App::new(&cc.egui_ctx, source, engine));
    wait_while(&mut window, "Reading your disk", 60);
    window
}

fn wait_while(window: &mut Window, text: &str, seconds: u64) {
    let start = Instant::now();
    window.run_steps(3);
    while window.query_by_label_contains(text).is_some() {
        assert!(start.elapsed() < Duration::from_secs(seconds), "{text}");
        std::thread::sleep(Duration::from_millis(5));
        window.run_steps(1);
    }
    window.run_steps(3);
}

fn click(window: &mut Window, label: &str) {
    window.get_by_label(label).click();
    window.run_steps(4);
}

fn choose(window: &mut Window, list: usize, label: &str) {
    let lists = window.get_all_by_role(Role::ComboBox);
    lists.into_iter().nth(list).unwrap().click();
    window.run_steps(4);
    click(window, label);
    wait_while(window, "Reading your disk", 10);
}

fn no_engine() -> Engine {
    Box::new(|_| panic!("nothing may be started here"))
}

fn showing(snapshot: Snapshot) -> Window {
    open(Arc::new(move |_, _| Ok(snapshot.clone())), no_engine())
}

/// Plays back what ezmv.ps1 would print.
struct Script(Vec<(&'static str, Option<bool>)>);

impl Job for Script {
    fn poll(&mut self) -> (String, Option<bool>) {
        let (text, end) = self.0[0];
        if self.0.len() > 1 {
            self.0.remove(0);
        }
        (text.into(), end)
    }
}

/// An engine that records the task and prints `output`, then ends.
fn playing(output: &'static str, success: bool) -> (Engine, Arc<Mutex<Vec<Task>>>) {
    let tasks = Arc::new(Mutex::new(Vec::new()));
    let log = tasks.clone();
    let engine: Engine = Box::new(move |task| {
        log.lock().unwrap().push(task.clone());
        Ok(Box::new(Script(vec![
            ("", None),
            (output, None),
            (output, Some(success)),
        ])))
    });
    (engine, tasks)
}

#[test]
fn the_slider_changes_the_picture() {
    let mut w = showing(laptop());
    w.get_by_label("Now: C: 200.00 GB, Recovery 0.78 GB, D: 275.00 GB");
    w.get_by_label("After: C: 210.00 GB, Recovery 1.00 GB, D: 264.78 GB");
    w.get_by_role(Role::Slider).set_value_accesskit(25.0);
    w.run_steps(3);
    w.get_by_label("After: C: 225.00 GB, Recovery 1.00 GB, D: 249.78 GB");
}

#[test]
fn starts_only_after_every_tick() {
    let (engine, tasks) = playing("==> Step 3/10: copying\n", true);
    let mut w = open(Arc::new(|_, _| Ok(laptop())), engine);
    click(&mut w, "Start");
    w.get_by_label("D: will be erased and rebuilt");
    click(&mut w, "Erase and rebuild D:");
    click(&mut w, "I have a backup");
    click(&mut w, "Erase and rebuild D:");
    // C: uses BitLocker, so the key is asked for as well
    assert!(tasks.lock().unwrap().is_empty());

    click(&mut w, "Cancel");
    assert!(w.query_by_label("I have a backup").is_none());
    click(&mut w, "Start");
    click(&mut w, "I have a backup");
    click(&mut w, "I saved my BitLocker recovery key");
    click(&mut w, "Erase and rebuild D:");
    let expected = Task::Move {
        target: "C".into(),
        give_gb: 10,
        staging: None,
    };
    assert_eq!(*tasks.lock().unwrap(), [expected]);
    w.run_steps(5);
    w.get_by_label("Done");
}

#[test]
fn a_stopped_run_says_where_the_files_are() {
    let output = "==> Step 4/10: x\nSTOPPED: It broke.\nCurrent state: YOUR FILES ARE ON T:\n";
    let (engine, tasks) = playing(output, false);
    let mut s = laptop();
    s.layout.resume_file = Some(ResumeFile {
        text: r#"{"Phase":3}"#.into(),
        owner: "S-1-5-32-544".into(),
    });
    let mut w = open(Arc::new(move |_, _| Ok(s.clone())), engine);
    assert!(w.query_by_label("Start").is_none());
    click(&mut w, "Continue");
    assert_eq!(*tasks.lock().unwrap(), [Task::Continue]);
    w.run_steps(5);
    w.get_by_label("Stopped");
    w.get_by_label("It broke.");
    w.get_by_label("YOUR FILES ARE ON T:");
}

#[test]
fn problems_leave_nothing_to_start() {
    let mut s = laptop();
    s.details.as_mut().unwrap().donor_dirty = true;
    let w = showing(s);
    w.get_by_label_contains("needing a disk check");
    assert!(w.query_by_label("Start").is_none());

    // a plan is possible, but the run would be refused
    let mut s = laptop();
    s.details.as_mut().unwrap().programs = vec![Program {
        name: "game".into(),
        path: r"D:\game.exe".into(),
    }];
    let mut w = showing(s);
    w.get_by_label("Close these first: game");
    click(&mut w, "Start");
    assert!(w.query_by_label("I have a backup").is_none());

    let mut s = laptop();
    s.details.as_mut().unwrap().planner_on_donor = true;
    showing(s).get_by_label("Move this app off D: first.");
}

#[test]
fn other_drives_can_be_chosen() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = calls.clone();
    let source: Source = Arc::new(move |target, staging| {
        let call = (target.map(String::from), staging.map(String::from));
        log.lock().unwrap().push(call);
        if target == Some("D") {
            return Err("No drive there".into());
        }
        let mut s = laptop();
        s.layout.used_letters.push("E".into());
        s.details.as_mut().unwrap().donor_size_min = Some(270 * GB);
        Ok(s)
    });
    let mut w = open(source, no_engine());
    choose(&mut w, 0, "D:");
    w.get_by_label("No drive there");
    // an error is not a dead end
    choose(&mut w, 0, "C:");
    w.get_by_label_contains("can only shrink to 270.00 GB");
    assert!(w.query_by_label_contains("--").is_none());
    choose(&mut w, 1, "E:");

    let text = |s: &str| Some(s.to_string());
    assert_eq!(
        *calls.lock().unwrap(),
        [
            (None, None),
            (text("D"), None),
            (text("C"), None),
            (text("C"), text(r"E:\ezmv-staging")),
        ]
    );
}

/// Changes a real disk. Only tests\Test-Window.ps1 runs it, on a virtual disk
/// whose letter it passes in EZMV_TEST_TARGET.
#[test]
#[ignore = "needs the virtual disk of tests\\Test-Window.ps1"]
fn real_run() {
    let target = std::env::var("EZMV_TEST_TARGET").expect("EZMV_TEST_TARGET");
    let source: Source = Arc::new(move |_, staging| read_computer(Some(&target), staging));
    let mut w = open(source, Box::new(engine::start));
    if std::env::var("EZMV_TEST_CONTINUE").is_ok() {
        click(&mut w, "Continue");
    } else {
        w.get_by_role(Role::Slider).set_value_accesskit(1.0);
        w.run_steps(3);
        click(&mut w, "Start");
        click(&mut w, "I have a backup");
        let button = w.get_by_label_contains("Erase and rebuild");
        button.click();
        w.run_steps(4);
    }
    wait_while(&mut w, "Keep the computer on", 300);
    if w.query_by_label("Done").is_none() {
        let texts: Vec<String> = w
            .get_all_by_role(Role::Label)
            .map(|n| format!("{:?}", n.value()))
            .collect();
        panic!("not done: {texts:?}");
    }
}
