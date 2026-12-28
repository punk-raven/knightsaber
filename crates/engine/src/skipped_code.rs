//! Names the files that the built-in list leaves out although they can hold code that runs.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use knightsaber_core::filter::SkippedCode;
use serde::{Deserialize, Serialize};

use crate::review::SkippedFile;

/// More files than this are only counted for each folder, because there can be thousands.
const MAX_NAMED: usize = 5;

/// One file, or a folder with all its files that no model read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedPlace {
    pub path: String,
    pub files: usize,
    pub reason: String,
}

/// Leaves out deleted files, data, and what the owner has put on a list.
#[must_use]
pub fn skipped_code(skipped: &[SkippedFile]) -> Vec<SkippedPlace> {
    let is_built_in = |file: &&SkippedFile| !file.is_deleted && !file.is_on_own_list;
    let files = skipped.iter().filter(is_built_in);
    let files = files.filter_map(|file| Some((file.path.as_str(), SkippedCode::of(&file.path)?)));
    let files: Vec<_> = files.collect();
    let names_all = files.len() <= MAX_NAMED;
    let mut places: Vec<SkippedPlace> = Vec::new();
    let mut known = HashMap::new();
    for (path, code) in files {
        if !names_all {
            match known.entry(code) {
                Entry::Occupied(place) => {
                    let place: &mut SkippedPlace = &mut places[*place.get()];
                    place.files += 1;
                    let count = place.files;
                    (place.path, place.reason) = match code {
                        SkippedCode::InFolder(folder) => (
                            folder.to_owned(),
                            format!("{count} files in a folder for built or foreign code"),
                        ),
                        SkippedCode::Minified => {
                            ("*.min.js".to_owned(), format!("{count} minified files"))
                        }
                    };
                    continue;
                }
                Entry::Vacant(place) => {
                    place.insert(places.len());
                }
            }
        }
        let reason = match code {
            SkippedCode::InFolder(_) => "it is in a folder for built or foreign code",
            SkippedCode::Minified => "it is minified",
        };
        places.push(SkippedPlace {
            path: path.to_owned(),
            files: 1,
            reason: reason.to_owned(),
        });
    }
    places
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skipped(path: &str) -> SkippedFile {
        SkippedFile {
            path: path.to_owned(),
            is_deleted: false,
            is_on_own_list: false,
            old: None,
        }
    }

    fn told(files: &[SkippedFile]) -> Vec<String> {
        let places = skipped_code(files).into_iter();
        places
            .map(|place| format!("{}: {}", place.path, place.reason))
            .collect()
    }

    #[test]
    fn a_few_files_are_named_and_deleted_or_data_files_are_not() {
        let mut files = [
            "vendor/a.go",
            "vendor/b.go",
            "app.min.js",
            "uv.lock",
            "dist/a.map",
        ]
        .map(skipped)
        .to_vec();
        files.push(SkippedFile {
            is_deleted: true,
            ..skipped("vendor/old.go")
        });
        files.push(SkippedFile {
            is_on_own_list: true,
            ..skipped("vendor/own.go")
        });
        assert_eq!(
            told(&files),
            [
                "vendor/a.go: it is in a folder for built or foreign code",
                "vendor/b.go: it is in a folder for built or foreign code",
                "app.min.js: it is minified",
            ]
        );
    }

    #[test]
    fn thousands_of_files_become_one_line_for_each_folder() {
        let many = (0..5_000).map(|n| skipped(&format!("node_modules/{n}/index.js")));
        let mut files: Vec<_> = many.collect();
        files.extend(["a.min.js", "web/b.min.js", "dist/app.js"].map(skipped));
        assert_eq!(
            told(&files),
            [
                "node_modules/: 5000 files in a folder for built or foreign code",
                "*.min.js: 2 minified files",
                "dist/app.js: it is in a folder for built or foreign code",
            ]
        );
    }
}
