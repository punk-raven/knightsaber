//! Draws the short moving picture for a comment: the page as it opened, then the moment that
//! matters, enlarged, with a caption and a timeline.
//!
//! It is drawn here from two still pictures, so that no image file of a runner is ever published.

use std::borrow::Cow;
use std::ops::Range;

use ab_glyph::{Font, FontRef, Glyph, PxScale, ScaleFont, point};
use color_quant::NeuQuant;
use gif::{DisposalMethod, Encoder, Frame, Repeat};

use crate::clean::clean_line;
use crate::evidence::{SHOT_SIZE, decode};
use crate::judge::Times;

const FONT: &[u8] = include_bytes!("../assets/chakra-petch-latin-600.ttf");

const WIDTH: usize = 1000;
const HEIGHT: usize = 612;
const BAR: usize = 36;
/// Where the page is shown.
const PAGE: Area = Area {
    x: 16,
    y: 16,
    width: 968,
    height: 544,
};

const FRAMES: usize = 60;
const FRAMES_PER_SECOND: usize = 10;
/// The page as it opened is shown until here.
const SWITCH: usize = 20;
/// Short, because every step is a whole new picture. GitHub gives up on a file that takes more than
/// about four seconds, and shows only what it has by then.
const ZOOM_IN: Range<usize> = 24..27;
const ZOOM: f32 = 1.8;
const SEGMENTS: usize = 48;
const MAX_CAPTION_CHARS: usize = 70;
/// The same number of wide letters can take twice the room of usual ones.
const MAX_CAPTION_WIDTH: f32 = 900.0;
const CAPTION_SIZE: f32 = 20.0;

type Color = [u8; 3];

const BACK: Color = [10, 13, 20];
const INK: Color = [242, 246, 251];
const DIM: Color = [159, 176, 195];
const CYAN: Color = [0, 229, 255];
const YELLOW: Color = [252, 238, 10];
const DARK_YELLOW: Color = [92, 88, 20];
const TRACK: Color = [35, 46, 62];
const GREEN: Color = [61, 255, 139];
const RED: Color = [255, 59, 92];
const FIXED: [Color; 9] = [BACK, INK, DIM, CYAN, YELLOW, DARK_YELLOW, TRACK, GREEN, RED];
/// Leaves the pixel of the frame before.
const UNCHANGED: u8 = 255;

/// Which color frames the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Before,
    Good,
    Bad,
}

impl Tone {
    const fn color(self) -> Color {
        match self {
            Self::Before => DIM,
            Self::Good => GREEN,
            Self::Bad => RED,
        }
    }
}

/// What a preview is made of. The pictures are PNG files from [`crate::Evidence`].
#[derive(Debug, Clone, Copy)]
pub struct Clip<'a> {
    pub start: &'a [u8],
    pub end: &'a [u8],
    pub start_caption: &'a str,
    pub end_caption: &'a str,
    /// The place on the page that matters.
    pub target: Option<(i32, i32)>,
    pub times: Times,
    pub tone: Tone,
}

#[derive(Debug, Clone, Copy)]
struct Area {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

/// Returns a GIF, or nothing when a picture cannot be used. Takes about a second of work.
#[must_use]
pub fn preview(clip: &Clip<'_>) -> Option<Vec<u8>> {
    let font = FontRef::try_from_slice(FONT).ok()?;
    let mut painter = Painter {
        start: decode(clip.start)?,
        end: decode(clip.end)?,
        start_caption: clean_line(clip.start_caption, MAX_CAPTION_CHARS),
        end_caption: clean_line(clip.end_caption, MAX_CAPTION_CHARS),
        font,
        clip,
        page: None,
    };
    painter.start_caption = painter.shorten(&painter.start_caption);
    painter.end_caption = painter.shorten(&painter.end_caption);
    let samples = [0, ZOOM_IN.start, ZOOM_IN.end].map(|frame| painter.paint(frame));
    let palette = Palette::of(&samples);
    encode(&palette, |frame| painter.paint(frame)).ok()
}

struct Painter<'a> {
    start: Vec<u8>,
    end: Vec<u8>,
    start_caption: String,
    end_caption: String,
    font: FontRef<'static>,
    clip: &'a Clip<'a>,
    /// The page as it was drawn last, because it rests most of the time.
    page: Option<(bool, f32, Canvas)>,
}

impl Painter<'_> {
    fn paint(&mut self, frame: usize) -> Canvas {
        let is_end = frame >= SWITCH;
        let zoom = self.zoom(frame);
        let is_known = |page: &(bool, f32, Canvas)| page.0 == is_end && page.1 == zoom;
        let page = self.page.take().filter(is_known);
        let (.., page) = self
            .page
            .insert(page.unwrap_or_else(|| (is_end, zoom, self.draw_page(is_end, zoom))));
        let mut canvas = page.clone();
        self.draw_bar(&mut canvas, frame);
        canvas
    }

    fn zoom(&self, frame: usize) -> f32 {
        if self.clip.target.is_none() {
            return 1.0;
        }
        let done = frame.saturating_sub(ZOOM_IN.start) as f32 / ZOOM_IN.len() as f32;
        let done = done.min(1.0);
        1.0 + (ZOOM - 1.0) * done * done * (3.0 - 2.0 * done)
    }

    fn draw_page(&self, is_end: bool, zoom: f32) -> Canvas {
        let mut canvas = Canvas::new();
        let (shot, caption) = if is_end {
            (&self.end, &self.end_caption)
        } else {
            (&self.start, &self.start_caption)
        };
        let (full_width, full_height) = (SHOT_SIZE.0 as f32, SHOT_SIZE.1 as f32);
        let (width, height) = (full_width / zoom, full_height / zoom);
        let (x, y) = self.clip.target.unwrap_or_default();
        // Slides to the target while it gets larger, and never beyond the edge of the page.
        let part = (zoom - 1.0) / (ZOOM - 1.0);
        let slide = |full: f32, seen: f32, target: i32| {
            let center = full / 2.0 + (target as f32 - full / 2.0) * part;
            (center - seen / 2.0).clamp(0.0, full - seen)
        };
        let left = slide(full_width, width, x);
        let top = slide(full_height, height, y);
        let step_x = width / PAGE.width as f32;
        let step_y = height / PAGE.height as f32;
        for row in 0..PAGE.height {
            let source_y = top + (row as f32 + 0.5) * step_y - 0.5;
            for column in 0..PAGE.width {
                let source_x = left + (column as f32 + 0.5) * step_x - 0.5;
                let color = pixel_between(shot, source_x, source_y);
                canvas.set(PAGE.x + column, PAGE.y + row, color);
            }
        }
        let color = self.clip.tone.color();
        draw_corners(&mut canvas, color);
        if !caption.is_empty() {
            let width = self.text_width(caption, CAPTION_SIZE) as usize + 52;
            let area = Area {
                x: (WIDTH - width) / 2,
                y: PAGE.y + PAGE.height - 46,
                width,
                height: 36,
            };
            canvas.cut_box(area, 10, color);
            let inner = Area {
                x: area.x + 1,
                y: area.y + 1,
                width: area.width - 2,
                height: area.height - 2,
            };
            canvas.cut_box(inner, 10, BACK);
            canvas.fill(
                Area {
                    x: area.x,
                    y: area.y + 10,
                    width: 6,
                    height: area.height - 10,
                },
                color,
            );
            self.write(
                &mut canvas,
                caption,
                area.x + 28,
                area.y + 25,
                CAPTION_SIZE,
                INK,
            );
        }
        canvas
    }

    fn draw_bar(&self, canvas: &mut Canvas, frame: usize) {
        let color = self.clip.tone.color();
        let top = HEIGHT - BAR;
        canvas.fill(
            Area {
                x: 0,
                y: top,
                width: WIDTH,
                height: 1,
            },
            color,
        );
        let Times {
            checked_ms,
            length_ms,
            ..
        } = self.clip.times;
        let length = length_ms.max(1) as f32;
        let now = length * frame as f32 / (FRAMES - 1) as f32;
        let baseline = top + 24;
        self.write(canvas, &clock(now as u32), 18, baseline, 16.0, CYAN);
        self.write(canvas, &clock(length_ms), 765, baseline, 16.0, DIM);
        let (left, right) = (74, 744);
        let step = (right - left) / SEGMENTS;
        for segment in 0..SEGMENTS {
            let at = length * segment as f32 / SEGMENTS as f32;
            let is_hot = (at - checked_ms as f32).abs() <= length / 6.0;
            let color = match (at <= now, is_hot) {
                (true, true) => YELLOW,
                (false, true) => DARK_YELLOW,
                (true, false) => CYAN,
                (false, false) => TRACK,
            };
            for row in 0..12 {
                let slant = (12 - row) / 2;
                let strip = Area {
                    x: left + segment * step + slant,
                    y: top + 13 + row,
                    width: step - 7,
                    height: 1,
                };
                canvas.fill(strip, color);
            }
        }
        let button = Area {
            x: 812,
            y: top + 6,
            width: 175,
            height: BAR - 11,
        };
        canvas.cut_box(button, 7, YELLOW);
        let label = "Watch full video";
        let width = self.text_width(label, 16.0) as usize;
        let x = button.x + (button.width - width) / 2;
        self.write(canvas, label, x, baseline, 16.0, BACK);
    }

    fn glyphs(&self, text: &str, size: f32) -> (Vec<Glyph>, f32) {
        let font = self.font.as_scaled(PxScale::from(size * 1.3));
        let mut x = 0.0;
        let mut glyphs = Vec::new();
        for character in text.chars() {
            let id = font.glyph_id(character);
            // The font knows the letters of Western Europe. A box would say less than a dot.
            let id = if id.0 == 0 { font.glyph_id('.') } else { id };
            glyphs.push(id.with_scale_and_position(font.scale(), point(x, 0.0)));
            x += font.h_advance(id);
        }
        (glyphs, x)
    }

    /// Cuts a caption that would not fit into the page.
    fn shorten(&self, caption: &str) -> String {
        let mut shown = caption.to_owned();
        let mut kept = caption.trim_end_matches(" ...");
        while self.text_width(&shown, CAPTION_SIZE) > MAX_CAPTION_WIDTH {
            let mut letters = kept.chars();
            letters.next_back();
            kept = letters.as_str().trim_end();
            shown = format!("{kept} ...");
        }
        shown
    }

    fn text_width(&self, text: &str, size: f32) -> f32 {
        self.glyphs(text, size).1
    }

    fn write(
        &self,
        canvas: &mut Canvas,
        text: &str,
        x: usize,
        baseline: usize,
        size: f32,
        color: Color,
    ) {
        for glyph in self.glyphs(text, size).0 {
            let Some(outline) = self.font.outline_glyph(glyph) else {
                continue;
            };
            let bounds = outline.px_bounds();
            outline.draw(|column, row, part| {
                let column = x as f32 + bounds.min.x + column as f32;
                let row = baseline as f32 + bounds.min.y + row as f32;
                if column >= 0.0 && row >= 0.0 {
                    canvas.blend(column as usize, row as usize, color, part);
                }
            });
        }
    }
}

fn clock(ms: u32) -> String {
    let seconds = ms / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn draw_corners(canvas: &mut Canvas, color: Color) {
    const LENGTH: usize = 32;
    let (right, bottom) = (WIDTH - 6, HEIGHT - BAR - 6);
    for (x, y) in [
        (6, 6),
        (right - LENGTH, 6),
        (6, bottom - 2),
        (right - LENGTH, bottom - 2),
    ] {
        let line = Area {
            x,
            y,
            width: LENGTH,
            height: 2,
        };
        canvas.fill(line, color);
    }
    for (x, y) in [
        (6, 6),
        (right - 2, 6),
        (6, bottom - LENGTH),
        (right - 2, bottom - LENGTH),
    ] {
        let line = Area {
            x,
            y,
            width: 2,
            height: LENGTH,
        };
        canvas.fill(line, color);
    }
}

/// Mixes the four pixels around a point.
fn pixel_between(shot: &[u8], x: f32, y: f32) -> Color {
    let (width, height) = (SHOT_SIZE.0 as usize, SHOT_SIZE.1 as usize);
    let (x, y) = (x.max(0.0), y.max(0.0));
    let (left, top) = ((x as usize).min(width - 1), (y as usize).min(height - 1));
    let (right, bottom) = ((left + 1).min(width - 1), (top + 1).min(height - 1));
    let (part_x, part_y) = (x.fract(), y.fract());
    let channel =
        |x: usize, y: usize, channel: usize| f32::from(shot[(y * width + x) * 3 + channel]);
    std::array::from_fn(|index| {
        let upper =
            channel(left, top, index) * (1.0 - part_x) + channel(right, top, index) * part_x;
        let lower =
            channel(left, bottom, index) * (1.0 - part_x) + channel(right, bottom, index) * part_x;
        (upper * (1.0 - part_y) + lower * part_y).round() as u8
    })
}

#[derive(Clone)]
struct Canvas(Vec<Color>);

impl Canvas {
    fn new() -> Self {
        Self(vec![BACK; WIDTH * HEIGHT])
    }

    fn set(&mut self, x: usize, y: usize, color: Color) {
        self.0[y * WIDTH + x] = color;
    }

    fn blend(&mut self, x: usize, y: usize, color: Color, part: f32) {
        if x >= WIDTH || y >= HEIGHT {
            return;
        }
        let below = self.0[y * WIDTH + x];
        let mix = |index: usize| {
            let (below, above) = (f32::from(below[index]), f32::from(color[index]));
            (below + (above - below) * part.clamp(0.0, 1.0)).round() as u8
        };
        self.0[y * WIDTH + x] = std::array::from_fn(mix);
    }

    fn fill(&mut self, area: Area, color: Color) {
        self.cut_box(area, 0, color);
    }

    /// Without the corner at the top left and the one at the bottom right.
    fn cut_box(&mut self, area: Area, cut: usize, color: Color) {
        for row in 0..area.height {
            for column in 0..area.width {
                let from_end = area.width - 1 - column + area.height - 1 - row;
                if column + row >= cut && from_end >= cut {
                    self.set(area.x + column, area.y + row, color);
                }
            }
        }
    }
}

struct Palette {
    colors: Vec<u8>,
    /// The nearest color for each combination of the upper six bits.
    nearest: Vec<u8>,
}

impl Palette {
    fn of(samples: &[Canvas]) -> Self {
        let pixels = samples.iter().flat_map(|canvas| &canvas.0);
        let pixels: Vec<u8> = pixels.flat_map(|&[r, g, b]| [r, g, b, 255]).collect();
        let found = NeuQuant::new(10, UNCHANGED as usize - FIXED.len(), &pixels);
        let mut colors: Vec<u8> = FIXED.concat();
        colors.extend(found.color_map_rgb());
        colors.resize(256 * 3, 0);
        let known = colors[..usize::from(UNCHANGED) * 3].as_chunks::<3>().0;
        let nearest = (0..1 << 18_usize)
            .map(|key: usize| {
                let wide = |bits: usize| {
                    let bits = (bits & 63) as i32;
                    bits << 2 | bits >> 4
                };
                let wanted = [wide(key >> 12), wide(key >> 6), wide(key)];
                let distance = |color: &Color| -> i32 {
                    let parts = color.iter().zip(wanted);
                    parts
                        .map(|(one, other)| (i32::from(*one) - other).pow(2))
                        .sum()
                };
                let best = (0..UNCHANGED).min_by_key(|index| distance(&known[usize::from(*index)]));
                best.unwrap_or(0)
            })
            .collect();
        Self { colors, nearest }
    }

    fn index(&self, [red, green, blue]: Color) -> u8 {
        let key = |channel: u8| usize::from(channel >> 2);
        self.nearest[key(red) << 12 | key(green) << 6 | key(blue)]
    }
}

/// Writes only what differs from the frame before.
fn encode(
    palette: &Palette,
    mut paint: impl FnMut(usize) -> Canvas,
) -> Result<Vec<u8>, gif::EncodingError> {
    let mut file = Vec::new();
    let mut encoder = Encoder::new(&mut file, WIDTH as u16, HEIGHT as u16, &palette.colors)?;
    encoder.set_repeat(Repeat::Infinite)?;
    let tick = (100 / FRAMES_PER_SECOND) as u16;
    let mut before: Vec<u8> = Vec::new();
    let mut waiting: Option<Frame<'static>> = None;
    for number in 0..FRAMES {
        let canvas = paint(number);
        let now: Vec<u8> = canvas.0.iter().map(|color| palette.index(*color)).collect();
        match (changed_area(&before, &now), &mut waiting) {
            (None, Some(frame)) => frame.delay += tick,
            (area, frame) => {
                if let Some(done) = frame.take() {
                    encoder.write_frame(&done)?;
                }
                let area = area.unwrap_or(Area {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                });
                *frame = Some(difference(&before, &now, area, tick));
            }
        }
        before = now;
    }
    if let Some(mut last) = waiting {
        // Rests on the result before it begins again.
        last.delay += 100;
        encoder.write_frame(&last)?;
    }
    drop(encoder);
    Ok(file)
}

fn changed_area(before: &[u8], now: &[u8]) -> Option<Area> {
    if before.is_empty() {
        return Some(Area {
            x: 0,
            y: 0,
            width: WIDTH,
            height: HEIGHT,
        });
    }
    let (mut left, mut right, mut top, mut bottom) = (WIDTH, 0, HEIGHT, 0);
    for (index, _) in before
        .iter()
        .zip(now)
        .enumerate()
        .filter(|(_, (a, b))| a != b)
    {
        let (x, y) = (index % WIDTH, index / WIDTH);
        (left, right) = (left.min(x), right.max(x + 1));
        (top, bottom) = (top.min(y), bottom.max(y + 1));
    }
    (left < right).then(|| Area {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

fn difference(before: &[u8], now: &[u8], area: Area, delay: u16) -> Frame<'static> {
    let mut buffer = Vec::with_capacity(area.width * area.height);
    for y in area.y..area.y + area.height {
        let row = y * WIDTH + area.x..y * WIDTH + area.x + area.width;
        let old = before.get(row.clone()).unwrap_or_default();
        for (column, color) in now[row].iter().enumerate() {
            let is_same = old.get(column) == Some(color);
            buffer.push(if is_same { UNCHANGED } else { *color });
        }
    }
    Frame {
        delay,
        dispose: DisposalMethod::Keep,
        transparent: Some(UNCHANGED),
        left: area.x as u16,
        top: area.y as u16,
        width: area.width as u16,
        height: area.height as u16,
        buffer: Cow::Owned(buffer),
        ..Frame::default()
    }
}
