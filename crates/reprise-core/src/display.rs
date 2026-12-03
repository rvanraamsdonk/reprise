//! The Core's 240x240 display: what Reprise shows there and how it is sent.
//!
//! The screen takes RGB565 rows, big-endian, in blocks of four rows
//! (`write_display_slow`). A full image is 60 messages and takes about 1.5 s,
//! so the device sends it at low priority.

use font8x8::UnicodeFonts;

use crate::profile::{module_kind, parse_color, Profile};
use crate::protocol::{HostMsg, DISPLAY_OFF, DISPLAY_ON, DISPLAY_SIZE};

const ROWS_PER_MESSAGE: usize = 4;
const WHITE: Rgb = (255, 255, 255);
const GREY: Rgb = (150, 150, 150);
const ACCENT: Rgb = (255, 140, 40);

type Rgb = (u8, u8, u8);

/// What the screen shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    pub title: String,
    pub subtitle: String,
    /// Control labels, each with its LED colour.
    pub lines: Vec<(String, Option<Rgb>)>,
    /// The profile's picture: its size each way and its RGBA bytes.
    pub logo: Option<(usize, Vec<u8>)>,
}

impl Screen {
    /// The profile's picture and name, and the labelled controls.
    pub fn for_profile(profile: &Profile) -> Self {
        let mut lines = Vec::new();
        for module in &profile.modules {
            for name in module_kind(&module.kind).control_names() {
                let Some(binding) = module.controls.get(*name) else {
                    continue;
                };
                let Some(label) = binding.label.as_deref() else { continue };
                let color = binding
                    .color
                    .as_deref()
                    .or(module.color.as_deref())
                    .and_then(|c| parse_color(c).ok())
                    .map(|v| ((v & 0xFF) as u8, (v >> 8 & 0xFF) as u8, (v >> 16 & 0xFF) as u8));
                lines.push((label.to_owned(), color));
            }
        }
        Screen {
            title: profile.name.clone(),
            subtitle: String::new(),
            lines,
            logo: profile.logo.as_ref().and_then(|l| Some((l.size as usize, l.pixels().ok()?))),
        }
    }

    /// A blank screen.
    pub fn blank() -> Self {
        Screen { title: String::new(), subtitle: String::new(), lines: Vec::new(), logo: None }
    }
}

struct Canvas {
    pixels: Vec<Rgb>,
}

impl Canvas {
    fn new() -> Self {
        Canvas { pixels: vec![(0, 0, 0); DISPLAY_SIZE * DISPLAY_SIZE] }
    }

    fn set(&mut self, x: usize, y: usize, c: Rgb) {
        if x < DISPLAY_SIZE && y < DISPLAY_SIZE {
            self.pixels[y * DISPLAY_SIZE + x] = c;
        }
    }

    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, c: Rgb) {
        for yy in y..y + h {
            for xx in x..x + w {
                self.set(xx, yy, c);
            }
        }
    }

    fn glyph(&mut self, x: usize, y: usize, ch: char, scale: usize, c: Rgb) {
        let rows = font8x8::BASIC_FONTS
            .get(ch)
            .or_else(|| font8x8::LATIN_FONTS.get(ch))
            .unwrap_or_else(|| font8x8::BASIC_FONTS.get('?').unwrap_or([0; 8]));
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..8 {
                if bits & (1 << col) != 0 {
                    self.rect(x + col * scale, y + row * scale, scale, scale, c);
                }
            }
        }
    }

    /// Draws one line of text.
    fn text(&mut self, x: usize, y: usize, text: &str, scale: usize, c: Rgb) {
        for (i, ch) in text.chars().enumerate() {
            self.glyph(x + i * 8 * scale, y, ch, scale, c);
        }
    }

    /// Draws a square RGBA picture scaled to `side` pixels (bilinear), over
    /// black: transparent parts stay black.
    fn picture(&mut self, x: usize, y: usize, side: usize, size: usize, rgba: &[u8]) {
        if size == 0 || rgba.len() < size * size * 4 {
            return;
        }
        let at = |sx: usize, sy: usize, ch: usize| rgba[(sy * size + sx) * 4 + ch] as f32;
        let scale = size as f32 / side as f32;
        for dy in 0..side {
            let fy = ((dy as f32 + 0.5) * scale - 0.5).clamp(0.0, (size - 1) as f32);
            let (y0, ty) = (fy as usize, fy.fract());
            let y1 = (y0 + 1).min(size - 1);
            for dx in 0..side {
                let fx = ((dx as f32 + 0.5) * scale - 0.5).clamp(0.0, (size - 1) as f32);
                let (x0, tx) = (fx as usize, fx.fract());
                let x1 = (x0 + 1).min(size - 1);
                // Blend premultiplied colour so transparent edges do not bleed.
                let sample = |ch: usize| {
                    let p = |sx, sy| at(sx, sy, ch) * at(sx, sy, 3) / 255.0;
                    let top = p(x0, y0) * (1.0 - tx) + p(x1, y0) * tx;
                    let bot = p(x0, y1) * (1.0 - tx) + p(x1, y1) * tx;
                    (top * (1.0 - ty) + bot * ty).round().clamp(0.0, 255.0) as u8
                };
                self.set(x + dx, y + dy, (sample(0), sample(1), sample(2)));
            }
        }
    }

    fn centred(&mut self, y: usize, text: &str, scale: usize, c: Rgb) {
        let width = text.chars().count() * 8 * scale;
        self.text(DISPLAY_SIZE.saturating_sub(width) / 2, y, text, scale, c);
    }
}

/// Splits text into lines of at most `width` characters, at spaces where it can.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        while word.len() > width {
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            lines.push(word.drain(..width).collect());
        }
        let word: String = word.into_iter().collect();
        let len = line.chars().count();
        if len > 0 && len + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    out.push('.');
    out
}

/// Renders the screen to RGB565, big-endian, row by row. `rotate` is in
/// degrees clockwise: 0, 90, 180 or 270.
pub fn render(screen: &Screen, rotate: u16) -> Vec<u8> {
    let mut canvas = Canvas::new();
    let mut y = 10;
    if let Some((size, rgba)) = &screen.logo {
        // A profile with a logo shows only the logo, filling the screen.
        canvas.picture(0, 0, DISPLAY_SIZE, *size, rgba);
        return encode(&canvas, rotate);
    }
    // Title: up to two lines, 24 px characters (10 per line).
    for line in wrap(&screen.title, 10).into_iter().take(2) {
        canvas.centred(y, &line, 3, WHITE);
        y += 28;
    }
    if !screen.subtitle.is_empty() {
        y += 2;
        canvas.centred(y, &truncate(&screen.subtitle, 15), 2, ACCENT);
        y += 22;
    }
    if !screen.lines.is_empty() {
        canvas.rect(20, y, DISPLAY_SIZE - 40, 1, GREY);
        y += 8;
    }
    // Labels: 16 px characters behind a colour swatch.
    for (label, color) in &screen.lines {
        if y + 16 > DISPLAY_SIZE - 4 {
            break;
        }
        canvas.rect(8, y + 2, 12, 12, color.unwrap_or(GREY));
        canvas.text(28, y, &truncate(label, 13), 2, WHITE);
        y += 20;
    }
    encode(&canvas, rotate)
}

fn encode(canvas: &Canvas, rotate: u16) -> Vec<u8> {
    let n = DISPLAY_SIZE;
    let mut out = Vec::with_capacity(n * n * 2);
    for y in 0..n {
        for x in 0..n {
            // Pick the source pixel that lands here after rotating clockwise.
            let (sx, sy) = match rotate % 360 {
                90 => (y, n - 1 - x),
                180 => (n - 1 - x, n - 1 - y),
                270 => (n - 1 - y, x),
                _ => (x, y),
            };
            let (r, g, b) = canvas.pixels[sy * n + sx];
            let v = (r as u16 >> 3) << 11 | (g as u16 >> 2) << 5 | (b as u16 >> 3);
            out.extend_from_slice(&v.to_be_bytes());
        }
    }
    out
}

/// The messages that put an image on the screen. `blank_first` turns the
/// screen off while drawing, which avoids a half-drawn image but blinks.
pub fn messages(image: &[u8], blank_first: bool) -> Vec<HostMsg> {
    let mut out = Vec::new();
    if blank_first {
        out.push(HostMsg::InvokeDisplay(DISPLAY_OFF));
    }
    let block = DISPLAY_SIZE * ROWS_PER_MESSAGE * 2;
    for (i, chunk) in image.chunks(block).enumerate() {
        let y0 = (i * ROWS_PER_MESSAGE) as u16;
        out.push(HostMsg::WriteDisplay { y0, y1: y0 + ROWS_PER_MESSAGE as u16, data: chunk.to_vec() });
    }
    out.push(HostMsg::InvokeDisplay(DISPLAY_ON));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_is_sixty_blocks_of_four_rows() {
        let image = render(&Screen::for_profile(&Profile::builtin()), 0);
        assert_eq!(image.len(), 240 * 240 * 2);
        let msgs = messages(&image, true);
        assert_eq!(msgs.len(), 62);
        assert_eq!(msgs[0], HostMsg::InvokeDisplay(DISPLAY_OFF));
        match &msgs[60] {
            HostMsg::WriteDisplay { y0, y1, data } => {
                assert_eq!((*y0, *y1, data.len()), (236, 240, 1920));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(msgs[61], HostMsg::InvokeDisplay(DISPLAY_ON));
    }

    #[test]
    fn screen_shows_the_logo_and_the_labels() {
        let p = Profile::builtin();
        let screen = Screen::for_profile(&p);
        assert_eq!(screen.title, "Cubase");
        assert!(screen.lines.iter().any(|(l, c)| l == "Vibrato" && *c == Some((0, 0xd2, 0x7a))));
        assert!(screen.logo.is_some());
        let plain = Screen { logo: None, ..screen.clone() };
        assert_ne!(render(&screen, 0), render(&plain, 0));
    }

    #[test]
    fn a_logo_fills_the_screen_alone_and_transparency_is_black() {
        // 2x2 logo: opaque red, transparent white, opaque red, transparent white.
        let rgba = vec![255, 0, 0, 255, 255, 255, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0];
        let with = |title: &str| Screen {
            title: title.into(),
            subtitle: String::new(),
            lines: vec![("X".into(), None)],
            logo: Some((2, rgba.clone())),
        };
        let img = render(&with("A"), 0);
        // Name and labels are not drawn: the image does not depend on them.
        assert_eq!(img, render(&with("Something else"), 0));
        let px =
            |x: usize, y: usize| u16::from_be_bytes([img[(y * 240 + x) * 2], img[(y * 240 + x) * 2 + 1]]);
        assert_eq!(px(0, 0), 0xF800, "left edge is the logo's red");
        assert_eq!(px(239, 239), 0, "transparent right edge is black");
    }

    #[test]
    fn rotation_keeps_the_image_size_and_moves_pixels() {
        let s = Screen { title: "A".into(), subtitle: String::new(), lines: vec![], logo: None };
        let a = render(&s, 0);
        let b = render(&s, 180);
        assert_eq!(a.len(), b.len());
        assert_ne!(a, b);
    }

    #[test]
    fn long_titles_wrap_at_spaces() {
        assert_eq!(wrap("Strings and brass", 10), vec!["Strings", "and brass"]);
        assert_eq!(wrap("Supercalifragilistic", 10), vec!["Supercalif", "ragilistic"]);
    }
}
