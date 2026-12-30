//! Reads which lines the tests ran, from the report of a coverage tool: LCOV, Cobertura, JaCoCo or
//! the profile of Go. The report can come from the code of a pull request, so nothing of it is shown
//! but numbers of lines in files that the change has.

use std::collections::{BTreeMap, HashMap};
use std::ops::RangeInclusive;
use std::sync::LazyLock;

use knightsaber_core::diff::FileDiff;
use regex::Regex;
use serde::{Deserialize, Serialize};

/// A block of Go is never that long, and a wrong number would fill the memory.
const MAX_BLOCK: u32 = 10_000;

static TAG: LazyLock<Regex> = LazyLock::new(|| {
    let tags =
        r#"<(class|package|sourcefile|line)\b((?:[^>"]|"[^"]*")*)>|<source>([^<]*)</source>"#;
    Regex::new(tags).expect("the pattern for tags is valid")
});
static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"([\w-]+)\s*=\s*"([^"]*)""#).expect("the pattern for attributes is valid")
});

/// Which lines of which files can run, and whether a test ran them.
#[derive(Debug, Default)]
pub struct Coverage {
    files: HashMap<String, BTreeMap<u32, bool>>,
}

/// The new lines that no test ran.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Untested {
    /// New lines that the report knows. Empty lines and comments are not among them.
    pub measured: usize,
    pub missed: usize,
    /// In the order of the change.
    pub places: Vec<UntestedLines>,
}

/// Lines in a row, apart from those that cannot run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UntestedLines {
    pub path: String,
    /// Counted from 1.
    pub first: u32,
    pub last: u32,
}

impl Coverage {
    /// Returns `None` when the text is no report that is known, or names no lines.
    #[must_use]
    pub fn read(text: &str) -> Option<Self> {
        let mut found = Self::default();
        let start = text.trim_start_matches('\u{feff}').trim_start();
        if start.starts_with("mode: ") {
            found.read_go(text);
        } else if start.starts_with('<') {
            found.read_xml(text);
        } else {
            found.read_lcov(text);
        }
        found.files.retain(|_, lines| !lines.is_empty());
        (!found.files.is_empty()).then_some(found)
    }

    /// A line that any test ran counts as run.
    fn add(&mut self, path: &str, lines: RangeInclusive<u32>, is_run: bool) {
        let path = path.replace('\\', "/");
        let path = path.strip_prefix("./").unwrap_or(&path);
        if !self.files.contains_key(path) {
            self.files.insert(path.to_owned(), BTreeMap::new());
        }
        if let Some(own) = self.files.get_mut(path) {
            for line in lines {
                *own.entry(line).or_default() |= is_run;
            }
        }
    }

    fn read_lcov(&mut self, text: &str) {
        let mut path = "";
        for line in text.lines() {
            if let Some(own) = line.strip_prefix("SF:") {
                path = own.trim();
            } else if let Some((number, count)) =
                line.strip_prefix("DA:").and_then(|own| own.split_once(','))
                && let Ok(number) = number.trim().parse()
                && !path.is_empty()
            {
                self.add(path, number..=number, is_above_zero(count));
            }
        }
    }

    /// Reads `example.com/shop/cart.go:10.2,12.16 3 1`.
    fn read_go(&mut self, text: &str) {
        for line in text.lines() {
            let mut parts = line.rsplitn(3, ' ');
            let (Some(count), Some(_), Some(place)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Some((path, (start, end))) = place
                .rsplit_once(':')
                .and_then(|(path, range)| Some((path, range.split_once(',')?)))
            else {
                continue;
            };
            let number = |own: &str| own.split('.').next()?.parse::<u32>().ok();
            if let (Some(start), Some(end)) = (number(start), number(end))
                && end.saturating_sub(start) < MAX_BLOCK
            {
                self.add(path, start..=end, is_above_zero(count));
            }
        }
    }

    /// Cobertura names a file at each class, and JaCoCo below a package.
    fn read_xml(&mut self, text: &str) {
        let mut sources = Vec::new();
        let (mut package, mut path) = (String::new(), String::new());
        for tag in TAG.captures_iter(text) {
            if let Some(source) = tag.get(3) {
                sources.push(source.as_str().trim().trim_end_matches('/').to_owned());
                continue;
            }
            let attributes: HashMap<&str, &str> = ATTRIBUTE
                .captures_iter(&tag[2])
                .filter_map(|own| Some((own.get(1)?.as_str(), own.get(2)?.as_str())))
                .collect();
            let get = |name: &str| attributes.get(name).copied();
            match &tag[1] {
                "package" => {
                    get("name").unwrap_or_default().clone_into(&mut package);
                    path.clear();
                }
                "class" => {
                    path = match (get("filename"), sources.as_slice()) {
                        (None, _) => String::new(),
                        // With several, nobody knows which one is meant.
                        (Some(own), [source]) if !own.starts_with('/') && !source.is_empty() => {
                            format!("{source}/{own}")
                        }
                        (Some(own), _) => own.to_owned(),
                    };
                }
                "sourcefile" => {
                    path = format!("{package}/{}", get("name").unwrap_or_default());
                }
                _ if path.is_empty() => {}
                _ => {
                    let number = get("number").or_else(|| get("nr"));
                    let count = get("hits").or_else(|| get("ci"));
                    if let (Some(Ok(number)), Some(count)) = (number.map(str::parse), count) {
                        self.add(&path, number..=number, is_above_zero(count));
                    }
                }
            }
        }
    }

    /// Compares the report with the lines that a change adds.
    #[must_use]
    pub fn untested(&self, files: &[FileDiff]) -> Untested {
        let mut found = Untested::default();
        for file in files {
            let Some(lines) = self.lines_of(&file.path) else {
                continue;
            };
            let mut is_open = false;
            // In the order of the file, so that lines which cannot run do not break a row.
            for line in file.lines().filter_map(|line| Some((line.new_line?, line))) {
                let (number, line) = line;
                let is_added = line.kind == knightsaber_core::diff::LineKind::Added;
                match lines.get(&number) {
                    Some(is_run) if is_added => {
                        found.measured += 1;
                        if *is_run {
                            is_open = false;
                            continue;
                        }
                        found.missed += 1;
                        match found.places.last_mut() {
                            Some(place) if is_open => place.last = number,
                            _ => found.places.push(UntestedLines {
                                path: file.path.clone(),
                                first: number,
                                last: number,
                            }),
                        }
                        is_open = true;
                    }
                    None if is_added => {}
                    _ => is_open = false,
                }
            }
        }
        found
    }

    /// Tools write paths from the top of the disk, from a folder of the repository or, in Go, behind
    /// the name of the module. `None` when it is not clear which file is meant.
    fn lines_of(&self, path: &str) -> Option<&BTreeMap<u32, bool>> {
        if let Some(own) = self.files.get(path) {
            return Some(own);
        }
        let is_same = |own: &str| {
            if let Some(before) = own.strip_suffix(path)
                && before.ends_with('/')
            {
                // Many folders have a file such as `index.ts`.
                return path.contains('/') || self.files.keys().all(|all| all.starts_with(before));
            }
            let before = path.strip_suffix(own);
            own.contains('/') && before.is_some_and(|before| before.ends_with('/'))
        };
        let mut same = self.files.iter().filter(|(own, _)| is_same(own));
        let (_, lines) = same.next()?;
        same.next().is_none().then_some(lines)
    }
}

fn is_above_zero(count: &str) -> bool {
    let count = count.split(',').next().unwrap_or_default().trim();
    count.parse::<f64>().is_ok_and(|count| count > 0.0)
}

#[cfg(test)]
mod tests {
    use knightsaber_core::diff::parse;

    use super::*;

    /// Adds five lines at the top of a file.
    fn change(path: &str) -> Vec<FileDiff> {
        let text = format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1,1 +1,6 @@\n+a\n+b\n+\n+c\n+d\n e\n"
        );
        parse(&text).unwrap()
    }

    fn missed(report: &str, path: &str) -> (usize, Vec<(u32, u32)>) {
        let found = Coverage::read(report).unwrap().untested(&change(path));
        let places = found.places.iter().map(|own| (own.first, own.last));
        (found.measured, places.collect())
    }

    #[test]
    fn every_format_says_the_same() {
        // Line 1 ran, 2 and 4 did not, 3 is empty, 5 ran, and 6 is not new.
        let lcov = "TN:\nSF:src/shop/a.go\nDA:1,3\nDA:2,0\nDA:4,0\nDA:5,1\nDA:6,0\nend_of_record\n";
        let go = "mode: set\nexample.com/web/src/shop/a.go:1.2,1.9 1 1\n\
                  example.com/web/src/shop/a.go:2.2,2.9 1 0\nexample.com/web/src/shop/a.go:4.2,4.9 1 0\n\
                  example.com/web/src/shop/a.go:5.1,5.9 1 0\nexample.com/web/src/shop/a.go:5.2,5.9 1 4\n";
        let cobertura = "<?xml version=\"1.0\"?><coverage><sources><source>/w/web/src</source></sources>\
            <package name=\"shop\"><class name=\"a>b\" filename=\"shop/a.go\"><lines><line number=\"1\" hits=\"1\"/>\
            <line number=\"2\" hits=\"0\"/><line number=\"4\" hits=\"0\"/><line number=\"5\" hits=\"2\"/></lines></class></package></coverage>";
        let jacoco = "<report name=\"x\"><package name=\"src/shop\"><class name=\"src/shop/A\" sourcefilename=\"a.go\"/>\
            <sourcefile name=\"a.go\"><line nr=\"1\" mi=\"0\" ci=\"2\"/><line nr=\"2\" mi=\"3\" ci=\"0\"/>\
            <line nr=\"4\" mi=\"1\" ci=\"0\"/><line nr=\"5\" mi=\"0\" ci=\"1\"/></sourcefile></package></report>";
        for report in [lcov, go, cobertura, jacoco] {
            assert_eq!(
                missed(report, "src/shop/a.go"),
                (4, vec![(2, 4)]),
                "{report}"
            );
        }
        assert!(Coverage::read("nothing of this kind").is_none());
        assert!(Coverage::read("<html></html>").is_none());
    }

    #[test]
    fn a_file_that_is_not_clearly_the_same_is_left_out() {
        let one = |path: &str| format!("SF:{path}\nDA:1,0\n");
        // From the top of the disk, and from a folder of the repository.
        assert_eq!(missed(&one("/w/web/src/a.ts"), "src/a.ts").0, 1);
        assert_eq!(missed(&one("src/a.ts"), "web/src/a.ts").0, 1);
        assert_eq!(missed(&one("/w/index.ts"), "index.ts").0, 1);
        let two = one("/w/index.ts") + &one("/w/api/index.ts");
        assert_eq!(missed(&two, "index.ts").0, 1);
        assert_eq!(
            missed(&two.replace("/w/index", "/w/other"), "index.ts").0,
            0
        );
        assert_eq!(missed(&one("index.ts"), "api/index.ts").0, 0);
        let both = one("a/src/a.ts") + &one("b/src/a.ts");
        assert_eq!(missed(&both, "src/a.ts").0, 0);
    }
}
