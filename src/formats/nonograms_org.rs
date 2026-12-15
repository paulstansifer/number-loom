//! The puzzles on nonograms.org, which the site ships as a scrambled array called `d` in each
//! puzzle page (the page's own script unscrambles it to draw the grid). `nonogrid` knows the
//! scrambling; this module checks that the array is shaped the way `nonogrid` assumes (it
//! indexes freely, and a panic would take the whole Wasm app down), and turns what it finds into
//! a `Document`.
//!
//! This is only for the userscript's embedded solver (see `gui/embed.rs`), so it is behind the
//! `nonograms-org` feature.

use std::collections::HashMap;

use anyhow::{Context, bail, ensure};
use nonogrid::parser::{BoardParser as _, NonogramsOrg};
use typed_index_collections::TiVec;

use crate::{
    geometry::{Geometry, Rect},
    puzzle::{BACKGROUND, ClueStyle, Color, ColorInfo, Document, DynSolution, Solution},
};

/// Bigger than any puzzle on the site, and small enough that nothing here can run away.
const MAX_SIDE: u32 = 500;
/// `Color` is a byte, and the background and `UNSOLVED` take two of them.
const MAX_COLORS: u32 = 64;

/// A puzzle from a nonograms.org page.
pub struct NonogramsOrgPuzzle {
    /// The site's number for the puzzle (what's at the end of its `/i/` addresses).
    pub id: u32,
    pub document: Document,
}

/// `[a, b, c, m]`, scrambled, stands for `a%m + b%m - c%m`.
fn unscramble(row: &[u16]) -> anyhow::Result<u32> {
    let [a, b, c, m] = *row.first_chunk().context("short row")?;
    ensure!(m != 0, "zero modulus");
    let (a, b, c, m) = (a as u32, b as u32, c as u32, m as u32);
    (a % m + b % m)
        .checked_sub(c % m)
        .context("negative number")
}

/// The same, for the puzzle's id: `(a%m)² + 2·(b%m) + c%m`.
fn unscramble_id(row: &[u16]) -> anyhow::Result<u32> {
    let [a, b, c, m] = *row.first_chunk().context("short row")?;
    ensure!(m != 0, "zero modulus");
    let (a, b, c, m) = (a as u32, b as u32, c as u32, m as u32);
    Ok((a % m) * (a % m) + (b % m) * 2 + c % m)
}

/// Check everything `NonogramsOrg::decipher` relies on, with arithmetic that can't overflow
/// (`decipher` does `u16` subtraction, which panics or wraps), and return `(width, height)`.
fn check_shape(d: &[Vec<u16>]) -> anyhow::Result<(usize, usize)> {
    ensure!(d.len() >= 6, "too few rows");
    let width = unscramble(&d[1]).context("width")?;
    let height = unscramble(&d[2]).context("height")?;
    ensure!(
        (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height),
        "unreasonable size {width}x{height}"
    );
    let colors = unscramble(&d[3]).context("color count")?;
    ensure!(
        (1..=MAX_COLORS).contains(&colors),
        "unreasonable number of colors ({colors})"
    );
    let colors = colors as usize;
    unscramble_id(&d[0]).context("id")?;

    let key: [u32; 4] = d[4]
        .first_chunk()
        .map(|k: &[u16; 4]| k.map(u32::from))
        .context("short color key")?;
    for (i, row) in d[5..].iter().take(colors).enumerate() {
        let [r, g, b, flag] = *row
            .first_chunk::<4>()
            .with_context(|| format!("short row for color {i}"))?;
        let (r, g, b, flag) = (r as u32, g as u32, b as u32, flag as u32);
        // `decipher` computes: red = r - key[1]; green = g - key[0]; blue = b - key[3];
        // and (unused) flag - red - key[2].
        let red = r.checked_sub(key[1]).context("bad color")?;
        g.checked_sub(key[0]).context("bad color")?;
        b.checked_sub(key[3]).context("bad color")?;
        flag.checked_sub(red + key[2]).context("bad color")?;
        // (`decipher` adds 256 to it as a `u16`.)
        ensure!(red < 256, "bad color");
    }
    ensure!(d.len() >= colors + 5, "missing colors");

    let z = colors + 5;
    let runs = unscramble_id(d.get(z).context("missing run count")?).context("run count")?;
    ensure!(runs <= u16::MAX as u32, "too many runs");
    let runs = runs as usize;
    let base: [u32; 4] = d
        .get(z + 1)
        .and_then(|k| k.first_chunk())
        .map(|k: &[u16; 4]| k.map(u32::from))
        .context("missing run key")?;
    ensure!(d.len() >= z + 2 + runs, "missing runs");

    for run in &d[z + 2..z + 2 + runs] {
        let [start, len, color, row] = run
            .first_chunk::<4>()
            .context("short run")?
            .map(|n| n as u32);
        let start = start.checked_sub(base[0] + 1).context("bad run")?;
        let len = len.checked_sub(base[1]).context("bad run")?;
        let color = color.checked_sub(base[2]).context("bad run")?;
        let row = row.checked_sub(base[3] + 1).context("bad run")?;
        ensure!(start + len <= width, "run off the edge");
        ensure!(row < height, "run off the bottom");
        ensure!(color <= colors as u32, "run in a nonexistent color");
    }

    Ok((width as usize, height as usize))
}

/// `json` is the page's `d`, as `JSON.stringify(d)` writes it.
pub fn from_page_data(json: &str) -> anyhow::Result<NonogramsOrgPuzzle> {
    // Parsing it ourselves, because `nonogrid`'s parser is happy to panic on garbage.
    let d: Vec<Vec<u16>> = serde_json::from_str(json).context("not an array of arrays")?;
    let (width, height) = check_shape(&d)?;
    let id = unscramble_id(&d[0])?;

    // Back into the form the page has it in, for `nonogrid` to read.
    let line = format!("var d={};\n", serde_json::to_string(&d)?);
    let parser = NonogramsOrg::with_content(&line)
        .map_err(|e| anyhow::anyhow!("could not read the puzzle: {}", e.0))?;
    let (hex_colors, rows) = parser.decipher();

    let mut palette = HashMap::from([(BACKGROUND, ColorInfo::default_bg())]);
    for (i, hex) in hex_colors.iter().enumerate() {
        let color = Color(i as u8 + 1);
        ensure!(hex.len() == 6, "bad color {hex:?}");
        let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16);
        let rgb = (channel(0)?, channel(2)?, channel(4)?);
        palette.insert(
            color,
            ColorInfo {
                // Anything distinct.
                ch: if i == 0 {
                    '#'
                } else {
                    (b'A' + i as u8 - 1) as char
                },
                name: format!("#{hex}"),
                rgb,
                color,
                corner: None,
            },
        );
    }

    let geometry = Geometry::new(Rect { width, height });
    let mut cells: TiVec<_, Color> = vec![BACKGROUND; width * height].into();
    for (y, row) in rows.iter().enumerate() {
        for (x, id) in row.iter().enumerate() {
            if *id == 0 {
                continue;
            }
            let color = Color(*id as u8);
            if !palette.contains_key(&color) {
                bail!("cell in nonexistent color {id}");
            }
            let cell = geometry.cell((x, y)).context("cell off the grid")?;
            cells[cell] = color;
        }
    }

    let solution = Solution::new(ClueStyle::Nono, palette, geometry, cells);
    Ok(NonogramsOrgPuzzle {
        id,
        document: Document::from_solution(DynSolution::Square(solution), "nonograms.org".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scrambles a picture the way the site does (as far as `NonogramsOrg::decipher` can tell),
    /// with arbitrary keys. `picture` is rows of color numbers (0 for blank), and `colors` is
    /// the `(r, g, b)` of color 1, 2, ….
    fn scramble(id: u32, picture: &[&[u16]], colors: &[(u16, u16, u16)]) -> Vec<Vec<u16>> {
        let (height, width) = (picture.len() as u16, picture[0].len() as u16);
        // `id` = p² + 2q + r
        let p = (id as f64).sqrt() as u16;
        let rest = id - (p as u32) * (p as u32);
        let key = [5u16, 7, 11, 13];
        let mut d = vec![
            vec![p + 1000, rest as u16 / 2, rest as u16 % 2, 1000],
            vec![width, 0, 0, 1000],
            vec![height, 0, 0, 1000],
            vec![colors.len() as u16, 0, 0, 1000],
            key.to_vec(),
        ];
        for (r, g, b) in colors {
            d.push(vec![r + key[1], g + key[0], b + key[3], r + key[2]]);
        }
        let mut runs = vec![];
        let base = [3u16, 4, 5, 6];
        for (y, row) in picture.iter().enumerate() {
            let mut x = 0;
            while x < row.len() {
                let color = row[x];
                let mut end = x;
                while end < row.len() && row[end] == color {
                    end += 1;
                }
                if color != 0 {
                    runs.push(vec![
                        x as u16 + 1 + base[0],
                        (end - x) as u16 + base[1],
                        color + base[2],
                        y as u16 + 1 + base[3],
                    ]);
                }
                x = end;
            }
        }
        d.push(vec![0, 0, runs.len() as u16, 1000]);
        d.push(base.to_vec());
        d.extend(runs);
        d
    }

    fn load(d: &[Vec<u16>]) -> anyhow::Result<NonogramsOrgPuzzle> {
        from_page_data(&serde_json::to_string(d).unwrap())
    }

    fn cells(puzzle: &NonogramsOrgPuzzle) -> Vec<u8> {
        puzzle
            .document
            .solution()
            .as_square()
            .unwrap()
            .cells
            .iter()
            .map(|c| c.0)
            .collect()
    }

    #[test]
    fn black_and_white() {
        let d = scramble(71565, &[&[1, 1, 0], &[0, 1, 1]], &[(0, 0, 0)]);
        let puzzle = load(&d).unwrap();
        assert_eq!(puzzle.id, 71565);
        assert_eq!(cells(&puzzle), vec![1, 1, 0, 0, 1, 1]);
        let solution = puzzle.document.solution().as_square().unwrap();
        assert_eq!(solution.palette[&Color(1)].rgb, (0, 0, 0));
        assert_eq!(solution.x_size(), 3);
        assert_eq!(solution.y_size(), 2);
    }

    #[test]
    fn colors() {
        let d = scramble(
            84582,
            &[&[1, 2], &[2, 0], &[0, 0]],
            &[(255, 0, 16), (1, 200, 100)],
        );
        let puzzle = load(&d).unwrap();
        assert_eq!(puzzle.id, 84582);
        assert_eq!(cells(&puzzle), vec![1, 2, 2, 0, 0, 0]);
        let solution = puzzle.document.solution().as_square().unwrap();
        assert_eq!(solution.palette[&Color(1)].rgb, (255, 0, 16));
        assert_eq!(solution.palette[&Color(2)].rgb, (1, 200, 100));
        assert_eq!(solution.palette.len(), 3);
    }

    /// Garbage is an error, not a panic (which would stop the app dead).
    #[test]
    fn nonsense_is_rejected() {
        assert!(from_page_data("").is_err());
        assert!(from_page_data("[]").is_err());
        assert!(from_page_data("[[1,2,3],[4]]").is_err());
        assert!(from_page_data("[[-1]]").is_err());

        let good = scramble(5, &[&[1, 1], &[0, 1]], &[(0, 0, 0)]);
        assert!(load(&good).is_ok());
        // Every way of chopping or damaging it comes out as an error or a puzzle, never a panic.
        for i in 0..good.len() {
            let mut cut = good.clone();
            cut.remove(i);
            let _ = load(&cut);
            for j in 0..4 {
                for value in [0u16, 1, 2, 65535] {
                    let mut bent = good.clone();
                    bent[i][j] = value;
                    let _ = load(&bent);
                }
            }
        }
        // Zero modulus
        let mut bent = good.clone();
        bent[1][3] = 0;
        assert!(load(&bent).is_err());
        // A run off the edge
        let mut bent = good.clone();
        let last = bent.len() - 1;
        bent[last][1] += 9;
        assert!(load(&bent).is_err());
    }

    /// A manual check against the real thing, for when the site changes its scrambling:
    /// `NONOGRAMS_ORG_PAGES="a.html b.html" cargo test --features nonograms-org -- --ignored`,
    /// with puzzle pages saved from the site. (No pages are kept in the repository.)
    #[test]
    #[ignore]
    fn saved_pages() {
        let pages = std::env::var("NONOGRAMS_ORG_PAGES").expect("NONOGRAMS_ORG_PAGES");
        for path in pages.split_whitespace() {
            let html = std::fs::read_to_string(path).unwrap();
            let json = html
                .lines()
                .find_map(|line| line.strip_prefix("var d=")?.strip_suffix(';'))
                .unwrap_or_else(|| panic!("{path}: no `var d=`"));
            let puzzle = from_page_data(json).unwrap_or_else(|e| panic!("{path}: {e:#}"));
            let solution = puzzle.document.solution().as_square().unwrap();
            println!(
                "{path}: id {} is {}x{} with {} colors",
                puzzle.id,
                solution.x_size(),
                solution.y_size(),
                solution.palette.len() - 1
            );
        }
    }
}
