//! Reaction benchmark, after OpenAI's Skydive demo: a 16x16 grid where one
//! bright blue square is lit at a time; clicking it moves it to another cell
//! at once. Reported: clicks per minute and average reaction time (square
//! shown → click), next to the published numbers (screenshot loop: 12.1/min,
//! 4,507 ms; Skydive: 213/min, 271 ms and 322/min, 178 ms).
//!
//! * `open-skydive --reaction-test [--seconds 60]` opens the test window for a
//!   person or an agent. The clock starts with the first click on the
//!   square. Results go to stdout as one JSON line and to
//!   `<data dir>/bench/reaction-<timestamp>.json`.
//! * `open-skydive --bench-reflex [--seconds 30]` runs the test window as a
//!   subprocess and plays it with the local reflex engine (no model), then
//!   prints both sides' measurements. Needs Screen Recording and
//!   Accessibility permission for the terminal running it.

use crate::config::Config;
use crate::reflex::{self, ReflexAction, ReflexSpec};
use anyhow::{anyhow, bail, Context as _, Result};
use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Stroke};
use std::io::BufRead;
use std::time::{Duration, Instant};

const GRID: usize = 16;
const CELL: f32 = 28.0;
const GAP: f32 = 2.0;
const PAD: f32 = 36.0;
const PANEL: f32 = 280.0;
const GRID_SIDE: f32 = GRID as f32 * CELL + (GRID as f32 + 1.0) * GAP;
const WIN_W: f32 = PAD + GRID_SIDE + PAD + PANEL + PAD;
const WIN_H: f32 = PAD + GRID_SIDE + PAD;

/// The lit square's colour (also what `--bench-reflex` tells the reflex to find).
pub const TARGET_HEX: &str = "#4f9cff";
const TARGET: Color32 = Color32::from_rgb(0x4f, 0x9c, 0xff);
const NAVY: Color32 = Color32::from_rgb(0x0c, 0x18, 0x30);
const LINES: Color32 = Color32::from_rgb(0x3a, 0x4c, 0x70);
const DIM: Color32 = Color32::from_rgb(0x9a, 0xa3, 0xb5);

/// Published numbers this benchmark is compared against.
const REFERENCE: [(&str, f64, f64); 3] = [
    ("screenshot loop", 12.1, 4507.0),
    ("Skydive", 213.0, 271.0),
    ("Skydive (fast)", 322.0, 178.0),
];

struct Opts {
    seconds: f64,
    at: Option<(f32, f32)>,
    auto: bool,
}

/// Handle `--reaction-test` / `--bench-reflex` (with `--seconds N`); `None`
/// when neither is present so normal startup continues.
pub fn from_args(args: &[String]) -> Option<Result<()>> {
    let test = args.iter().any(|a| a == "--reaction-test");
    let reflex = args.iter().any(|a| a == "--bench-reflex");
    if !test && !reflex {
        return None;
    }
    Some(parse_opts(args, if reflex { 30.0 } else { 60.0 }).and_then(|o| {
        if reflex { bench_reflex(o.seconds) } else { run_window(o) }
    }))
}

fn parse_opts(args: &[String], default_seconds: f64) -> Result<Opts> {
    let mut o = Opts { seconds: default_seconds, at: None, auto: false };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--reaction-test" | "--bench-reflex" => {}
            "--seconds" => {
                let v = it.next().ok_or_else(|| anyhow!("--seconds needs a number"))?;
                o.seconds = v.parse::<f64>().ok().filter(|s| *s >= 1.0 && *s <= 3600.0)
                    .ok_or_else(|| anyhow!("--seconds must be 1-3600, got {v:?}"))?;
            }
            "--at" => {
                let v = it.next().ok_or_else(|| anyhow!("--at needs X,Y"))?;
                let (x, y) = v.split_once(',').ok_or_else(|| anyhow!("--at needs X,Y"))?;
                o.at = Some((x.trim().parse()?, y.trim().parse()?));
            }
            "--auto" => o.auto = true,
            other => bail!("unknown benchmark argument {other:?} (see --help)"),
        }
    }
    Ok(o)
}

// ----------------------------------------------------------------------
// Stats
// ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub hits: usize,
    pub misses: u32,
    pub elapsed_s: f64,
    pub clicks_per_min: f64,
    pub avg_ms: Option<f64>,
    pub median_ms: Option<f64>,
    pub p90_ms: Option<f64>,
    pub min_ms: Option<f64>,
    pub max_ms: Option<f64>,
}

/// Nearest-rank percentile of sorted values.
fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil().max(1.0) as usize;
    Some(sorted[rank.min(sorted.len()) - 1])
}

pub fn summarize(reactions_ms: &[f64], misses: u32, elapsed_s: f64) -> Summary {
    let mut sorted = reactions_ms.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    Summary {
        hits: sorted.len(),
        misses,
        elapsed_s,
        clicks_per_min: if elapsed_s > 0.0 { sorted.len() as f64 * 60.0 / elapsed_s } else { 0.0 },
        avg_ms: reflex::mean(&sorted),
        median_ms: percentile(&sorted, 50.0),
        p90_ms: percentile(&sorted, 90.0),
        min_ms: sorted.first().copied(),
        max_ms: sorted.last().copied(),
    }
}

impl Summary {
    pub fn to_json(&self, seconds: f64) -> serde_json::Value {
        let r = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
        serde_json::json!({
            "test": "reaction",
            "grid": GRID,
            "seconds": seconds,
            "elapsed_s": (self.elapsed_s * 100.0).round() / 100.0,
            "hits": self.hits,
            "misses": self.misses,
            "clicks_per_min": (self.clicks_per_min * 10.0).round() / 10.0,
            "avg_reaction_ms": r(self.avg_ms),
            "median_reaction_ms": r(self.median_ms),
            "p90_reaction_ms": r(self.p90_ms),
            "min_reaction_ms": r(self.min_ms),
            "max_reaction_ms": r(self.max_ms),
            "timestamp": chrono::Local::now().to_rfc3339(),
        })
    }
}

// ----------------------------------------------------------------------
// Grid geometry
// ----------------------------------------------------------------------

fn cell_rect(grid: Rect, (col, row): (usize, usize)) -> Rect {
    let min = grid.min + vec2(GAP + col as f32 * (CELL + GAP), GAP + row as f32 * (CELL + GAP));
    Rect::from_min_size(min, vec2(CELL, CELL))
}

/// The cell under `pos`, if it is on a cell (not on a grid line or outside).
fn cell_at(grid: Rect, pos: Pos2) -> Option<(usize, usize)> {
    let d = pos - grid.min;
    if d.x < 0.0 || d.y < 0.0 {
        return None;
    }
    let pitch = CELL + GAP;
    let (col, row) = (((d.x - GAP) / pitch).floor(), ((d.y - GAP) / pitch).floor());
    if col < 0.0 || row < 0.0 || col >= GRID as f32 || row >= GRID as f32 {
        return None;
    }
    let c = (col as usize, row as usize);
    cell_rect(grid, c).contains(pos).then_some(c)
}

/// xorshift64*: enough randomness for picking cells, no dependency.
struct Rng(u64);

impl Rng {
    fn seeded() -> Self {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self(t | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// A random cell other than `not`.
    fn cell(&mut self, not: (usize, usize)) -> (usize, usize) {
        loop {
            let n = (self.next() % (GRID * GRID) as u64) as usize;
            let c = (n % GRID, n / GRID);
            if c != not {
                return c;
            }
        }
    }
}

// ----------------------------------------------------------------------
// The test window
// ----------------------------------------------------------------------

struct ReactionApp {
    seconds: f64,
    auto: bool,
    rng: Rng,
    cell: (usize, usize),
    /// When the current square was first painted.
    shown_at: Option<Instant>,
    started: Option<Instant>,
    reactions: Vec<f64>,
    misses: u32,
    finished: Option<(Instant, Summary)>,
    focused: bool,
}

impl ReactionApp {
    fn new(seconds: f64, auto: bool) -> Self {
        let mut rng = Rng::seeded();
        let cell = rng.cell((GRID, GRID));
        Self {
            seconds,
            auto,
            rng,
            cell,
            shown_at: None,
            started: None,
            reactions: Vec::new(),
            misses: 0,
            finished: None,
            focused: false,
        }
    }

    fn press(&mut self, grid: Rect, pos: Pos2, now: Instant) {
        match cell_at(grid, pos) {
            Some(c) if c == self.cell => {
                if self.started.is_none() {
                    self.started = Some(now);
                } else if let Some(t) = self.shown_at {
                    self.reactions.push(now.duration_since(t).as_secs_f64() * 1000.0);
                }
                self.cell = self.rng.cell(self.cell);
                self.shown_at = None;
            }
            Some(_) if self.started.is_some() => self.misses += 1,
            _ => {}
        }
    }

    fn finish(&mut self, now: Instant) {
        let s = summarize(&self.reactions, self.misses, self.seconds);
        let json = s.to_json(self.seconds);
        println!("{json}");
        match save_result(&json) {
            Ok(path) => log::info!("reaction test results saved to {}", path.display()),
            Err(e) => log::warn!("saving reaction test results: {e:#}"),
        }
        self.finished = Some((now, s));
    }

    fn live(&self, now: Instant) -> Summary {
        match &self.finished {
            Some((_, s)) => s.clone(),
            None => {
                let elapsed = self.started.map_or(0.0, |t| now.duration_since(t).as_secs_f64());
                summarize(&self.reactions, self.misses, elapsed)
            }
        }
    }
}

fn save_result(json: &serde_json::Value) -> Result<std::path::PathBuf> {
    let dir = Config::data_dir().join("bench");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("reaction-{}.json", chrono::Local::now().format("%Y%m%d-%H%M%S")));
    std::fs::write(&path, serde_json::to_string_pretty(json)?)?;
    Ok(path)
}

fn bold(p: &egui::Painter, pos: Pos2, align: Align2, text: &str, size: f32, color: Color32) {
    let font = FontId::proportional(size);
    p.text(pos + vec2(0.6, 0.0), align, text, font.clone(), color);
    p.text(pos, align, text, font, color);
}

impl eframe::App for ReactionApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 1.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        let ctx = ui.ctx().clone();
        if !self.focused {
            self.focused = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        let area = ctx.content_rect();
        let grid = Rect::from_min_size(area.min + vec2(PAD, PAD), vec2(GRID_SIDE, GRID_SIDE));

        if self.finished.is_none() {
            let presses: Vec<Pos2> = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. } => Some(*pos),
                        _ => None,
                    })
                    .collect()
            });
            for pos in presses {
                self.press(grid, pos, now);
            }
            if self.started.is_some_and(|t| now.duration_since(t).as_secs_f64() >= self.seconds) {
                self.finish(now);
            }
        }

        // --- paint ---------------------------------------------------
        let p = ui.painter();
        p.rect_filled(area, 0.0, Color32::BLACK);
        p.rect_filled(grid, 0.0, LINES);
        for row in 0..GRID {
            for col in 0..GRID {
                p.rect_filled(cell_rect(grid, (col, row)), 0.0, NAVY);
            }
        }
        if self.finished.is_none() {
            p.rect_filled(cell_rect(grid, self.cell), 0.0, TARGET);
        }

        let px = grid.max.x + PAD;
        let centre = pos2(px + PANEL / 2.0, area.min.y + PAD + 95.0);
        let radius = 80.0;
        let left = match (&self.finished, self.started) {
            (Some(_), _) => 0.0,
            (None, Some(t)) => (self.seconds - now.duration_since(t).as_secs_f64()).max(0.0),
            (None, None) => self.seconds,
        };
        p.circle_stroke(centre, radius, Stroke::new(10.0, Color32::from_gray(40)));
        let frac = (left / self.seconds).clamp(0.0, 1.0) as f32;
        if frac > 0.0 {
            let steps = (120.0 * frac).ceil().max(2.0) as usize;
            let pts: Vec<Pos2> = (0..=steps)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * frac * i as f32 / steps as f32;
                    centre + radius * vec2(a.cos(), a.sin())
                })
                .collect();
            p.add(egui::Shape::line(pts, Stroke::new(10.0, Color32::WHITE)));
        }
        bold(p, centre, Align2::CENTER_CENTER, &format!("{:.0}", left.ceil()), 44.0, Color32::WHITE);

        let s = self.live(now);
        let mut y = centre.y + radius + 40.0;
        p.text(pos2(px, y), Align2::LEFT_TOP, "Clicks / min", FontId::proportional(16.0), DIM);
        y += 22.0;
        bold(p, pos2(px, y), Align2::LEFT_TOP, &format!("{:.1}", s.clicks_per_min), 40.0, Color32::WHITE);
        y += 58.0;
        p.text(pos2(px, y), Align2::LEFT_TOP, "Avg. reaction (ms)", FontId::proportional(16.0), DIM);
        y += 22.0;
        let avg = s.avg_ms.map_or("–".to_string(), |v| format!("{v:.0}"));
        bold(p, pos2(px, y), Align2::LEFT_TOP, &avg, 40.0, Color32::WHITE);
        y += 62.0;
        let hint = match (&self.finished, self.started) {
            (Some(_), _) => format!("Done: {} hits, {} misses.\nResults printed and saved.", s.hits, s.misses),
            (None, None) => "Click the blue square to start.".to_string(),
            (None, Some(_)) => format!("{} hits · {} misses", s.hits, s.misses),
        };
        p.text(pos2(px, y), Align2::LEFT_TOP, hint, FontId::proportional(14.0), DIM);

        // The square counts as shown once it has been painted.
        if self.finished.is_none() && self.shown_at.is_none() {
            self.shown_at = Some(Instant::now());
        }
        match &self.finished {
            Some((at, _)) if self.auto && at.elapsed() > Duration::from_millis(1500) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            _ => ctx.request_repaint(),
        }
    }
}

fn run_window(o: Opts) -> Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Open Skydive · Reaction test")
        .with_app_id("open-skydive-reaction-test")
        .with_inner_size(vec2(WIN_W, WIN_H))
        .with_resizable(false)
        .with_active(true);
    if let Some((x, y)) = o.at {
        viewport = viewport.with_position(pos2(x, y));
    }
    if o.auto {
        viewport = viewport.with_always_on_top();
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let app = ReactionApp::new(o.seconds, o.auto);
    eframe::run_native("Open Skydive Reaction Test", options, Box::new(move |_| Ok(Box::new(app))))
        .map_err(|e| anyhow!("reaction test window: {e}"))
}

// ----------------------------------------------------------------------
// --bench-reflex
// ----------------------------------------------------------------------

fn bench_reflex(seconds: f64) -> Result<()> {
    if !crate::capture::LiveFeed::screen_access(false) {
        bail!(
            "Screen Recording permission is missing for this terminal/app. Grant it in System \
             Settings → Privacy & Security → Screen Recording, then run again."
        );
    }
    let screen = crate::ui::primary_screen_size();
    let (x, y) = (((screen.x - WIN_W) / 2.0).max(0.0).round(), ((screen.y - WIN_H) / 2.0).max(40.0).round());
    let exe = std::env::current_exe().context("finding our own executable")?;
    let mut child = std::process::Command::new(exe)
        .args(["--reaction-test", "--seconds", &format!("{seconds}"), "--at", &format!("{x},{y}"), "--auto"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .context("starting the reaction test window")?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout from the test window"))?;
    let (tx, rx) = crossbeam_channel::bounded::<serde_json::Value>(1);
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines().map_while(|l| l.ok()) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                let _ = tx.send(v);
                break;
            }
        }
    });

    let result = play(seconds, (x as i32, y as i32));
    let bench = rx.recv_timeout(Duration::from_secs(10)).ok();
    if bench.is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    let report = result?;

    println!("\nreflex engine (its own view):\n  {}", report.summary());
    let Some(b) = bench else {
        bail!("the test window gave no results (was it clicked at all?)");
    };
    println!("\nreaction test window (authoritative):\n  {b}");
    let cpm = b["clicks_per_min"].as_f64().unwrap_or(0.0);
    let avg = b["avg_reaction_ms"].as_f64().unwrap_or(f64::INFINITY);
    println!("\ncomparison (clicks/min, avg reaction ms):");
    for (name, c, r) in REFERENCE {
        println!("  {name:<18} {c:>7.1} {r:>8.0}");
    }
    println!("  {:<18} {cpm:>7.1} {avg:>8.0}", "Open Skydive reflex");
    let pass = cpm >= 300.0 && avg < 180.0;
    println!(
        "\ntarget ≥300 clicks/min and <180 ms: {}",
        if pass { "PASS" } else { "NOT MET" }
    );
    Ok(())
}

/// Title bars are 0–28 points tall depending on the macOS version and style.
const MAX_TITLE_BAR: i32 = 28;

/// The screen area to watch for a window whose outer top-left is `at`: the
/// grid plus a little slack, sized so that whatever the title bar height
/// (0..=MAX_TITLE_BAR) it covers the whole grid yet stays inside the window,
/// so nothing outside it (a blue wallpaper, another app) can ever be clicked.
fn grid_region((x, y): (i32, i32)) -> (i32, i32, i32, i32) {
    let (pad, side, slack) = (PAD as i32, GRID_SIDE.ceil() as i32, 8);
    (x + pad - slack, y + pad - slack, side + 2 * slack, side + 2 * slack + MAX_TITLE_BAR)
}

/// Wait for the test window's square, then run the reflex on it.
fn play(seconds: f64, (x, y): (i32, i32)) -> Result<reflex::Report> {
    let region = grid_region((x, y));
    let target = reflex::parse_hex(TARGET_HEX).ok_or_else(|| anyhow!("bad target colour"))?;
    let spec = ReflexSpec {
        target,
        tolerance: 48,
        region: None,
        min_size: 12,
        action: ReflexAction::Click,
        seconds: seconds + 5.0,
        max_hits: None,
        stop_when_absent_seconds: Some(1.5),
    };
    wait_for_target(&spec, region, Duration::from_secs(20))?;

    let shared = crate::shared::Shared::new(Config::default());
    shared.running.store(true, std::sync::atomic::Ordering::SeqCst);
    // Takeover (move the mouse) and double-Esc stop work here too.
    crate::watch::start(shared.clone());
    let mut ctl = crate::control::Controller::new(shared.clone())?;
    let report = reflex::run(&mut ctl, &shared, &spec, Some(region))?;
    shared.running.store(false, std::sync::atomic::Ordering::SeqCst);
    Ok(report)
}

fn wait_for_target(spec: &ReflexSpec, region: (i32, i32, i32, i32), timeout: Duration) -> Result<()> {
    let stream = crate::capture::FastStream::open(Some(region), 30)?;
    let mut det = reflex::Detector::default();
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(f) = stream.next(Duration::from_millis(200))? {
            let m = reflex::Matcher { rgb: spec.target, tolerance: spec.tolerance, min_px: spec.min_size };
            let found = !det.find(&f.rgba, f.width, f.height, &m, None).is_empty();
            stream.recycle(f);
            if found {
                return Ok(());
            }
        }
    }
    bail!(
        "the test window's blue square never showed up in the capture (Screen Recording \
         permission, or the window opened somewhere else?)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_math() {
        let s = summarize(&[100.0, 300.0, 200.0, 400.0], 2, 2.0);
        assert_eq!(s.hits, 4);
        assert_eq!(s.misses, 2);
        assert_eq!(s.clicks_per_min, 120.0);
        assert_eq!(s.avg_ms, Some(250.0));
        assert_eq!(s.median_ms, Some(200.0));
        assert_eq!(s.p90_ms, Some(400.0));
        assert_eq!((s.min_ms, s.max_ms), (Some(100.0), Some(400.0)));
        let j = s.to_json(60.0);
        assert_eq!(j["clicks_per_min"], 120.0);
        assert_eq!(j["avg_reaction_ms"], 250.0);
        assert_eq!(j["grid"], 16);

        let empty = summarize(&[], 0, 0.0);
        assert_eq!((empty.clicks_per_min, empty.avg_ms, empty.p90_ms), (0.0, None, None));
        // 322 clicks in 60 s is 322/min.
        let v = vec![178.0; 322];
        assert_eq!(summarize(&v, 0, 60.0).clicks_per_min, 322.0);
    }

    #[test]
    fn percentiles_use_nearest_rank() {
        let v: Vec<f64> = (1..=10).map(f64::from).collect();
        assert_eq!(percentile(&v, 50.0), Some(5.0));
        assert_eq!(percentile(&v, 90.0), Some(9.0));
        assert_eq!(percentile(&v, 100.0), Some(10.0));
        assert_eq!(percentile(&v, 0.0), Some(1.0));
        assert_eq!(percentile(&[], 50.0), None);
    }

    #[test]
    fn grid_hit_testing() {
        let grid = Rect::from_min_size(pos2(100.0, 50.0), vec2(GRID_SIDE, GRID_SIDE));
        let c = cell_rect(grid, (3, 7));
        assert_eq!(cell_at(grid, c.center()), Some((3, 7)));
        assert_eq!(cell_at(grid, c.min), Some((3, 7)));
        // On the grid line between cells, and outside the grid.
        assert_eq!(cell_at(grid, c.min - vec2(1.0, 0.0)), None);
        assert_eq!(cell_at(grid, pos2(99.0, 60.0)), None);
        assert_eq!(cell_at(grid, grid.max + vec2(1.0, 1.0)), None);
        let last = cell_rect(grid, (GRID - 1, GRID - 1));
        assert_eq!(cell_at(grid, last.center()), Some((GRID - 1, GRID - 1)));
        assert!((last.max.x + GAP - grid.max.x).abs() < 1e-3);
    }

    #[test]
    fn clicks_drive_the_test() {
        let mut app = ReactionApp::new(60.0, false);
        let grid = Rect::from_min_size(pos2(0.0, 0.0), vec2(GRID_SIDE, GRID_SIDE));
        let t0 = Instant::now();
        // A miss before the start doesn't count; the first hit starts the clock.
        let wrong = app.rng.cell(app.cell);
        app.press(grid, cell_rect(grid, wrong).center(), t0);
        assert_eq!((app.misses, app.started), (0, None));
        let first = app.cell;
        app.press(grid, cell_rect(grid, first).center(), t0);
        assert_eq!(app.started, Some(t0));
        assert_ne!(app.cell, first, "the square moves at once");
        assert!(app.reactions.is_empty());
        app.shown_at = Some(t0);
        app.press(grid, cell_rect(grid, app.cell).center(), t0 + Duration::from_millis(150));
        assert_eq!(app.reactions, vec![150.0]);
        let wrong = app.rng.cell(app.cell);
        app.press(grid, cell_rect(grid, wrong).center(), t0 + Duration::from_millis(200));
        assert_eq!(app.misses, 1);
    }

    #[test]
    fn parses_benchmark_flags() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let o = parse_opts(&a(&["--reaction-test", "--seconds", "15", "--at", "10,20", "--auto"]), 60.0).unwrap();
        assert_eq!((o.seconds, o.at, o.auto), (15.0, Some((10.0, 20.0)), true));
        assert_eq!(parse_opts(&a(&["--bench-reflex"]), 30.0).unwrap().seconds, 30.0);
        assert!(parse_opts(&a(&["--reaction-test", "--seconds", "0"]), 60.0).is_err());
        assert!(parse_opts(&a(&["--reaction-test", "--bogus"]), 60.0).is_err());
        assert!(from_args(&a(&["--task", "x"])).is_none());
    }

    #[test]
    fn reflex_region_covers_the_grid_and_stays_in_the_window() {
        let at = (300, 200);
        let (rx, ry, rw, rh) = grid_region(at);
        for title in [0, 14, MAX_TITLE_BAR] {
            // Window content (inner) rect and grid rect in screen points.
            let (cx, cy) = (at.0, at.1 + title);
            let grid = (cx + PAD as i32, cy + PAD as i32, GRID_SIDE.ceil() as i32);
            assert!(rx <= grid.0 && ry <= grid.1, "title {title}");
            assert!(rx + rw >= grid.0 + grid.2 && ry + rh >= grid.1 + grid.2, "title {title}");
            assert!(rx >= cx && ry >= cy, "title {title}");
            assert!(rx + rw <= cx + WIN_W as i32 && ry + rh <= cy + WIN_H as i32 + 1, "title {title}");
        }
    }

    #[test]
    fn rng_never_repeats_the_cell() {
        let mut r = Rng(42);
        let mut c = (0, 0);
        for _ in 0..1000 {
            let n = r.cell(c);
            assert_ne!(n, c);
            assert!(n.0 < GRID && n.1 < GRID);
            c = n;
        }
    }
}
