use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchKind {
    Text,
    Binary,
    /// The host left the patch out because it is too long.
    TooLarge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub section: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub old_path: String,
    pub path: String,
    pub status: FileStatus,
    pub kind: PatchKind,
    pub hunks: Vec<Hunk>,
}

impl FileDiff {
    /// Reads the hunks of a single file, as listed by the GitHub API.
    pub fn from_hunks(
        old_path: String,
        path: String,
        status: FileStatus,
        patch: &str,
    ) -> Result<Self, DiffError> {
        let lines: Vec<&str> = patch.split('\n').collect();
        let mut hunks = Vec::new();
        let mut index = 0;
        while index < lines.len() {
            if lines[index].starts_with("@@ ") {
                let (hunk, next) = parse_hunk(&lines, index)?;
                hunks.push(hunk);
                index = next;
            } else {
                index += 1;
            }
        }
        Ok(Self {
            old_path,
            path,
            status,
            kind: PatchKind::Text,
            hunks,
        })
    }

    /// The shown lines of all hunks.
    pub fn lines(&self) -> impl Iterator<Item = &DiffLine> {
        self.hunks.iter().flat_map(|hunk| &hunk.lines)
    }

    /// The numbers of the lines that the change adds.
    pub fn added_lines(&self) -> impl Iterator<Item = u32> {
        self.lines()
            .filter(|line| line.kind == LineKind::Added)
            .filter_map(|line| line.new_line)
    }

    /// What the change shows of the new version.
    #[must_use]
    pub fn new_text(&self) -> String {
        let lines = self.lines().filter(|line| line.kind != LineKind::Removed);
        let lines: Vec<&str> = lines.map(|line| line.text.as_str()).collect();
        lines.join("\n")
    }

    pub fn changed_lines(&self) -> usize {
        self.lines()
            .filter(|line| line.kind != LineKind::Context)
            .count()
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DiffError {
    #[error("line {line}: malformed file header")]
    FileHeader { line: usize },
    #[error("line {line}: malformed hunk header")]
    HunkHeader { line: usize },
    #[error("line {line}: hunk ended before its declared length")]
    TruncatedHunk { line: usize },
}

pub fn parse(input: &str) -> Result<Vec<FileDiff>, DiffError> {
    let lines: Vec<&str> = input.split('\n').collect();
    let mut files: Vec<FileDiff> = Vec::new();
    let mut index = 0;

    while index < lines.len() {
        let line = lines[index];
        if let Some(header) = line.strip_prefix("diff --git ") {
            let (old_path, path) =
                header_paths(header).ok_or(DiffError::FileHeader { line: index + 1 })?;
            files.push(FileDiff {
                old_path,
                path,
                status: FileStatus::Modified,
                kind: PatchKind::Text,
                hunks: Vec::new(),
            });
        } else if let Some(file) = files.last_mut() {
            if line.starts_with("@@ ") {
                let (hunk, next) = parse_hunk(&lines, index)?;
                file.hunks.push(hunk);
                index = next;
                continue;
            }
            apply_metadata(file, line);
        }
        index += 1;
    }
    Ok(files)
}

fn apply_metadata(file: &mut FileDiff, line: &str) {
    if line.starts_with("new file mode") {
        file.status = FileStatus::Added;
    } else if line.starts_with("deleted file mode") {
        file.status = FileStatus::Deleted;
    } else if let Some(path) = line.strip_prefix("rename from ") {
        file.status = FileStatus::Renamed;
        file.old_path = unquote(path);
    } else if let Some(path) = line.strip_prefix("rename to ") {
        file.path = unquote(path);
    } else if let Some(path) = side_path(line, "--- ", "a/") {
        file.old_path = path;
    } else if let Some(path) = side_path(line, "+++ ", "b/") {
        file.path = path;
    } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
        file.kind = PatchKind::Binary;
    }
}

fn side_path(line: &str, marker: &str, side: &str) -> Option<String> {
    let raw = line.strip_prefix(marker)?.trim_end_matches(['\t', '\r']);
    unquote(raw).strip_prefix(side).map(str::to_owned)
}

fn header_paths(header: &str) -> Option<(String, String)> {
    let header = header.trim_end_matches('\r');
    if header.contains('"') {
        let (old, new) = split_quoted(header)?;
        return Some((
            old.strip_prefix("a/")?.to_owned(),
            new.strip_prefix("b/")?.to_owned(),
        ));
    }
    let rest = header.strip_prefix("a/")?;
    let candidates = rest.match_indices(" b/");
    let mut fallback = None;
    for (at, separator) in candidates {
        let pair = (&rest[..at], &rest[at + separator.len()..]);
        if pair.0 == pair.1 {
            return Some((pair.0.to_owned(), pair.1.to_owned()));
        }
        fallback.get_or_insert(pair);
    }
    fallback.map(|(old, new)| (old.to_owned(), new.to_owned()))
}

fn split_quoted(header: &str) -> Option<(String, String)> {
    let split = if header.starts_with('"') {
        closing_quote(header)? + 1
    } else {
        header.find(" \"")?
    };
    let new = header.get(split..)?.strip_prefix(' ')?;
    Some((unquote(&header[..split]), unquote(new)))
}

fn closing_quote(text: &str) -> Option<usize> {
    let mut escaped = false;
    for (at, byte) in text.bytes().enumerate().skip(1) {
        match byte {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'"' => return Some(at),
            _ => {}
        }
    }
    None
}

fn unquote(raw: &str) -> String {
    let Some(inner) = raw
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return raw.to_owned();
    };
    let bytes = inner.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'\\' || at + 1 == bytes.len() {
            decoded.push(bytes[at]);
            at += 1;
            continue;
        }
        let octal = bytes
            .get(at + 1..at + 4)
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        if let Some(byte) = octal {
            decoded.push(byte);
            at += 4;
            continue;
        }
        decoded.push(match bytes[at + 1] {
            b'a' => 0x07,
            b'b' => 0x08,
            b'v' => 0x0b,
            b'f' => 0x0c,
            b'n' => b'\n',
            b't' => b'\t',
            b'r' => b'\r',
            other => other,
        });
        at += 2;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn parse_hunk(lines: &[&str], start: usize) -> Result<(Hunk, usize), DiffError> {
    let header =
        HunkHeader::parse(lines[start]).ok_or(DiffError::HunkHeader { line: start + 1 })?;
    let mut old_line = header.old_start;
    let mut new_line = header.new_start;
    let mut old_left = header.old_count;
    let mut new_left = header.new_count;
    let mut parsed = Vec::new();
    let mut index = start + 1;

    while old_left > 0 || new_left > 0 {
        let truncated = DiffError::TruncatedHunk { line: index + 1 };
        let Some(line) = lines.get(index) else {
            return Err(truncated);
        };
        index += 1;
        if line.starts_with('\\') {
            continue;
        }
        let (kind, text) = match line.as_bytes().first() {
            Some(b'+') => (LineKind::Added, &line[1..]),
            Some(b'-') => (LineKind::Removed, &line[1..]),
            Some(b' ') => (LineKind::Context, &line[1..]),
            None => (LineKind::Context, *line),
            Some(_) => return Err(truncated),
        };
        let on_old = kind != LineKind::Added;
        let on_new = kind != LineKind::Removed;
        if (on_old && old_left == 0) || (on_new && new_left == 0) {
            return Err(truncated);
        }
        parsed.push(DiffLine {
            kind,
            old_line: on_old.then_some(old_line),
            new_line: on_new.then_some(new_line),
            text: text.to_owned(),
        });
        old_line += u32::from(on_old);
        old_left -= u32::from(on_old);
        new_line += u32::from(on_new);
        new_left -= u32::from(on_new);
    }
    Ok((
        Hunk {
            section: header.section,
            lines: parsed,
        },
        index,
    ))
}

struct HunkHeader {
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
    section: String,
}

impl HunkHeader {
    fn parse(line: &str) -> Option<Self> {
        let (ranges, section) = line.strip_prefix("@@ -")?.split_once(" @@")?;
        let (old, new) = ranges.split_once(" +")?;
        let (old_start, old_count) = parse_range(old)?;
        let (new_start, new_count) = parse_range(new)?;
        Some(Self {
            old_start,
            old_count,
            new_start,
            new_count,
            section: section.trim().to_owned(),
        })
    }
}

fn parse_range(range: &str) -> Option<(u32, u32)> {
    let (start, count) = range.split_once(',').unwrap_or((range, "1"));
    let (start, count): (u32, u32) = (start.parse().ok()?, count.parse().ok()?);
    // The line after the hunk must have a number too.
    start.checked_add(count)?;
    Some((start, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_lines_on_both_sides() {
        let files = parse(
            "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -3,3 +3,4 @@ def f():\n one\n-two\n+TWO\n+extra\n three\n",
        )
        .unwrap();
        let hunk = &files[0].hunks[0];
        assert_eq!(hunk.section, "def f():");
        let numbers: Vec<_> = hunk
            .lines
            .iter()
            .map(|l| (l.old_line, l.new_line))
            .collect();
        assert_eq!(
            numbers,
            [
                (Some(3), Some(3)),
                (Some(4), None),
                (None, Some(4)),
                (None, Some(5)),
                (Some(5), Some(6)),
            ]
        );
        assert_eq!(files[0].changed_lines(), 3);
    }

    #[test]
    fn content_that_looks_like_headers_stays_content() {
        let files = parse(
            "diff --git a/q.sql b/q.sql\n--- a/q.sql\n+++ b/q.sql\n@@ -1,2 +1,2 @@\n--- old comment\n+++ new comment\n same\n",
        )
        .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "q.sql");
        assert_eq!(files[0].hunks[0].lines[0].text, "-- old comment");
        assert_eq!(files[0].hunks[0].lines[1].text, "++ new comment");
    }

    #[test]
    fn reads_added_deleted_renamed_and_binary_files() {
        let files = parse(concat!(
            "diff --git a/new.ts b/new.ts\nnew file mode 100644\n--- /dev/null\n+++ b/new.ts\n@@ -0,0 +1 @@\n+x\n\\ No newline at end of file\n",
            "diff --git a/old.ts b/old.ts\ndeleted file mode 100644\n--- a/old.ts\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n",
            "diff --git a/a b.ts b/c d.ts\nsimilarity index 100%\nrename from a b.ts\nrename to c d.ts\n",
            "diff --git a/i.png b/i.png\nBinary files a/i.png and b/i.png differ\n",
        ))
        .unwrap();
        let summary: Vec<_> = files
            .iter()
            .map(|f| (f.old_path.as_str(), f.path.as_str(), f.status, f.kind))
            .collect();
        assert_eq!(
            summary,
            [
                ("new.ts", "new.ts", FileStatus::Added, PatchKind::Text),
                ("old.ts", "old.ts", FileStatus::Deleted, PatchKind::Text),
                ("a b.ts", "c d.ts", FileStatus::Renamed, PatchKind::Text),
                ("i.png", "i.png", FileStatus::Modified, PatchKind::Binary),
            ]
        );
    }

    #[test]
    fn reads_the_hunks_of_one_file() {
        let patch = "@@ -1 +1 @@\n-a\n+b\n@@ -9,0 +10 @@ fn f()\n+c\n\\ No newline at end of file";
        let file =
            FileDiff::from_hunks("a".into(), "b".into(), FileStatus::Renamed, patch).unwrap();
        assert_eq!(file.hunks.len(), 2);
        assert_eq!(file.hunks[1].lines[0].new_line, Some(10));
    }

    #[test]
    fn decodes_quoted_paths() {
        let files = parse("diff --git \"a/caf\\303\\251.py\" \"b/caf\\303\\251.py\"\n").unwrap();
        assert_eq!(files[0].path, "café.py");
    }

    #[test]
    fn rejects_a_truncated_hunk() {
        let result = parse("diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,2 +1,2 @@\n one");
        assert_eq!(result, Err(DiffError::TruncatedHunk { line: 6 }));
    }
}
