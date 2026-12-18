//! Drives the interface from a text file and saves screenshots, for checking the views without
//! touching the mouse. Development only: `cargo run --features ui-script`, with
//! `FGT_SCRIPT=<file>` set. One step per line:
//!
//! ```text
//! wait 500            milliseconds
//! click 80,165        also: rclick, dbl, move, drag x0,y0,x1,y1
//! text some words     typed into the focused field
//! copy                what Ctrl+C sends
//! wheel 400,600,0,-120  scroll at x,y by dx,dy points
//! key Ctrl+Shift+B    egui key names
//! shot out.bmp
//! exit
//! ```

use egui::{Event, Key, Modifiers, PointerButton, Pos2};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub struct Script {
    steps: VecDeque<String>,
    /// Events of the current step, one batch per frame.
    frames: VecDeque<Vec<Event>>,
    resume_at: Instant,
    shot: Option<String>,
}

impl Script {
    pub fn from_env() -> Option<Self> {
        let file = std::env::var_os("FGT_SCRIPT")?;
        let text = std::fs::read_to_string(file).ok()?;
        Some(Self {
            steps: text.lines().map(str::to_string).collect(),
            frames: VecDeque::new(),
            resume_at: Instant::now(),
            shot: None,
        })
    }

    /// Adds this frame's events.
    pub fn feed(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        ctx.request_repaint();
        // The real pointer would interfere.
        input.events.retain(|e| {
            !matches!(
                e,
                Event::PointerMoved(_) | Event::PointerGone | Event::PointerButton { .. }
            )
        });
        for e in &input.events {
            if let (Event::Screenshot { image, .. }, Some(path)) = (e, self.shot.take()) {
                let _ = std::fs::write(path, bmp(image));
            }
        }
        input.focused = true;
        if let Some(batch) = self.frames.pop_front() {
            if let Some(Event::Key { modifiers, .. } | Event::PointerButton { modifiers, .. }) =
                batch.last()
            {
                input.modifiers = *modifiers;
            }
            input.events.extend(batch);
            return;
        }
        if self.shot.is_some() || Instant::now() < self.resume_at {
            return;
        }
        let Some(step) = self.steps.pop_front() else {
            return;
        };
        self.start(step.trim(), ctx);
    }

    fn start(&mut self, step: &str, ctx: &egui::Context) {
        let (op, arg) = step.split_once(' ').unwrap_or((step, ""));
        let numbers: Vec<f32> = arg
            .split(',')
            .filter_map(|n| n.trim().parse().ok())
            .collect();
        let at = |i: usize| match numbers.get(i..i + 2) {
            Some(&[x, y]) => Pos2::new(x, y),
            _ => Pos2::ZERO,
        };
        let button = |pos, pressed, button| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut press = |pos, which| {
            self.frames.push_back(vec![Event::PointerMoved(pos)]);
            self.frames.push_back(vec![button(pos, true, which)]);
            self.frames.push_back(vec![button(pos, false, which)]);
        };
        match op {
            "wait" => {
                let ms = numbers.first().map_or(0, |n| *n as u64);
                self.resume_at = Instant::now() + Duration::from_millis(ms);
            }
            "move" => self.frames.push_back(vec![Event::PointerMoved(at(0))]),
            "click" => press(at(0), PointerButton::Primary),
            "rclick" => press(at(0), PointerButton::Secondary),
            "dbl" => {
                press(at(0), PointerButton::Primary);
                press(at(0), PointerButton::Primary);
            }
            "drag" => {
                let (a, b) = (at(0), at(2));
                let left = PointerButton::Primary;
                self.frames.push_back(vec![Event::PointerMoved(a)]);
                self.frames.push_back(vec![button(a, true, left)]);
                for i in 1..=8 {
                    let p = a + (b - a) * (i as f32 / 8.0);
                    self.frames.push_back(vec![Event::PointerMoved(p)]);
                }
                self.frames.push_back(vec![button(b, false, left)]);
            }
            "text" => self.frames.push_back(vec![Event::Text(arg.to_string())]),
            // What egui-winit sends for Ctrl+C.
            "copy" => self.frames.push_back(vec![Event::Copy]),
            "wheel" => {
                // At x,y: move there, then scroll by dx,dy points.
                let delta = egui::vec2(
                    numbers.get(2).copied().unwrap_or(0.0),
                    numbers.get(3).copied().unwrap_or(0.0),
                );
                self.frames.push_back(vec![Event::PointerMoved(at(0))]);
                self.frames.push_back(vec![Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta,
                    modifiers: Modifiers::NONE,
                }]);
            }
            "key" => {
                let mut modifiers = Modifiers::NONE;
                for part in arg.split('+') {
                    match part {
                        "Ctrl" => modifiers = modifiers | Modifiers::COMMAND | Modifiers::CTRL,
                        "Shift" => modifiers |= Modifiers::SHIFT,
                        name => {
                            if let Some(key) = Key::from_name(name) {
                                for pressed in [true, false] {
                                    self.frames.push_back(vec![Event::Key {
                                        key,
                                        physical_key: None,
                                        pressed,
                                        repeat: false,
                                        modifiers,
                                    }]);
                                }
                            }
                        }
                    }
                }
            }
            "shot" => {
                self.shot = Some(arg.to_string());
                let shot = egui::ViewportCommand::Screenshot(egui::UserData::default());
                ctx.send_viewport_cmd(shot);
            }
            "exit" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            _ => {}
        }
    }
}

/// 32-bit BMP, top row first.
fn bmp(image: &egui::ColorImage) -> Vec<u8> {
    let [w, h] = image.size;
    let size = u32::try_from(w * h * 4).unwrap_or(0);
    let (w, h) = (w as i32, h as i32);
    let mut out = Vec::with_capacity(54 + size as usize);
    out.extend(b"BM");
    for n in [54 + size, 0, 54, 40] {
        out.extend(n.to_le_bytes());
    }
    out.extend(w.to_le_bytes());
    out.extend((-h).to_le_bytes());
    out.extend([1, 0, 32, 0]);
    for n in [0, size, 0, 0, 0, 0] {
        out.extend(n.to_le_bytes());
    }
    for px in &image.pixels {
        out.extend([px.b(), px.g(), px.r(), 255]);
    }
    out
}
