//! The cut-down solver that the nonograms.org userscript puts in an iframe, in place of the site's
//! own: just the puzzle, with no editor and nothing to open or save (see
//! `NonogramGui::new_embedded`).
//!
//! The userscript hands over the puzzle in the address's `#` part: `#nnorg=` and the page's own
//! scrambled puzzle data (`d`) as JSON, URI-encoded. What goes back out is `postMessage`s to the
//! page around the frame, each an object with `source: "number-loom"` and a `type`:
//!
//! * `ready`: the puzzle loaded and is on screen.
//! * `error`: it didn't. `message` says why. (Also sent if the app panics, since that stops it.)
//! * `solved`: the puzzle came out right, and `secs` is how long it took, counted from the first
//!   move. Sent once per puzzle, even across reloads.
//!
//! Progress is kept in `localStorage`, per puzzle id, so that a reload (which a phone does to a
//! background tab all the time) doesn't lose it. It's just the cells and the time spent; the
//! puzzle itself always comes from the page.

// The parts that touch the browser are Wasm-only, which leaves some of the rest unused natively.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

use std::time::Duration;

use serde::{Deserialize, Serialize};
use web_time::Instant;

use super::{CellIdx, NonogramGui, Version};
use crate::puzzle::{Color, UNSOLVED};

/// How often (at most) progress is written down while it's changing.
const SAVE_EVERY: Duration = Duration::from_millis(500);

/// What's kept in `localStorage`.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct SavedProgress {
    /// Two hex digits per cell, row by row: the cell's color, or `ff` for unknown.
    cells: String,
    /// How long has been spent on it, in earlier visits and this one.
    secs: u64,
    /// Whether the solve has been reported (so that coming back to a finished puzzle doesn't
    /// report it again).
    solved: bool,
}

fn storage_key(id: u32) -> String {
    format!("number-loom.nonograms-org.{id}")
}

fn encode_cells(cells: &[Color]) -> String {
    cells.iter().map(|c| format!("{:02x}", c.0)).collect()
}

fn decode_cells(text: &str) -> Option<Vec<Color>> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len() / 2)
        .map(|i| {
            u8::from_str_radix(&text[2 * i..2 * i + 2], 16)
                .ok()
                .map(Color)
        })
        .collect()
}

/// Counts the time spent on the puzzle: from the first move until the solve, plus whatever
/// earlier visits had already spent. (The clock keeps going while the tab is hidden, as the
/// site's own does.)
#[derive(Default)]
struct Stopwatch {
    banked: Duration,
    since: Option<Instant>,
    stopped_at: Option<Duration>,
}

impl Stopwatch {
    fn start(&mut self, now: Instant) {
        if self.since.is_none() && self.stopped_at.is_none() {
            self.since = Some(now);
        }
    }

    fn elapsed(&self, now: Instant) -> Duration {
        self.stopped_at
            .unwrap_or_else(|| self.banked + self.since.map_or(Duration::ZERO, |s| now - s))
    }

    fn stop(&mut self, now: Instant) -> Duration {
        let elapsed = self.elapsed(now);
        self.stopped_at = Some(elapsed);
        elapsed
    }
}

/// What the frame's caller should do about what just happened.
#[derive(Default, Debug, PartialEq)]
pub struct Outcome {
    /// Store this under `storage_key`.
    save: Option<String>,
    /// Tell the page the puzzle is solved, in this many seconds.
    solved: Option<u64>,
    /// There's something to save that's being held back; come back in `SAVE_EVERY`.
    save_pending: bool,
}

/// The embedded solver's bookkeeping, which wraps a `NonogramGui`. Doesn't touch the browser, so
/// that it can be tested.
pub struct Embedding {
    id: u32,
    stopwatch: Stopwatch,
    /// The canvas version at the last save, and when that was.
    saved: (Version, Option<Instant>),
    /// The canvas version that the puzzle started at, so the first change is noticed.
    baseline: Version,
    /// Whether the solve has been (or, from a restored save, already was) reported.
    reported: bool,
}

impl Embedding {
    /// Take up where `saved` left off, if it fits this puzzle.
    fn new(id: u32, gui: &mut NonogramGui, saved: Option<SavedProgress>) -> Embedding {
        let mut stopwatch = Stopwatch::default();
        let mut reported = false;

        if let Some(saved) = saved
            && let Some(cells) = decode_cells(&saved.cells)
        {
            let canvas = &mut gui.canvas;
            let palette = canvas.document.solution().palette();
            let fits = cells.len() == canvas.document.solution().cells().len()
                && cells
                    .iter()
                    .all(|c| *c == UNSOLVED || palette.contains_key(c));
            if fits {
                for (i, color) in cells.into_iter().enumerate() {
                    canvas.set_cell(CellIdx(i as u32), color);
                }
                stopwatch.banked = Duration::from_secs(saved.secs);
                reported = saved.solved;
            }
        }

        Embedding {
            id,
            stopwatch,
            saved: (gui.canvas.version, None),
            baseline: gui.canvas.version,
            reported,
        }
    }

    fn save_text(&self, gui: &NonogramGui, now: Instant) -> String {
        let saved = SavedProgress {
            cells: encode_cells(gui.canvas.cells().as_ref().as_ref()),
            secs: self.stopwatch.elapsed(now).as_secs(),
            solved: self.reported,
        };
        serde_json::to_string(&saved).expect("progress is always serializable")
    }

    /// Called after every frame.
    fn after_frame(&mut self, gui: &NonogramGui, now: Instant) -> Outcome {
        let version = gui.canvas.version;
        if version != self.baseline {
            self.stopwatch.start(now);
        }

        let mut outcome = Outcome::default();
        // The solver freezes a replay the first time the puzzle comes out right.
        let solved = gui
            .solve_gui
            .as_ref()
            .is_some_and(|solve_gui| solve_gui.replay.is_some());
        if solved && !self.reported {
            self.reported = true;
            let secs = self.stopwatch.stop(now).as_secs().max(1);
            outcome.solved = Some(secs);
            outcome.save = Some(self.save_text(gui, now));
            self.saved = (version, Some(now));
        } else if version != self.saved.0 {
            match self.saved.1 {
                Some(at) if now.duration_since(at) < SAVE_EVERY => outcome.save_pending = true,
                _ => {
                    outcome.save = Some(self.save_text(gui, now));
                    self.saved = (version, Some(now));
                }
            }
        }
        outcome
    }

    /// Whatever hasn't been saved yet, for when the page is going away.
    fn flush(&mut self, gui: &NonogramGui, now: Instant) -> Option<String> {
        if gui.canvas.version == self.saved.0 {
            return None;
        }
        self.saved = (gui.canvas.version, Some(now));
        Some(self.save_text(gui, now))
    }
}

#[cfg(target_arch = "wasm32")]
pub use web::run;

#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use crate::formats::nonograms_org;
    use eframe::wasm_bindgen::{JsCast as _, JsValue};
    use gloo_storage::{LocalStorage, Storage as _};

    /// Tell the page around the frame something. (It's addressed to any origin: there's nothing
    /// in it worth hiding, and no way to know the page's origin for sure.)
    fn post(kind: &str, extra: &[(&str, JsValue)]) {
        let Some(parent) = web_sys::window().and_then(|w| w.parent().ok().flatten()) else {
            return;
        };
        let message = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&message, &"source".into(), &"number-loom".into());
        let _ = js_sys::Reflect::set(&message, &"type".into(), &kind.into());
        for (key, value) in extra {
            let _ = js_sys::Reflect::set(&message, &(*key).into(), value);
        }
        let _ = parent.post_message(&message, "*");
    }

    /// Tell the page, and stop the spinner: the page will most likely put its own solver back,
    /// but if it doesn't, the frame shouldn't look like it's still working.
    fn post_error(message: &str) {
        post("error", &[("message", message.into())]);
        if let Some(loading) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("loading_text"))
        {
            loading.set_text_content(Some("HUMANIZE: Couldn't load this puzzle."));
        }
    }

    /// The puzzle data, from the address.
    fn puzzle_data() -> anyhow::Result<String> {
        let hash = web_sys::window()
            .and_then(|w| w.location().hash().ok())
            .unwrap_or_default();
        let data = hash
            .strip_prefix("#nnorg=")
            .ok_or_else(|| anyhow::anyhow!("no puzzle in the address"))?;
        js_sys::decode_uri_component(data)
            .ok()
            .and_then(|decoded| decoded.as_string())
            .ok_or_else(|| anyhow::anyhow!("the puzzle in the address is garbled"))
    }

    struct EmbedApp {
        gui: NonogramGui,
        embedding: Embedding,
        announced_ready: bool,
    }

    impl EmbedApp {
        fn store(&self, text: &str) {
            // A full disk shouldn't stop anyone from solving.
            let _ = LocalStorage::raw().set_item(&storage_key(self.embedding.id), text);
        }
    }

    impl eframe::App for EmbedApp {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            self.gui.main_ui(ui);

            let outcome = self.embedding.after_frame(&self.gui, Instant::now());
            if let Some(text) = &outcome.save {
                self.store(text);
            }
            if outcome.save_pending {
                ui.ctx().request_repaint_after(SAVE_EVERY);
            }
            if let Some(secs) = outcome.solved {
                post("solved", &[("secs", (secs as f64).into())]);
            }
            if !self.announced_ready {
                self.announced_ready = true;
                post("ready", &[]);
            }
        }

        /// eframe calls this every so often, and when the page loses focus.
        fn save(&mut self, _storage: &mut dyn eframe::Storage) {
            if let Some(text) = self.embedding.flush(&self.gui, Instant::now()) {
                self.store(&text);
            }
        }
    }

    pub fn run() {
        // If the app dies, the page needs to know, so it can go back to the site's own solver.
        std::panic::set_hook(Box::new(|info| {
            console_error_panic_hook::hook(info);
            post_error(&info.to_string());
        }));

        let puzzle = puzzle_data().and_then(|json| nonograms_org::from_page_data(&json));
        let puzzle = match puzzle {
            Ok(puzzle) => puzzle,
            Err(e) => {
                post_error(&format!("{e:#}"));
                return;
            }
        };

        wasm_bindgen_futures::spawn_local(async move {
            let canvas = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.get_element_by_id("the_canvas_id"))
                .and_then(|c| c.dyn_into::<web_sys::HtmlCanvasElement>().ok())
                .expect("the page has its canvas");

            let id = puzzle.id;
            let started = eframe::WebRunner::new()
                .start(
                    canvas,
                    eframe::WebOptions::default(),
                    Box::new(move |cc| {
                        super::super::add_icon_font(&cc.egui_ctx);
                        let mut gui = NonogramGui::new_embedded(puzzle.document);
                        let saved = LocalStorage::raw()
                            .get_item(&storage_key(id))
                            .ok()
                            .flatten()
                            .and_then(|text| serde_json::from_str(&text).ok());
                        let embedding = Embedding::new(id, &mut gui, saved);
                        Ok(Box::new(EmbedApp {
                            gui,
                            embedding,
                            announced_ready: false,
                        }))
                    }),
                )
                .await;

            match started {
                Ok(_) => {
                    if let Some(loading) = web_sys::window()
                        .and_then(|w| w.document())
                        .and_then(|d| d.get_element_by_id("loading_text"))
                    {
                        loading.remove();
                    }
                }
                Err(e) => post_error(&format!("could not start: {e:?}")),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::puzzle::{BACKGROUND, Document, DynSolution, Solution};

    /// A 2×2 picture with one filled cell (the top left).
    fn gui() -> NonogramGui {
        let mut solution = Solution::blank_bw(2, 2);
        solution.cells[CellIdx(0)] = Color(1);
        NonogramGui::new_embedded(Document::from_solution(
            DynSolution::Square(solution),
            "test".to_string(),
        ))
    }

    fn paint(gui: &mut NonogramGui, cell: u32, color: Color) {
        gui.canvas.set_cell(CellIdx(cell), color);
    }

    /// What the frame loop does: draw (here, only the solver's part of that), then report.
    fn frame(gui: &mut NonogramGui, embedding: &mut Embedding, now: Instant) -> Outcome {
        gui.solve_gui
            .as_mut()
            .unwrap()
            .solver_frame(&mut gui.canvas);
        embedding.after_frame(gui, now)
    }

    #[test]
    fn cells_survive_the_trip_through_text() {
        let cells = [Color(0), Color(1), UNSOLVED, Color(64)];
        assert_eq!(decode_cells(&encode_cells(&cells)), Some(cells.to_vec()));
        assert_eq!(decode_cells("0"), None);
        assert_eq!(decode_cells("zz"), None);
        assert_eq!(decode_cells("é"), None);
    }

    #[test]
    fn the_embedded_gui_only_solves() {
        let gui = gui();
        assert!(gui.embedded);
        assert!(gui.solve_gui.is_some());
    }

    #[test]
    fn progress_is_saved_after_a_move_and_comes_back() {
        let t0 = Instant::now();
        let mut first = gui();
        let mut embedding = Embedding::new(7, &mut first, None);
        assert_eq!(frame(&mut first, &mut embedding, t0), Outcome::default());

        paint(&mut first, 1, BACKGROUND);
        let outcome = frame(&mut first, &mut embedding, t0 + Duration::from_secs(3));
        let saved: SavedProgress = serde_json::from_str(&outcome.save.unwrap()).unwrap();
        assert_eq!(saved.cells, "ff00ffff");
        assert!(!saved.solved);
        assert_eq!(outcome.solved, None);

        // Coming back to it, in a new GUI:
        let mut second = gui();
        let embedding = Embedding::new(7, &mut second, Some(saved));
        assert_eq!(second.canvas.cell(CellIdx(1)), BACKGROUND);
        assert_eq!(second.canvas.cell(CellIdx(0)), UNSOLVED);
        assert_eq!(embedding.stopwatch.banked, Duration::ZERO);
    }

    /// Saves for some other puzzle (or a damaged one) are ignored.
    #[test]
    fn a_save_that_does_not_fit_is_ignored() {
        for cells in ["ff00", "ffffffffff", "00000000zz", "07070707"] {
            let mut gui = gui();
            let saved = SavedProgress {
                cells: cells.to_string(),
                secs: 99,
                solved: true,
            };
            let embedding = Embedding::new(7, &mut gui, Some(saved));
            assert!(!embedding.reported, "{cells}");
            assert_eq!(gui.canvas.cell(CellIdx(0)), UNSOLVED, "{cells}");
        }
    }

    /// Saving is throttled, but nothing is lost: the last change is held for later.
    #[test]
    fn saving_is_throttled() {
        let t0 = Instant::now();
        let mut gui = gui();
        let mut embedding = Embedding::new(7, &mut gui, None);

        paint(&mut gui, 1, BACKGROUND);
        assert!(frame(&mut gui, &mut embedding, t0).save.is_some());
        paint(&mut gui, 2, BACKGROUND);
        let soon = frame(&mut gui, &mut embedding, t0 + Duration::from_millis(100));
        assert!(soon.save.is_none() && soon.save_pending);
        let later = frame(&mut gui, &mut embedding, t0 + Duration::from_millis(700));
        assert!(later.save.is_some() && !later.save_pending);
        assert_eq!(
            frame(&mut gui, &mut embedding, t0 + Duration::from_secs(5)),
            Outcome::default()
        );

        // Leaving the page flushes what was held back.
        paint(&mut gui, 3, BACKGROUND);
        let held = frame(&mut gui, &mut embedding, t0 + Duration::from_millis(800));
        assert!(held.save_pending);
        assert!(
            embedding
                .flush(&gui, t0 + Duration::from_millis(900))
                .is_some()
        );
        assert!(
            embedding
                .flush(&gui, t0 + Duration::from_millis(901))
                .is_none()
        );
    }

    #[test]
    fn solving_reports_once_with_the_time_from_the_first_move() {
        let t0 = Instant::now();
        let mut gui = gui();
        let mut embedding = Embedding::new(7, &mut gui, None);
        // Looking at the puzzle for a while isn't solving it.
        assert_eq!(
            frame(&mut gui, &mut embedding, t0 + Duration::from_secs(60)),
            Outcome::default()
        );

        paint(&mut gui, 1, BACKGROUND);
        frame(&mut gui, &mut embedding, t0 + Duration::from_secs(100));
        // Only the filled cell was left; the rest is background, which needn't be filled in.
        paint(&mut gui, 0, Color(1));
        let outcome = frame(&mut gui, &mut embedding, t0 + Duration::from_secs(190));
        assert_eq!(outcome.solved, Some(90));
        let saved: SavedProgress = serde_json::from_str(&outcome.save.unwrap()).unwrap();
        assert!(saved.solved);
        assert_eq!(saved.secs, 90);

        // The solver then filled in the rest of the background, which isn't news.
        let after = frame(&mut gui, &mut embedding, t0 + Duration::from_secs(200));
        assert_eq!(after.solved, None);

        // And coming back to the finished puzzle later doesn't report it again.
        let mut again = self::gui();
        let mut embedding = Embedding::new(7, &mut again, Some(saved));
        let outcome = frame(&mut again, &mut embedding, t0 + Duration::from_secs(900));
        assert_eq!(outcome.solved, None);
        assert!(again.solve_gui.as_ref().unwrap().replay.is_some());
    }

    /// The time from before a reload counts toward the total.
    #[test]
    fn time_carries_over_a_reload() {
        let t0 = Instant::now();
        let mut gui = gui();
        let saved = SavedProgress {
            cells: encode_cells(&[UNSOLVED, BACKGROUND, BACKGROUND, BACKGROUND]),
            secs: 40,
            solved: false,
        };
        let mut embedding = Embedding::new(7, &mut gui, Some(saved));
        assert_eq!(gui.canvas.cell(CellIdx(1)), BACKGROUND);
        // Time doesn't pass until there's a move to count from.
        frame(&mut gui, &mut embedding, t0);
        paint(&mut gui, 0, BACKGROUND);
        frame(&mut gui, &mut embedding, t0 + Duration::from_secs(5));
        paint(&mut gui, 0, Color(1));
        let outcome = frame(&mut gui, &mut embedding, t0 + Duration::from_secs(20));
        assert_eq!(outcome.solved, Some(40 + 15));
    }
}
