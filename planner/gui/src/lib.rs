//! The ezmv window: choose an amount, press Start, wait. The plan comes from
//! `ezmv_plan`; the work is done by ezmv.ps1 (see [`engine`]).

pub mod engine;

use std::path::Path;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Align2, Color32, FontId, RichText, Sense, Stroke};
use engine::{Engine, Job, Progress, Task};
use ezmv_plan::collect;
use ezmv_plan::model::Snapshot;
use ezmv_plan::plan::{self, gb, Block, Finding, Options, Plan, Report};

/// Reads the state of the disk for a target letter (none = the Windows drive)
/// and an optional staging folder.
pub type Source = Arc<dyn Fn(Option<&str>, Option<&str>) -> Result<Snapshot, String> + Send + Sync>;

/// The [`Source`] for the computer the program runs on.
pub fn read_computer(target: Option<&str>, staging: Option<&str>) -> Result<Snapshot, String> {
    if !cfg!(windows) {
        return Err("Reading the disk only works on Windows.".into());
    }
    let windows = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let target = target.unwrap_or(windows.trim_end_matches(':'));
    collect::collect(target, staging)
}

/// Reads a snapshot saved by `ezmv-plan --save-snapshot`.
pub fn read_file(path: &Path) -> Result<Snapshot, String> {
    let error = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let text = std::fs::read_to_string(path).map_err(|e| error(&e))?;
    serde_json::from_str(&text).map_err(|e| error(&e))
}

enum View {
    Loading(Receiver<Result<Snapshot, String>>),
    Failed(String),
    Ready(Box<Ready>),
    Running(Box<dyn Job>, Progress),
    /// The run ended: `None` = everything worked.
    Ended(Option<Progress>),
}

struct Ready {
    snapshot: Snapshot,
    report: Report,
    give_gb: i64,
    confirm: Option<Confirm>,
}

/// The ticks in the question before the start.
#[derive(Default)]
struct Confirm {
    backup: bool,
    key: bool,
}

impl Ready {
    /// Keeps the chosen amount if it is still possible.
    fn new(snapshot: Snapshot, wanted: Option<i64>) -> Self {
        let mut report = plan::make_plan(&snapshot, &Options::default());
        let mut give_gb = 0;
        if let Some(plan) = &report.plan {
            give_gb = wanted.unwrap_or(plan.give_gb).clamp(1, plan.max_give_gb);
            report = plan::make_plan(&snapshot, &options(give_gb));
        }
        Ready {
            snapshot,
            report,
            give_gb,
            confirm: None,
        }
    }
}

fn options(give_gb: i64) -> Options {
    Options {
        give_gb: Some(give_gb),
        ..Options::default()
    }
}

/// What the user pressed.
enum Action {
    Reload,
    Run(Task),
}

pub struct App {
    source: Source,
    engine: Engine,
    target: Option<String>,
    /// Letter of the drive for the temporary copy (none = the data drive).
    staging: Option<String>,
    wanted: Option<i64>,
    /// Drive letters and the data drive, as last seen. Kept after an error, so
    /// another drive can still be chosen.
    letters: Vec<String>,
    donor: Option<String>,
    view: View,
}

impl App {
    pub fn new(ctx: &egui::Context, source: Source, engine: Engine) -> Self {
        ctx.all_styles_mut(|style| {
            for font in style.text_styles.values_mut() {
                font.size *= 1.2;
            }
            style.spacing.item_spacing = egui::vec2(10.0, 10.0);
            style.spacing.button_padding = egui::vec2(12.0, 6.0);
            style.spacing.interact_size.y = 30.0;
            // the default text is rather faint
            let text = if style.visuals.dark_mode { 225 } else { 30 };
            style.visuals.widgets.noninteractive.fg_stroke.color = Color32::from_gray(text);
        });
        let mut app = App {
            source,
            engine,
            target: None,
            staging: None,
            wanted: None,
            letters: Vec::new(),
            donor: None,
            view: View::Failed(String::new()),
        };
        app.reload(ctx);
        app
    }

    /// Reads the disk in the background, so the window stays responsive.
    fn reload(&mut self, ctx: &egui::Context) {
        let (sender, receiver) = channel();
        let (source, ctx) = (self.source.clone(), ctx.clone());
        let target = self.target.clone();
        let staging = self
            .staging
            .as_ref()
            .map(|letter| format!(r"{letter}:\ezmv-staging"));
        std::thread::spawn(move || {
            // nobody listens any more when the choice changed in the meantime
            let _ = sender.send(source(target.as_deref(), staging.as_deref()));
            ctx.request_repaint();
        });
        self.view = View::Loading(receiver);
    }

    /// Moves on when the disk was read or the run ended.
    fn update_view(&mut self, ctx: &egui::Context) {
        match &mut self.view {
            View::Loading(receiver) => {
                self.view = match receiver.try_recv() {
                    Err(TryRecvError::Empty) => return,
                    Err(TryRecvError::Disconnected) => {
                        View::Failed("Reading the disk stopped unexpectedly.".into())
                    }
                    Ok(Err(message)) => View::Failed(message),
                    Ok(Ok(snapshot)) => {
                        self.target = Some(snapshot.layout.target_letter.clone());
                        self.letters = drive_letters(&snapshot);
                        self.donor = plan::find_drives(&snapshot.layout)
                            .ok()
                            .map(|d| d.donor.letter.clone());
                        View::Ready(Box::new(Ready::new(snapshot, self.wanted)))
                    }
                };
            }
            View::Running(job, progress) => {
                let (output, ended) = job.poll();
                *progress = Progress::read(&output);
                if let Some(success) = ended {
                    let progress = std::mem::take(progress);
                    self.view = View::Ended((!success).then_some(progress));
                    return;
                }
                ctx.request_repaint_after(Duration::from_millis(500));
                // The run would go on without the window, but nobody would
                // see how it ends.
                if ctx.input(|i| i.viewport().close_requested()) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
            }
            _ => {}
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.update_view(&ui.ctx().clone());
        let frame = egui::Frame::central_panel(ui.style()).inner_margin(20.0);
        let mut action = None;
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| action = self.content(ui));
        });
        match action {
            Some(Action::Reload) => self.reload(&ui.ctx().clone()),
            Some(Action::Run(task)) => {
                self.view = match (self.engine)(&task) {
                    Ok(job) => View::Running(job, Progress::default()),
                    Err(message) => View::Failed(message),
                };
                ui.ctx().request_repaint();
            }
            None => {}
        }
    }

    fn content(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        if let View::Running(_, progress) = &self.view {
            show_progress(ui, progress);
            return None;
        }
        if let View::Ended(problem) = &self.view {
            let button = show_end(ui, problem.as_ref());
            if button && problem.is_none() {
                self.wanted = None;
            }
            return button.then_some(Action::Reload);
        }

        let mut action = self.choose_drive(ui);
        let mut needs_other_drive = false;
        match &mut self.view {
            View::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading your disk...");
                });
            }
            View::Failed(message) => {
                ui.colored_label(red(ui), message.as_str());
            }
            View::Ready(ready) => {
                needs_other_drive =
                    ready.report.findings.iter().any(
                        |f| matches!(f, Finding::Blocker(t) if t.contains("(--staging-path)")),
                    );
                let give_gb = ready.give_gb;
                action = action.or(show_ready(ui, ready, self.staging.as_ref()));
                if ready.give_gb != give_gb {
                    self.wanted = Some(ready.give_gb);
                }
            }
            View::Running(..) | View::Ended(_) => {}
        }
        if needs_other_drive || self.staging.is_some() {
            action = action.or(self.choose_staging(ui));
        }
        action
    }

    fn choose_drive(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        ui.horizontal(|ui| {
            let label = ui.heading("Make bigger:");
            let before = self.target.clone();
            let shown = before.as_ref().map_or("...".into(), |t| format!("{t}:"));
            egui::ComboBox::from_id_salt("target")
                .selected_text(shown)
                .width(70.0)
                .show_ui(ui, |ui| {
                    for l in &self.letters {
                        ui.selectable_value(&mut self.target, Some(l.clone()), format!("{l}:"));
                    }
                })
                .response
                .labelled_by(label.id);
            if self.target != before {
                self.staging = None;
                action = Some(Action::Reload);
            }
            let loading = matches!(self.view, View::Loading(_));
            if ui
                .add_enabled(!loading, egui::Button::new("Refresh"))
                .clicked()
            {
                action = Some(Action::Reload);
            }
        });
        action
    }

    /// Only shown when the data drive is too full to hold its files twice.
    fn choose_staging(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let before = self.staging.clone();
        ui.horizontal(|ui| {
            let label = ui.label("Temporary copy on:");
            let name = |l: &Option<String>| match l.as_ref().or(self.donor.as_ref()) {
                Some(l) => format!("{l}:"),
                None => "...".into(),
            };
            let mut choices = vec![None];
            choices.extend(
                self.letters
                    .iter()
                    .filter(|l| self.target.as_ref() != Some(l) && self.donor.as_ref() != Some(l))
                    .map(|l| Some(l.clone())),
            );
            egui::ComboBox::from_id_salt("staging")
                .selected_text(name(&self.staging))
                .width(70.0)
                .show_ui(ui, |ui| {
                    for choice in choices {
                        let text = name(&choice);
                        ui.selectable_value(&mut self.staging, choice, text);
                    }
                })
                .response
                .labelled_by(label.id);
        });
        (self.staging != before).then_some(Action::Reload)
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

/// Real drive letters, each one once.
fn drive_letters(snapshot: &Snapshot) -> Vec<String> {
    let mut letters: Vec<String> = snapshot
        .layout
        .used_letters
        .iter()
        .filter(|l| l.len() == 1 && l.as_bytes()[0].is_ascii_alphabetic())
        .map(|l| l.to_ascii_uppercase())
        .collect();
    letters.sort();
    letters.dedup();
    letters
}

fn show_ready(ui: &mut egui::Ui, ready: &mut Ready, staging: Option<&String>) -> Option<Action> {
    if ready.report.unfinished {
        ui.label("The last move is not finished. Do not delete any drive.");
        return big_button(ui, "Continue", true).then_some(Action::Run(Task::Continue));
    }
    let Some(plan) = &ready.report.plan else {
        for finding in &ready.report.findings {
            if let Finding::Blocker(text) = finding {
                ui.colored_label(red(ui), text.replace(" (--staging-path)", ""));
            }
        }
        return None;
    };

    let max = plan.max_give_gb;
    let before = ready.give_gb;
    ui.spacing_mut().slider_width = (ui.available_width() - 110.0).max(150.0);
    let label = ui.label("Space to move");
    ui.add(egui::Slider::new(&mut ready.give_gb, 1..=max).suffix(" GB"))
        .labelled_by(label.id);
    if ready.give_gb != before {
        ready.report = plan::make_plan(&ready.snapshot, &options(ready.give_gb));
    }
    let plan = ready.report.plan.as_ref()?;
    draw_bar(ui, "Now", &plan.before);
    draw_bar(ui, "After", &plan.after);

    let blocker = start_blocker(&ready.snapshot);
    if let Some(text) = &blocker {
        ui.colored_label(red(ui), text);
    }
    if big_button(ui, "Start", blocker.is_none()) {
        ready.confirm = Some(Confirm::default());
    }
    show_details(ui, &ready.report, plan);

    let answer = ask(ui, &ready.snapshot, ready.confirm.as_mut()?)?;
    ready.confirm = None;
    answer.then(|| {
        Action::Run(Task::Move {
            target: ready.snapshot.layout.target_letter.clone(),
            give_gb: ready.give_gb,
            staging: staging.cloned(),
        })
    })
}

/// Things that do not matter for a plan, but do for the real run.
fn start_blocker(snapshot: &Snapshot) -> Option<String> {
    let details = snapshot.details.as_ref()?;
    let donor = &plan::find_drives(&snapshot.layout).ok()?.donor.letter;
    if details.planner_on_donor {
        return Some(format!("Move this app off {donor}: first."));
    }
    if details.programs.is_empty() {
        return None;
    }
    let mut names: Vec<&str> = details.programs.iter().map(|p| p.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    let more = if names.len() > 5 { ", ..." } else { "" };
    names.truncate(5);
    Some(format!("Close these first: {}{more}", names.join(", ")))
}

/// The one question before the disk is changed. `None` = not answered yet.
fn ask(ui: &mut egui::Ui, snapshot: &Snapshot, confirm: &mut Confirm) -> Option<bool> {
    let details = snapshot.details.as_ref()?;
    let donor = plan::find_drives(&snapshot.layout)
        .ok()?
        .donor
        .letter
        .clone();
    let target_on = details
        .target_bit_locker
        .as_ref()
        .is_some_and(|b| b.protection == "On");
    let donor_on = details
        .donor_bit_locker
        .as_ref()
        .is_some_and(|b| b.status != "FullyDecrypted");

    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("confirm")).show(ui.ctx(), |ui| {
        ui.set_max_width(420.0);
        ui.heading(format!("{donor}: will be erased and rebuilt"));
        ui.label("Your files are copied and checked first, then put back.");
        if donor_on {
            ui.colored_label(amber(ui), format!("{donor}: will no longer be encrypted."));
        }
        if !details.links.is_empty() {
            let text = format!("{} folder link(s) will be lost.", details.links.len());
            ui.colored_label(amber(ui), text);
        }
        if details.on_battery {
            ui.colored_label(amber(ui), "Plug in the charger.");
        }
        ui.checkbox(&mut confirm.backup, "I have a backup");
        let needs_key = target_on || donor_on;
        if needs_key {
            ui.checkbox(&mut confirm.key, "I saved my BitLocker recovery key");
        }
        let ready = confirm.backup && (confirm.key || !needs_key);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    ready,
                    egui::Button::new(format!("Erase and rebuild {donor}:")),
                )
                .clicked()
            {
                answer = Some(true);
            }
            if ui.button("Cancel").clicked() {
                answer = Some(false);
            }
        });
    });
    if answer.is_none() && modal.should_close() {
        answer = Some(false);
    }
    answer
}

fn show_details(ui: &mut egui::Ui, report: &Report, plan: &Plan) {
    egui::CollapsingHeader::new("Details").show(ui, |ui| {
        for (i, step) in plan.steps.iter().enumerate() {
            ui.label(format!("{}. {step}", i + 1));
        }
        ui.separator();
        for finding in &report.findings {
            match finding {
                Finding::Warning(text) => ui.colored_label(amber(ui), text),
                Finding::Ok(text) | Finding::Blocker(text) => ui.label(text),
            };
        }
        ui.label("Restore points and the recycle bin of the data drive are lost.");
    });
}

fn show_progress(ui: &mut egui::Ui, progress: &Progress) {
    let text = match (progress.steps, progress.step) {
        (10, 1 | 2) => "Making room",
        (10, 3) => "Copying your files",
        (10, 4 | 5) => "Removing the old drive",
        (10, 6) => "Making the drive bigger",
        (10, 7) => "Creating the new drive",
        (10, 8) => "Putting your files back",
        (10, 9 | 10) => "Finishing",
        (0, _) => "Checking",
        _ => "Working",
    };
    ui.horizontal(|ui| {
        ui.spinner();
        ui.heading(format!("{text}..."));
    });
    let done = progress.step.saturating_sub(1) as f32 / progress.steps.max(1) as f32;
    ui.add(egui::ProgressBar::new(done).desired_height(22.0));
    if progress.steps > 0 {
        ui.label(format!("Step {} of {}", progress.step, progress.steps));
    }
    ui.label("Keep the computer on. Large drives can take hours.");
}

/// Returns true when the button was pressed.
fn show_end(ui: &mut egui::Ui, problem: Option<&Progress>) -> bool {
    let Some(problem) = problem else {
        ui.colored_label(green(ui), RichText::new("Done").heading());
        ui.label("Your files are back in place.");
        return big_button(ui, "OK", true);
    };
    ui.colored_label(red(ui), RichText::new("Stopped").heading());
    ui.label(match &problem.stopped {
        Some(text) => text.as_str(),
        None => "ezmv ended unexpectedly.",
    });
    if let Some(state) = &problem.state {
        ui.label(RichText::new(state).strong());
    }
    big_button(ui, "Check again", true)
}

fn big_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
    let button = egui::Button::new(RichText::new(text).size(18.0).color(Color32::WHITE))
        .fill(Color32::from_rgb(0x1F, 0x5F, 0xAD))
        .min_size(egui::vec2(140.0, 40.0));
    ui.add_enabled(enabled, button).clicked()
}

/// One row of partitions, with widths in proportion to their sizes.
fn draw_bar(ui: &mut egui::Ui, title: &str, blocks: &[Block]) {
    const HEIGHT: f32 = 52.0;
    const GAP: f32 = 3.0;
    const MIN_WIDTH: f32 = 84.0;

    ui.label(title);
    let size = egui::vec2(ui.available_width(), HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let text: Vec<String> = blocks
        .iter()
        .map(|b| format!("{} {} GB", b.name, gb(b.size)))
        .collect();
    let spoken = format!("{title}: {}", text.join(", "));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, spoken.as_str()));

    let last = blocks.len().saturating_sub(1);
    let mut x = rect.left();
    let widths = bar_widths(blocks, rect.width() - GAP * last as f32, MIN_WIDTH);
    for (i, (block, width)) in blocks.iter().zip(widths).enumerate() {
        let part = egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(width, HEIGHT));
        let color = match i {
            0 => Color32::from_rgb(0x1F, 0x5F, 0xAD),
            _ if i == last => Color32::from_rgb(0x1E, 0x74, 0x49),
            _ => Color32::from_rgb(0x66, 0x66, 0x6E),
        };
        let painter = ui.painter().with_clip_rect(part);
        painter.rect(part, 4.0, color, Stroke::NONE, egui::StrokeKind::Inside);
        let line = |y: f32, text: String, size: f32| {
            painter.text(
                egui::pos2(part.center().x, part.top() + y),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(size),
                Color32::WHITE,
            );
        };
        line(17.0, block.name.clone(), 15.0);
        line(36.0, format!("{} GB", gb(block.size)), 13.0);
        x += width + GAP;
    }
}

/// Splits the width by size, but keeps small partitions wide enough to read.
fn bar_widths(blocks: &[Block], width: f32, min: f32) -> Vec<f32> {
    let min = min.min(width / blocks.len().max(1) as f32);
    let spare = width - min * blocks.len() as f32;
    let total: f32 = blocks.iter().map(|b| b.size as f32).sum();
    blocks
        .iter()
        .map(|b| min + spare * b.size as f32 / total.max(1.0))
        .collect()
}

fn pick(ui: &egui::Ui, dark: (u8, u8, u8), light: (u8, u8, u8)) -> Color32 {
    let (r, g, b) = if ui.visuals().dark_mode { dark } else { light };
    Color32::from_rgb(r, g, b)
}
fn red(ui: &egui::Ui) -> Color32 {
    pick(ui, (0xFF, 0x8A, 0x80), (0xB3, 0x1D, 0x1D))
}
fn amber(ui: &egui::Ui) -> Color32 {
    pick(ui, (0xF2, 0xC1, 0x4E), (0x85, 0x55, 0x00))
}
fn green(ui: &egui::Ui) -> Color32 {
    pick(ui, (0x7F, 0xD8, 0xA0), (0x1B, 0x6B, 0x3C))
}
