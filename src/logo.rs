//! The logo, drawn by hand: a bunny peeking over the top of a screen
//! (a bunny hopping between rooms and screens). 16x16 grid; the app icon puts
//! it on a dark rounded badge.
//! The tray shows the screen amber while a change is waiting to be kept.
//! Every icon (tray, window, .ico, web app icons) comes from these rows.

pub const ART: [&str; 16] = [
    "....kk....kk....",
    "...kwwk..kwwk...",
    "...kwpk..kpwk...",
    "...kwpk..kpwk...",
    "..kwwwkkkkwwwk..",
    "..kwwwwwwwwwwk..",
    "..kwkwwwwwwkwk..",
    "..kwpwwppwwpwk..",
    "kffffffffffffffk",
    "kfssssssssssssfk",
    "kfsgssssssssssfk",
    "kfsgssssssssssfk",
    "kfssssssssssssfk",
    "kffffffffffffffk",
    "kkkkkkkffkkkkkkk",
    "....kffffffk....",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Normal,
    /// A change is waiting for "keep".
    Waiting,
}

fn color(ch: char, look: Look) -> [u8; 4] {
    match (ch, look) {
        ('k', _) => [42, 34, 51, 255],
        ('w', _) => [255, 246, 248, 255],
        ('p', _) => [255, 143, 171, 255],
        ('s', Look::Normal) => [124, 196, 255, 255],
        ('g', Look::Normal) => [214, 238, 255, 255],
        ('s', Look::Waiting) => [255, 196, 84, 255],
        ('g', Look::Waiting) => [255, 236, 190, 255],
        ('f', _) => [150, 132, 168, 255],
        ('d', _) => [76, 58, 88, 255],
        _ => [0, 0, 0, 0],
    }
}

/// The art on a badge of `n` cells with cut corners (n >= 18), or bare (n = 16).
fn grid(n: usize) -> Vec<Vec<char>> {
    let mut g = vec![vec!['.'; n]; n];
    let off = (n - 16) / 2;
    if n > 16 {
        let cut = 3;
        for (y, row) in g.iter_mut().enumerate() {
            for (x, c) in row.iter_mut().enumerate() {
                if x.min(n - 1 - x) + y.min(n - 1 - y) >= cut {
                    *c = 'd';
                }
            }
        }
    }
    for (y, row) in ART.iter().enumerate() {
        for (x, ch) in row.chars().enumerate() {
            if ch != '.' {
                g[off + y][off + x] = ch;
            }
        }
    }
    g
}

/// Square RGBA image. `badge` adds the dark background (app icons); the
/// tray uses the bare art.
pub fn rgba(size: u32, badge: bool, look: Look) -> Vec<u8> {
    let n: u32 = if badge { 20 } else { 16 };
    let g = grid(n as usize);
    let scale = (size / n).max(1);
    let art = n * scale;
    let off = size.saturating_sub(art) / 2;
    let mut out = vec![0u8; (size * size * 4) as usize];
    for (y, row) in g.iter().enumerate() {
        for (x, ch) in row.iter().enumerate() {
            let c = color(*ch, look);
            if c[3] == 0 {
                continue;
            }
            for dy in 0..scale {
                for dx in 0..scale {
                    let px = off + x as u32 * scale + dx;
                    let py = off + y as u32 * scale + dy;
                    if px < size && py < size {
                        let i = ((py * size + px) * 4) as usize;
                        out[i..i + 4].copy_from_slice(&c);
                    }
                }
            }
        }
    }
    out
}

/// Opaque version for iOS home-screen icons (iOS fills transparency with black).
pub fn rgba_opaque(size: u32) -> Vec<u8> {
    let mut px = rgba(size, true, Look::Normal);
    let bg = color('d', Look::Normal);
    for p in px.as_chunks_mut::<4>().0 {
        if p[3] == 0 {
            p.copy_from_slice(&bg);
        }
    }
    px
}

pub fn png(width: u32, height: u32, rgba: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header()?;
        w.write_image_data(rgba)?;
    }
    Ok(out)
}

/// .ico with PNG entries (Vista and later read these).
pub fn ico() -> anyhow::Result<Vec<u8>> {
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 128, 256];
    let pngs: Vec<Vec<u8>> = sizes
        .iter()
        .map(|&s| png(s, s, &rgba(s, s >= 40, Look::Normal)))
        .collect::<anyhow::Result<_>>()?;
    let mut out = vec![0, 0, 1, 0];
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, p) in sizes.iter().zip(&pngs) {
        let b = if *s >= 256 { 0 } else { *s as u8 };
        out.extend_from_slice(&[b, b, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(p.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += p.len() as u32;
    }
    for p in pngs {
        out.extend_from_slice(&p);
    }
    Ok(out)
}

/// 5x7 pixel letters for the README banner, drawn to match the logo.
const FONT: [(char, [&str; 7]); 27] = [
    (
        'A',
        [
            ".###.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
        ],
    ),
    (
        'B',
        [
            "####.", "#...#", "#...#", "####.", "#...#", "#...#", "####.",
        ],
    ),
    (
        'C',
        [
            ".###.", "#...#", "#....", "#....", "#....", "#...#", ".###.",
        ],
    ),
    (
        'D',
        [
            "####.", "#...#", "#...#", "#...#", "#...#", "#...#", "####.",
        ],
    ),
    (
        'E',
        [
            "#####", "#....", "#....", "####.", "#....", "#....", "#####",
        ],
    ),
    (
        'F',
        [
            "#####", "#....", "#....", "####.", "#....", "#....", "#....",
        ],
    ),
    (
        'G',
        [
            ".###.", "#...#", "#....", "#.###", "#...#", "#...#", ".####",
        ],
    ),
    (
        'H',
        [
            "#...#", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
        ],
    ),
    (
        'I',
        [
            "#####", "..#..", "..#..", "..#..", "..#..", "..#..", "#####",
        ],
    ),
    (
        'J',
        [
            "..###", "...#.", "...#.", "...#.", "#..#.", "#..#.", ".##..",
        ],
    ),
    (
        'K',
        [
            "#...#", "#..#.", "#.#..", "##...", "#.#..", "#..#.", "#...#",
        ],
    ),
    (
        'L',
        [
            "#....", "#....", "#....", "#....", "#....", "#....", "#####",
        ],
    ),
    (
        'M',
        [
            "#...#", "##.##", "#.#.#", "#.#.#", "#...#", "#...#", "#...#",
        ],
    ),
    (
        'N',
        [
            "#...#", "##..#", "#.#.#", "#..##", "#...#", "#...#", "#...#",
        ],
    ),
    (
        'O',
        [
            ".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
        ],
    ),
    (
        'P',
        [
            "####.", "#...#", "#...#", "####.", "#....", "#....", "#....",
        ],
    ),
    (
        'Q',
        [
            ".###.", "#...#", "#...#", "#...#", "#.#.#", "#..#.", ".##.#",
        ],
    ),
    (
        'R',
        [
            "####.", "#...#", "#...#", "####.", "#.#..", "#..#.", "#...#",
        ],
    ),
    (
        'S',
        [
            ".####", "#....", "#....", ".###.", "....#", "....#", "####.",
        ],
    ),
    (
        'T',
        [
            "#####", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..",
        ],
    ),
    (
        'U',
        [
            "#...#", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
        ],
    ),
    (
        'V',
        [
            "#...#", "#...#", "#...#", "#...#", "#...#", ".#.#.", "..#..",
        ],
    ),
    (
        'W',
        [
            "#...#", "#...#", "#...#", "#.#.#", "#.#.#", "##.##", "#...#",
        ],
    ),
    (
        'X',
        [
            "#...#", "#...#", ".#.#.", "..#..", ".#.#.", "#...#", "#...#",
        ],
    ),
    (
        'Y',
        [
            "#...#", "#...#", ".#.#.", "..#..", "..#..", "..#..", "..#..",
        ],
    ),
    (
        'Z',
        [
            "#####", "....#", "...#.", "..#..", ".#...", "#....", "#####",
        ],
    ),
    (
        ' ',
        [
            ".....", ".....", ".....", ".....", ".....", ".....", ".....",
        ],
    ),
];

/// The README banner: the logo and the app name in pixel letters on the
/// badge colour. Reads the name from the brand module, so a rename only
/// needs `roomhop __assets assets` to redraw it.
pub fn banner(scale: u32) -> (u32, u32, Vec<u8>) {
    let name: Vec<char> = crate::brand::NAME.to_uppercase().chars().collect();
    let cells_w = 2 + 16 + 3 + name.len() as u32 * 6 + 2;
    let cells_h = 20u32;
    let (w, h) = (cells_w * scale, cells_h * scale);
    let mut px = vec![0u8; (w * h * 4) as usize];
    let mut dot = |cx: u32, cy: u32, c: [u8; 4]| {
        for dy in 0..scale {
            for dx in 0..scale {
                let (x, y) = (cx * scale + dx, cy * scale + dy);
                if x < w && y < h {
                    let i = ((y * w + x) * 4) as usize;
                    px[i..i + 4].copy_from_slice(&c);
                }
            }
        }
    };
    let bg = color('d', Look::Normal);
    for cy in 0..cells_h {
        for cx in 0..cells_w {
            // Cut corners like the icon badge.
            let edge = cx.min(cells_w - 1 - cx) + cy.min(cells_h - 1 - cy);
            if edge >= 2 {
                dot(cx, cy, bg);
            }
        }
    }
    for (y, row) in ART.iter().enumerate() {
        for (x, ch) in row.chars().enumerate() {
            let c = color(ch, Look::Normal);
            if c[3] != 0 {
                dot(2 + x as u32, 2 + y as u32, c);
            }
        }
    }
    let ink = color('w', Look::Normal);
    let shade = color('k', Look::Normal);
    for (i, ch) in name.iter().enumerate() {
        let glyph = FONT
            .iter()
            .find(|(c, _)| c == ch)
            .map(|(_, g)| g)
            .unwrap_or(&FONT[26].1);
        let ox = 2 + 16 + 3 + i as u32 * 6;
        for (y, row) in glyph.iter().enumerate() {
            for (x, b) in row.chars().enumerate() {
                if b == '#' {
                    dot(ox + x as u32 + 1, 7 + y as u32 + 1, shade);
                    dot(ox + x as u32, 7 + y as u32, ink);
                }
            }
        }
    }
    (w, h, px)
}

/// Writes icon.ico, icon.png (256), logo-512.png, tray-16.png and
/// tray-waiting-32.png into `dir` (`roomhop __assets assets`).
pub fn write_assets(dir: &std::path::Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    let w = |name: &str, size: u32, px: Vec<u8>| -> anyhow::Result<()> {
        std::fs::write(dir.join(name), png(size, size, &px)?)?;
        Ok(())
    };
    w("icon.png", 256, rgba(256, true, Look::Normal))?;
    w("logo-512.png", 512, rgba(512, true, Look::Normal))?;
    w("tray-32.png", 32, rgba(32, false, Look::Normal))?;
    w("tray-waiting-32.png", 32, rgba(32, false, Look::Waiting))?;
    std::fs::write(dir.join("icon.ico"), ico()?)?;
    let (bw, bh, bpx) = banner(6);
    std::fs::write(dir.join("banner.png"), png(bw, bh, &bpx)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_line_up() {
        for row in ART {
            assert_eq!(row.chars().count(), 16, "{row}");
        }
        assert_eq!(grid(20)[0][0], '.');
        assert_eq!(grid(20)[10][0], 'd');
    }

    #[test]
    fn font_rows_line_up() {
        for (c, g) in FONT {
            for row in g {
                assert_eq!(row.len(), 5, "{c}");
            }
        }
        let (w, h, px) = banner(2);
        assert_eq!(px.len(), (w * h * 4) as usize);
    }

    #[test]
    fn ico_and_png() {
        let i = ico().unwrap();
        assert_eq!(&i[0..4], &[0, 0, 1, 0]);
        let p = png(16, 16, &rgba(16, false, Look::Waiting)).unwrap();
        assert_eq!(&p[1..4], b"PNG");
        assert!(
            rgba_opaque(180)
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[3] == 255)
        );
    }
}
