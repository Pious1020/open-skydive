//! Open Skydive: an open-source, real-time computer-use agent.
//!
//! Type or talk; Open Skydive watches a live feed of your screen and operates
//! the mouse and keyboard while you watch, with an overlay for pointing and
//! drawing, instant takeover, review pauses before sensitive actions, and
//! any model you like (local or hosted).

mod advisor;
mod agent;
mod apps;
mod awake;
mod bridge;
mod ax;
mod bench;
mod capture;
mod config;
mod control;
mod decider;
mod demo;
mod guard;
mod instant;
mod intent;
mod lessons;
mod links;
mod llm;
mod mcp;
mod page;
mod realtime;
mod redact;
mod reflex;
mod shared;
mod skills;
mod speech;
mod timings;
mod tools;
mod transcript;
mod ui;
mod usage;
mod voice;
mod watch;

use std::sync::Arc;

const HELP: &str = "\
Open Skydive: turns words into actions on your computer.

USAGE:
    open-skydive [OPTIONS]

OPTIONS:
    --task <TEXT>     Start working on TEXT right away
    --demo            Show the interface with a scripted session (no model needed)
    --chat, --no-chat Open the chat window at launch, or don't (default: [behavior] open_chat_on_launch)
    --listen          Start listening at launch (a live call when [realtime] is on)
    --config-path     Print the config file location and exit
    --print-config    Print the effective config and exit
    --export-icon <PNG>  Write the 1024px app icon (used by the bundle script)
    --reaction-test [--seconds N]
                      Open the 16x16 reaction benchmark window (default 60 s); prints
                      the results as JSON and saves them under <data dir>/bench/
    --bench-reflex [--seconds N]
                      Run the reaction test in a subprocess and play it with the local
                      reflex engine (no model); prints both sides' results
    --ax-at <X> <Y> [TARGET] [RADIUS]
                      Print what is on screen at (X, Y) in screen points, and what a
                      click there meant for TARGET would do (moves nothing)
    --ax-click <X|-> <Y|-> <TARGET>
                      Test aid: check a click at (X, Y) meant for TARGET the way the
                      agent does, then click (moved or refused as the check says)
    --ax-type <TEXT>  Test aid: type TEXT where the focus is and report where it went
    --ax-press <X> <Y>
                      Test aid: press the button or link at (X, Y) through Accessibility
                      (the pointer stays put)
    --timings         Print p50/p90 per tool from the actions logged in timings.jsonl
    --mcp             Run an MCP server on stdin/stdout that gives tasks to the running
                      app (turn on \"Let other apps use Open Skydive\" in Settings)
    -h, --help        Show this help
    -V, --version     Show the version

ENVIRONMENT:
    OPEN_SKYDIVE_BASE_URL, OPEN_SKYDIVE_MODEL, OPEN_SKYDIVE_API_KEY, OPEN_SKYDIVE_PROVIDER
                      Override the [model] section
    OPEN_SKYDIVE_CONFIG_DIR, OPEN_SKYDIVE_DATA_DIR
                      Override where config and data live
    RUST_LOG          Log level (e.g. RUST_LOG=open_skydive=debug)
";

fn main() -> anyhow::Result<()> {
    let mut logger = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("open_skydive=info"));
    // Started from Finder there is no terminal and stderr goes nowhere: log to a file
    // next to the config instead (open-skydive.log, the previous run in .log.1).
    use std::io::IsTerminal;
    if !std::io::stderr().is_terminal() {
        let dir = config::Config::dir();
        let path = dir.join("open-skydive.log");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::rename(&path, dir.join("open-skydive.log.1"));
        if let Ok(f) = std::fs::File::create(&path) {
            logger.target(env_logger::Target::Pipe(Box::new(f)));
        }
    }
    logger.init();

    if let Some(result) = bench::from_args(&std::env::args().skip(1).collect::<Vec<_>>()) {
        return result;
    }
    let mut args = std::env::args().skip(1);
    let mut task: Option<String> = None;
    let mut demo = false;
    let mut chat_flag: Option<bool> = None;
    let mut listen = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("open-skydive {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--config-path" => {
                println!("{}", config::Config::path().display());
                return Ok(());
            }
            "--print-config" => {
                let cfg = config::Config::load()?;
                println!("{}", toml::to_string_pretty(&cfg)?);
                return Ok(());
            }
            "--task" => task = args.next(),
            "--demo" => demo = true,
            "--chat" => chat_flag = Some(true),
            "--no-chat" => chat_flag = Some(false),
            "--listen" => listen = true,
            "--export-icon" => {
                let path = args.next().unwrap_or_else(|| "icon.png".into());
                let icon = ui::icons::app_icon(1024);
                image::RgbaImage::from_raw(icon.width, icon.height, icon.rgba)
                    .ok_or_else(|| anyhow::anyhow!("icon size"))?
                    .save(&path)?;
                println!("{path}");
                return Ok(());
            }
            "--ax-click" => {
                // Test aid: check a click like the agent does, click, and put
                // the pointer back. Clicks for real.
                use enigo::Mouse;
                // X and Y of "-": click by name only, like a click without a point.
                let x: Option<f64> = args.next().and_then(|v| v.parse().ok());
                let y: Option<f64> = args.next().and_then(|v| v.parse().ok());
                let target = args.next().unwrap_or_default();
                let (x, y, under) = match (x, y) {
                    (Some(x), Some(y)) => (x, y, ax::element_at(x, y)),
                    _ => (720.0, 450.0, None),
                };
                let on = matches!(ax::decide((x, y), &target, under.clone(), &[]), ax::Check::Hit(_));
                let near = if on { Vec::new() } else { ax::labelled_near((x, y), ax::SNAP, &target) };
                let check = ax::decide((x, y), &target, under.clone(), &near);
                println!("check={check:?}");
                // The decider, like the agent: AX_REQUEST is the user's words.
                let cfg = config::Config::load().ok().and_then(|c| c.decider);
                let check = if cfg.is_some() && decider::unsure(&check, (x, y)) {
                    let mut all = ax::controls_near((x, y), 120.0);
                    all.extend(near);
                    let display = enigo::Enigo::new(&enigo::Settings::default())
                        .ok()
                        .and_then(|e| e.main_display().ok())
                        .map(|(w, h)| (w as f64, h as f64))
                        .unwrap_or((1440.0, 900.0));
                    let request = std::env::var("AX_REQUEST").unwrap_or_default();
                    let t = std::time::Instant::now();
                    let c = decider::settle(cfg.as_ref(), &request, &target, (x, y), under, all, check, display, || {
                        let img = capture::LiveFeed::primary_monitor().ok()?.capture_image().ok()?;
                        Some(capture::encode_frame(&img, 1280, 80).jpeg)
                    });
                    println!("decider check={c:?} in {:?}", t.elapsed());
                    c
                } else {
                    check
                };
                let at = match &check {
                    ax::Check::Moved { to, .. } => to.center(),
                    ax::Check::Wrong { .. } => {
                        println!("refused");
                        return Ok(());
                    }
                    ax::Check::Unknown => match ax::square_in(&target).and_then(|sq| {
                        let labels = ax::board_labels();
                        println!("board labels: {:?}", labels.iter().map(|e| (&e.label, e.center())).collect::<Vec<_>>());
                        ax::board_point(&labels, sq)
                    }) {
                        Some(p) => {
                            println!("board square at ({:.0}, {:.0})", p.0, p.1);
                            p
                        }
                        None => (x, y),
                    },
                    _ => (x, y),
                };
                let mut e = enigo::Enigo::new(&enigo::Settings::default()).map_err(|e| anyhow::anyhow!("{e}"))?;
                let back = e.location().unwrap_or((0, 0));
                control::fast::click(&mut e, at.0.round() as i32, at.1.round() as i32, enigo::Button::Left, 1)?;
                let _ = e.move_mouse(back.0, back.1, enigo::Coordinate::Abs);
                println!("clicked at ({:.0}, {:.0})", at.0, at.1);
                return Ok(());
            }
            "--screenshot" => {
                // Test aid: the main display, scaled like a live frame.
                let path = args.next().ok_or_else(|| anyhow::anyhow!("--screenshot PATH"))?;
                let img = capture::LiveFeed::primary_monitor()?.capture_image()?;
                let f = capture::encode_frame(&img, 1280, 80);
                std::fs::write(&path, &f.jpeg[..])?;
                println!("{path} {}x{}", f.width, f.height);
                return Ok(());
            }
            "--ax-type" => {
                // Test aid: type TEXT into whatever has focus, then report
                // where it went the way the agent does. Types for real.
                use enigo::Keyboard;
                let text = args.next().unwrap_or_default();
                let mut e = enigo::Enigo::new(&enigo::Settings::default()).map_err(|e| anyhow::anyhow!("{e}"))?;
                e.text(&text).map_err(|e| anyhow::anyhow!("{e}"))?;
                std::thread::sleep(std::time::Duration::from_millis(120));
                println!("typed={:?}", ax::typed(ax::focused(), &text));
                return Ok(());
            }
            "--ax-press" => {
                // Test aid: press the element at X Y (as the click check
                // reads it) through Accessibility; the pointer stays put.
                use enigo::Mouse;
                let x: f64 = args.next().and_then(|v| v.parse().ok()).ok_or_else(|| anyhow::anyhow!("--ax-press X Y"))?;
                let y: f64 = args.next().and_then(|v| v.parse().ok()).ok_or_else(|| anyhow::anyhow!("--ax-press X Y"))?;
                let pointer = || enigo::Enigo::new(&enigo::Settings::default()).ok().and_then(|e| e.location().ok());
                let before = pointer();
                let e = ax::element_at(x, y).ok_or_else(|| anyhow::anyhow!("nothing readable at ({x}, {y}); trusted={}", ax::trusted()))?;
                let t = std::time::Instant::now();
                let r = ax::press(&e);
                println!("press {} -> {r:?} in {:?}; pointer {before:?} -> {:?}", e.describe(), t.elapsed(), pointer());
                return Ok(());
            }
            "--mcp" => {
                // An MCP server on stdin/stdout that drives the running app.
                return bridge::serve_stdio();
            }
            "--timings" => {
                // p50/p90 per tool from the actions logged so far.
                let p = timings::path();
                let lines = std::fs::read_to_string(&p).unwrap_or_default();
                println!("{}\n{}", p.display(), timings::summary(&lines));
                return Ok(());
            }
            "--ax-at" => {
                let x: f64 = args.next().and_then(|v| v.parse().ok()).ok_or_else(|| anyhow::anyhow!("--ax-at X Y"))?;
                let y: f64 = args.next().and_then(|v| v.parse().ok()).ok_or_else(|| anyhow::anyhow!("--ax-at X Y"))?;
                let target = args.next().unwrap_or_default();
                let radius: f64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(ax::SNAP);
                let t = std::time::Instant::now();
                let under = ax::element_at(x, y);
                let near = ax::labelled_near((x, y), radius, &target);
                println!("trusted={} took={:?}", ax::trusted(), t.elapsed());
                println!("under={under:?}");
                for e in &near {
                    println!("near={e:?}");
                }
                println!("check={:?}", ax::decide((x, y), &target, under, &near));
                return Ok(());
            }
            other => anyhow::bail!("unknown argument {other:?} (see --help)"),
        }
    }

    let cfg = config::Config::load()?;
    log::info!(
        "model: {} at {} ({:?}, vision={}, tools={:?})",
        cfg.model.name,
        cfg.model.base_url,
        cfg.model.provider,
        cfg.model.vision,
        cfg.model.tool_protocol
    );
    skills::install_bundled();
    mcp::Hub::global().sync(&cfg.mcp.servers);
    let open_chat = chat_flag.unwrap_or(cfg.behavior.open_chat_on_launch && task.is_none() && !demo);
    let shared = shared::Shared::new(cfg);
    let usage = Arc::new(usage::Usage::load());
    if !demo && !capture::LiveFeed::screen_access(true) {
        shared.notice(
            "Screen Recording is off for Open Skydive. Turn it on in System Settings → \
             Privacy & Security → Screen Recording, then reopen the app.",
        );
    }
    let feed = capture::LiveFeed::start(shared.clone());
    watch::start(shared.clone());
    awake::start(shared.clone());
    let agent = agent::spawn(shared.clone(), feed.clone(), usage.clone());
    bridge::start(shared.clone(), agent.clone());
    if let Some(t) = task {
        let _ = agent.send(agent::AgentCmd::Message(t));
    }
    if listen {
        // Start listening (a live call, if set up) as soon as the bar opens.
        shared.ui.lock().mic_toggle = true;
    }
    if demo {
        let s = ui::primary_screen_size();
        demo::start(shared.clone(), (s.x, s.y));
    }

    ui::run(shared, agent, feed, usage, open_chat).map_err(|e| anyhow::anyhow!("ui: {e}"))?;
    Ok(())
}
