//! The solver that the nonograms.org userscript embeds in a frame. See `number_loom::gui::embed`.
//! It only means anything in a browser.

#[cfg(target_arch = "wasm32")]
fn main() {
    number_loom::gui::embed::run();
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("This is only for the Web: build it with `trunk build embed.html`.");
}
