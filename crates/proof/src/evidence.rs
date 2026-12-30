//! Reads the archive that the runner uploaded. Everything in it counts as hostile.
//!
//! Nothing is written to a disk. An archive with anything that was not asked for is refused as a
//! whole, and a picture is kept only as the server has encoded it again.

use std::collections::{BTreeMap, HashSet};
use std::io::{Cursor, Read};

use thiserror::Error;
use zip::ZipArchive;

use crate::clean::{clean_line, clean_text};
use crate::script::{Item, MAX_PATH_BYTES};
use crate::wire::{Attempt, FORMAT, Moment, Report, Side, SideReport};

/// Of the archive as it arrives. Videos hardly get smaller in it.
pub const MAX_ARCHIVE_BYTES: usize = 48 << 20;
const MAX_UNPACKED_BYTES: u64 = 64 << 20;
const MAX_REPORT_BYTES: u64 = 6 << 20;
const MAX_PICTURE_BYTES: u64 = 4 << 20;
const MAX_VIDEO_BYTES: u64 = 16 << 20;
/// Width and height of every picture.
pub const SHOT_SIZE: (u32, u32) = (1280, 720);
const MAX_ATTEMPTS: usize = 3;
const MAX_PAGE_CHARS: usize = 20_000;
const MAX_FILES: usize = 3;
const MAX_FILE_CHARS: usize = 8_000;
const MAX_FILE_NAME_CHARS: usize = 200;
const MAX_LOG_CHARS: usize = 4_000;
const MAX_ERROR_CHARS: usize = 300;
/// Longer than any run. Later times are made up.
const MAX_MS: u32 = 45 * 60 * 1000;
const REPORT_NAME: &str = "result.json";

/// What the server asked for, which the result has to match.
#[derive(Debug, Clone, Copy)]
pub struct Expected<'a> {
    pub proof: &'a str,
    pub run: i64,
    pub base: &'a str,
    pub head: &'a str,
    pub items: &'a [Item],
}

/// Why nothing in an archive is believed.
#[derive(Debug, Error)]
pub enum Refused {
    #[error("the result is over the size limit")]
    TooLarge,
    #[error("the archive cannot be read")]
    Unreadable,
    #[error("the archive holds a file that was not asked for")]
    UnexpectedFile,
    #[error("the archive has no result")]
    NoReport,
    #[error("the result cannot be read")]
    BadReport,
    #[error("the runner program in the repository has another version than this server")]
    OtherFormat,
    #[error("the result belongs to another run")]
    OtherRun,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Evidence {
    pub report: Report,
    /// PNG files that this program has encoded, and WebM files as they came.
    pub files: BTreeMap<String, Vec<u8>>,
}

/// The name of a picture, or of the video when there is no moment.
#[must_use]
pub fn file_name(id: &str, side: Side, moment: Option<Moment>) -> String {
    match moment {
        Some(Moment::Start) => format!("{id}-{side}-start.png"),
        Some(Moment::End) => format!("{id}-{side}-end.png"),
        None => format!("{id}-{side}.webm"),
    }
}

impl Evidence {
    pub fn read(archive: Vec<u8>, expected: Expected<'_>) -> Result<Self, Refused> {
        if archive.len() > MAX_ARCHIVE_BYTES {
            return Err(Refused::TooLarge);
        }
        let mut wanted = wanted_names(expected.items);
        // The words of a `ZipError` can quote the archive.
        let unreadable = |_| Refused::Unreadable;
        let mut archive = ZipArchive::new(Cursor::new(archive)).map_err(unreadable)?;
        if archive.len() > wanted.len() {
            return Err(Refused::UnexpectedFile);
        }
        let mut left = MAX_UNPACKED_BYTES;
        let mut report = None;
        let mut files = BTreeMap::new();
        for index in 0..archive.len() {
            let entry = archive.by_index(index).map_err(unreadable)?;
            let name = entry.name().map_err(unreadable)?.into_owned();
            // Each name counts once, so a second file cannot replace the first.
            if !entry.is_file() || entry.is_symlink() || !wanted.remove(&name) {
                return Err(Refused::UnexpectedFile);
            }
            let is_picture = name.ends_with(".png");
            let limit = if name == REPORT_NAME {
                MAX_REPORT_BYTES
            } else if is_picture {
                MAX_PICTURE_BYTES
            } else {
                MAX_VIDEO_BYTES
            };
            let bytes = match read_at_most(entry, limit.min(left)) {
                // One long recording must not cost the whole proof. Its item then has none.
                Err(Refused::TooLarge) if limit == MAX_VIDEO_BYTES => continue,
                bytes => bytes?,
            };
            left -= bytes.len() as u64;
            if name == REPORT_NAME {
                report = Some(bytes);
            } else if is_picture {
                files.extend(encode_again(&bytes).map(|picture| (name, picture)));
            } else if is_webm(&bytes) {
                files.insert(name, bytes);
            }
        }
        let report = report.ok_or(Refused::NoReport)?;
        let report = read_report(&report, expected)?;
        Ok(Self { report, files })
    }

    #[must_use]
    pub fn has(&self, id: &str, side: Side, moment: Option<Moment>) -> bool {
        self.files.contains_key(&file_name(id, side, moment))
    }

    /// The attempts at one item, or nothing for one that was never tried.
    pub(crate) fn attempts(&self, id: &str, side: Side) -> &[Attempt] {
        let attempts = self.report.items.get(id);
        attempts.map_or(&[], |attempts| attempts.of(side))
    }

    /// The attempt that the pictures and the video show.
    #[must_use]
    pub fn shown(&self, id: &str, side: Side) -> Option<&Attempt> {
        self.attempts(id, side).last()
    }
}

fn wanted_names(items: &[Item]) -> HashSet<String> {
    let mut names = HashSet::from([REPORT_NAME.to_owned()]);
    for item in items {
        for side in [Side::Old, Side::New] {
            for moment in [Some(Moment::Start), Some(Moment::End), None] {
                names.insert(file_name(&item.id, side, moment));
            }
        }
    }
    names
}

/// Does not trust the size that the archive names.
fn read_at_most(entry: impl Read, limit: u64) -> Result<Vec<u8>, Refused> {
    let mut bytes = Vec::new();
    let read = entry.take(limit + 1).read_to_end(&mut bytes);
    read.map_err(|_| Refused::Unreadable)?;
    if bytes.len() as u64 > limit {
        return Err(Refused::TooLarge);
    }
    Ok(bytes)
}

fn read_report(bytes: &[u8], expected: Expected<'_>) -> Result<Report, Refused> {
    let mut report: Report = serde_json::from_slice(bytes).map_err(|_| Refused::BadReport)?;
    if report.format != FORMAT {
        return Err(Refused::OtherFormat);
    }
    let is_ours = report.proof == expected.proof
        && report.run == expected.run.to_string()
        // Someone can press "Re-run" on GitHub, and the server did not ask for that.
        && report.attempt == "1"
        && report.base == expected.base
        && report.head == expected.head;
    if !is_ours {
        return Err(Refused::OtherRun);
    }
    let is_known = |id: &String| expected.items.iter().any(|item| item.id == *id);
    if !report.items.keys().all(is_known) {
        return Err(Refused::BadReport);
    }
    for side in report.old.iter_mut().chain(&mut report.new) {
        tidy_side(side);
    }
    for item in expected.items {
        let Some(attempts) = report.items.get_mut(&item.id) else {
            continue;
        };
        for tried in [&mut attempts.old, &mut attempts.new] {
            if tried.len() > MAX_ATTEMPTS || !tried.iter().all(|one| fits(one, item)) {
                return Err(Refused::BadReport);
            }
            tried.iter_mut().for_each(tidy);
        }
    }
    Ok(report)
}

/// Whether an attempt can have come from this item at all.
fn fits(attempt: &Attempt, item: &Item) -> bool {
    match attempt.stopped {
        Some(stopped) => {
            stopped.step < item.steps.len()
                && attempt.steps_ms.len() == stopped.step
                && attempt.checks.is_empty()
        }
        // A page can break at any check. Without all of them nothing is shown.
        None => {
            attempt.steps_ms.len() <= item.steps.len() && attempt.checks.len() <= item.checks.len()
        }
    }
}

fn tidy(attempt: &mut Attempt) {
    // Whole, because a check compares it with a path.
    attempt.address = clean_line(&attempt.address, MAX_PATH_BYTES);
    attempt.text = clean_text(&attempt.text, MAX_PAGE_CHARS);
    attempt.outline = clean_text(&attempt.outline, MAX_PAGE_CHARS);
    if let Some(files) = &mut attempt.files {
        files.truncate(MAX_FILES);
        for file in files {
            file.name = clean_line(&file.name, MAX_FILE_NAME_CHARS);
            let text = file.text.take();
            file.text = text.map(|text| clean_text(&text, MAX_FILE_CHARS));
        }
    }
    for errors in [&mut attempt.page_errors, &mut attempt.server_errors] {
        errors.truncate(5);
        for error in errors {
            *error = clean_line(error, MAX_ERROR_CHARS);
        }
    }
    let times = attempt.steps_ms.iter_mut().chain(&mut attempt.checked_ms);
    times.for_each(|time| *time = (*time).min(MAX_MS));
    attempt.length_ms = attempt.length_ms.min(MAX_MS);
    let (width, height) = SHOT_SIZE;
    let is_inside = |&(x, y): &(i32, i32)| {
        u32::try_from(x).is_ok_and(|x| x < width) && u32::try_from(y).is_ok_and(|y| y < height)
    };
    attempt.target = attempt.target.filter(is_inside);
}

fn tidy_side(side: &mut SideReport) {
    side.log = clean_text(&side.log, MAX_LOG_CHARS);
    side.seconds = side.seconds.min(MAX_MS / 1000);
}

/// Every pixel as red, green and blue. `None` for anything but a picture of the expected size.
pub(crate) fn decode(png: &[u8]) -> Option<Vec<u8>> {
    let limits = png::Limits { bytes: 16 << 20 };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(png), limits);
    decoder.set_ignore_text_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if (info.width, info.height) != SHOT_SIZE {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut pixels).ok()?;
    pixels.truncate(frame.buffer_size());
    match frame.color_type {
        png::ColorType::Rgb => Some(pixels),
        png::ColorType::Rgba => {
            let (all, _) = pixels.as_chunks::<4>();
            Some(
                all.iter()
                    .flat_map(|[red, green, blue, _]| [*red, *green, *blue])
                    .collect(),
            )
        }
        _ => None,
    }
}

/// Leaves nothing of the file but its pixels.
fn encode_again(png: &[u8]) -> Option<Vec<u8>> {
    let pixels = decode(png)?;
    let mut encoded = Vec::new();
    let mut encoder = png::Encoder::new(&mut encoded, SHOT_SIZE.0, SHOT_SIZE.1);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&pixels).ok()?;
    writer.finish().ok()?;
    Some(encoded)
}

/// Whether a file begins as WebM does. Only the browser of the reader ever decodes it.
fn is_webm(bytes: &[u8]) -> bool {
    const EBML: [u8; 4] = [0x1a, 0x45, 0xdf, 0xa3];
    const DOC_TYPE: [u8; 2] = [0x42, 0x82];
    const SEGMENT: [u8; 4] = [0x18, 0x53, 0x80, 0x67];
    let Some(rest) = bytes.strip_prefix(&EBML) else {
        return false;
    };
    // One byte with its highest bit set holds a length below 127.
    let Some((&length, rest)) = rest.split_first() else {
        return false;
    };
    let length = usize::from(length & 0x7f);
    let is_eight_bytes = bytes[4] == 0x01;
    let (header, body) = if is_eight_bytes {
        let Some((size, rest)) = rest.split_first_chunk::<7>() else {
            return false;
        };
        let size = size
            .iter()
            .fold(0, |size, byte| size << 8 | usize::from(*byte));
        match rest.split_at_checked(size) {
            Some(parts) if size < 100 => parts,
            _ => return false,
        }
    } else {
        match rest.split_at_checked(length) {
            Some(parts) => parts,
            None => return false,
        }
    };
    let names_webm = header
        .windows(7)
        .any(|part| part.starts_with(&DOC_TYPE) && part[2] == 0x84 && part[3..] == *b"webm");
    names_webm && body.starts_with(&SEGMENT)
}
