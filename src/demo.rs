//! `open-skydive --demo`: shows the whole interface without a model, by driving
//! the shared state through a scripted session (activity feed, thinking,
//! acting, a review countdown, overlay drawings and captions). Useful for
//! trying the look and feel and for screenshots.

use crate::shared::{Annotation, Caption, FeedKind, Mark, Review, Ripple, Shared, Status};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn start(shared: Arc<Shared>, screen: (f32, f32)) {
    std::thread::Builder::new()
        .name("demo".into())
        .spawn(move || run(shared, screen))
        .expect("spawn demo");
}

fn run(shared: Arc<Shared>, (w, h): (f32, f32)) {
    shared.demo.store(true, Ordering::SeqCst);
    let feed = [
        (FeedKind::User, "Teach me how to add a layer mask in my photo editor"),
        (FeedKind::Thought, "The photo editor is open; the Layers panel is on the right."),
        (FeedKind::Action, "Opening Layers panel"),
        (FeedKind::Action, "Circling \u{201c}Add layer mask\u{201d}"),
        (
            FeedKind::Assistant,
            "Select your layer, then click Add layer mask at the bottom of the Layers panel. I've circled it for you.",
        ),
        (FeedKind::User, "Got it. Now send the edited photo to the design channel"),
        (FeedKind::Thought, "Exporting, then attaching it in the chat app."),
        (FeedKind::Action, "Pressing cmd+shift+e"),
    ];
    for (k, t) in feed {
        shared.push_feed(k, t);
    }
    shared.running.store(true, Ordering::SeqCst);
    shared.agent_cursor_visible.store(true, Ordering::SeqCst);

    let target = (w * 0.72, h * 0.64);
    {
        let mut ui = shared.ui.lock();
        ui.annotations.push(Annotation {
            mark: Mark::Circle { x: target.0, y: target.1, r: 34.0 },
            label: Some("Add layer mask".into()),
            created: Instant::now(),
            ttl: Duration::from_secs(3600),
        });
        ui.annotations.push(Annotation {
            mark: Mark::Arrow { x1: w * 0.52, y1: h * 0.44, x2: target.0 - 40.0, y2: target.1 - 34.0 },
            label: None,
            created: Instant::now(),
            ttl: Duration::from_secs(3600),
        });
        ui.annotations.push(Annotation {
            mark: Mark::Box { x: w * 0.62, y: h * 0.22, w: w * 0.22, h: h * 0.08 },
            label: Some("Layers panel".into()),
            created: Instant::now(),
            ttl: Duration::from_secs(3600),
        });
        ui.captions.push(Caption {
            text: "Click Add layer mask at the bottom of the Layers panel.".into(),
            created: Instant::now(),
            ttl: Duration::from_secs(3600),
        });
    }

    let steps: Vec<(Status, (f32, f32))> = vec![
        (Status::Thinking, (w * 0.5, h * 0.42)),
        (Status::Acting("Clicking \u{201c}Export\u{201d}".into()), (w * 0.36, h * 0.18)),
        (Status::Acting("Typing \u{201c}Here's the edited photo\u{201d}".into()), (w * 0.45, h * 0.7)),
        (
            Status::Review(Review {
                description: "Clicking".into(),
                reason: "Send the photo to #design".into(),
                started: Instant::now(),
                duration: Duration::from_secs(4),
            }),
            (w * 0.66, h * 0.74),
        ),
    ];
    loop {
        for (status, (x, y)) in steps.iter().cloned() {
            if !shared.running.load(Ordering::SeqCst) {
                shared.running.store(true, Ordering::SeqCst);
            }
            shared.takeover.store(false, Ordering::SeqCst);
            let status = match status {
                Status::Review(mut r) => {
                    r.started = Instant::now();
                    Status::Review(r)
                }
                s => s,
            };
            let dur = if matches!(status, Status::Review(_)) { 4.2 } else { 2.2 };
            shared.set_status(status);
            // Glide the agent cursor to the target.
            let (sx, sy) = shared.agent_pos();
            let t0 = Instant::now();
            while t0.elapsed().as_secs_f32() < 0.5 {
                let k = t0.elapsed().as_secs_f32() / 0.5;
                let e = k * k * (3.0 - 2.0 * k);
                shared.set_agent_pos(
                    (sx as f32 + (x - sx as f32) * e) as i32,
                    (sy as f32 + (y - sy as f32) * e) as i32,
                );
                std::thread::sleep(Duration::from_millis(16));
            }
            shared.ui.lock().ripples.push(Ripple { x, y, created: Instant::now() });
            std::thread::sleep(Duration::from_secs_f32(dur - 0.5));
            if shared.stop_requested() {
                shared.stop.store(false, Ordering::SeqCst);
                shared.running.store(false, Ordering::SeqCst);
                shared.set_status(Status::Idle);
                shared.push_feed(FeedKind::System, "Stopped.");
                return;
            }
        }
    }
}
