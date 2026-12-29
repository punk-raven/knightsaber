use std::cmp::Reverse;
use std::collections::HashMap;

use knightsaber_core::diff::PatchKind;

use crate::code_map::imports_among;
use crate::related::is_test;
use crate::render::render_file;
use crate::review::ChangedFile;

/// Why a file is left out that does not fit into one request.
pub(crate) const TOO_LARGE: &str = "the change is too large";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotReviewed {
    pub path: String,
    pub reason: &'static str,
}

#[derive(Debug, Default)]
pub struct Batch<'a> {
    pub files: Vec<&'a ChangedFile>,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct BatchPlan<'a> {
    pub batches: Vec<Batch<'a>>,
    pub not_reviewed: Vec<NotReviewed>,
}

impl Batch<'_> {
    pub fn paths(&self) -> impl Iterator<Item = &str> + Clone {
        self.files.iter().map(|file| file.diff.path.as_str())
    }
}

impl BatchPlan<'_> {
    fn leave_out(&mut self, file: &ChangedFile, reason: &'static str) {
        self.not_reviewed.push(NotReviewed {
            path: file.diff.path.clone(),
            reason,
        });
    }
}

/// Falls back to the bare change when it does not fit together with its surrounding code.
fn render_within(file: &ChangedFile, max_chars: usize) -> Option<String> {
    if file.diff.kind == PatchKind::TooLarge {
        return None;
    }
    [file.content.as_deref(), None]
        .into_iter()
        .map(|content| render_file(&file.diff, content))
        .find(|text| text.len() <= max_chars)
}

/// Puts items into one request until one of the limits is reached. An item that is over a limit by
/// itself gets a request of its own.
pub(crate) fn in_requests<T, const N: usize>(
    items: impl IntoIterator<Item = T>,
    limits: [usize; N],
    size_of: impl Fn(&T) -> [usize; N],
) -> Vec<Vec<T>> {
    let mut requests: Vec<Vec<T>> = Vec::new();
    let mut sizes = [0; N];
    for item in items {
        let own = size_of(&item);
        for (size, own) in sizes.iter_mut().zip(own) {
            *size += own;
        }
        match requests.last_mut() {
            Some(request) if sizes.iter().zip(limits).all(|(size, most)| *size <= most) => {
                request.push(item);
            }
            _ => {
                sizes = own;
                requests.push(vec![item]);
            }
        }
    }
    requests
}

/// Every file left out is reported, so a partial review never looks like a complete one.
///
/// Files that belong together share a batch where they fit. That never takes more batches, or leaves
/// more files out, than filling them in the order of the files.
pub fn plan<'a>(
    files: impl IntoIterator<Item = &'a ChangedFile>,
    batch_chars: usize,
    max_batches: usize,
) -> BatchPlan<'a> {
    let mut plan = BatchPlan::default();
    let mut rendered = Vec::new();
    for file in files {
        match render_within(file, batch_chars) {
            Some(text) => rendered.push((file, text)),
            None => plan.leave_out(file, TOO_LARGE),
        }
    }
    let sizes: Vec<usize> = rendered.iter().map(|(_, text)| text.len()).collect();
    let packing = pack_together(&sizes, batch_chars, max_batches, || {
        let files: Vec<&ChangedFile> = rendered.iter().map(|(file, _)| *file).collect();
        related_files(&files)
    });
    for own in &packing.batches {
        let mut batch = Batch::default();
        for &index in own {
            let (file, text) = &rendered[index];
            batch.files.push(file);
            batch.text.push_str(text);
            batch.text.push('\n');
        }
        plan.batches.push(batch);
    }
    for index in packing.left_out {
        plan.leave_out(rendered[index].0, "the pull request is over the size limit");
    }
    plan
}

/// Files by their position, in the order of the pull request.
#[derive(Debug, Default)]
struct Packing {
    batches: Vec<Vec<usize>>,
    left_out: Vec<usize>,
}

impl Packing {
    fn cost(&self) -> (usize, usize) {
        (self.left_out.len(), self.batches.len())
    }
}

/// Uses as many of the links as cost nothing. The first ones matter most.
fn pack_together(
    sizes: &[usize],
    batch_chars: usize,
    max_batches: usize,
    links: impl FnOnce() -> Vec<(usize, usize)>,
) -> Packing {
    let alone = (0..sizes.len()).map(|index| vec![index]).collect();
    let in_order = pack(alone, sizes, batch_chars, max_batches);
    // With a single batch there is nothing to choose.
    if in_order.batches.len() < 2 {
        return in_order;
    }
    let links = links();
    let mut used = links.len();
    while used > 0 {
        let groups = join(&links[..used], sizes, batch_chars);
        let packing = pack(groups, sizes, batch_chars, max_batches);
        if packing.cost() <= in_order.cost() {
            return packing;
        }
        used /= 2;
    }
    in_order
}

/// What these files take up in a batch, with a line break after each.
fn room_of(group: &[usize], sizes: &[usize]) -> usize {
    group.iter().map(|&index| sizes[index] + 1).sum()
}

/// Whether a batch that is filled up to `used` has room. The last line break may stand out.
fn fits(used: usize, room: usize, batch_chars: usize) -> bool {
    used + room <= batch_chars + 1
}

/// Joins linked files into groups that fit into one batch, in the order of their first files.
fn join(links: &[(usize, usize)], sizes: &[usize], batch_chars: usize) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = (0..sizes.len()).map(|index| vec![index]).collect();
    let mut group_of: Vec<usize> = (0..sizes.len()).collect();
    for &(one, other) in links {
        let (one, other) = (group_of[one], group_of[other]);
        let (first, second) = (one.min(other), one.max(other));
        let room = room_of(&groups[second], sizes);
        if first == second || !fits(room_of(&groups[first], sizes), room, batch_chars) {
            continue;
        }
        let moved = std::mem::take(&mut groups[second]);
        for &index in &moved {
            group_of[index] = first;
        }
        groups[first].extend(moved);
    }
    groups.retain(|group| !group.is_empty());
    groups.iter_mut().for_each(|group| group.sort_unstable());
    groups
}

/// Puts each group into the first batch with room for it. When there can be no more batches, the
/// files of a group go where they fit one by one.
fn pack(
    groups: Vec<Vec<usize>>,
    sizes: &[usize],
    batch_chars: usize,
    max_batches: usize,
) -> Packing {
    let mut packing = Packing::default();
    let mut used: Vec<usize> = Vec::new();
    for group in groups {
        let parts = if fitting(&used, room_of(&group, sizes), batch_chars).is_none()
            && used.len() == max_batches
        {
            group.into_iter().map(|index| vec![index]).collect()
        } else {
            vec![group]
        };
        for part in parts {
            let room = room_of(&part, sizes);
            if let Some(at) = fitting(&used, room, batch_chars) {
                used[at] += room;
                packing.batches[at].extend(part);
            } else if used.len() < max_batches {
                used.push(room);
                packing.batches.push(part);
            } else {
                packing.left_out.extend(part);
            }
        }
    }
    let batches = packing.batches.iter_mut();
    batches.for_each(|batch| batch.sort_unstable());
    packing.left_out.sort_unstable();
    packing
}

fn fitting(used: &[usize], room: usize, batch_chars: usize) -> Option<usize> {
    used.iter().position(|&used| fits(used, room, batch_chars))
}

/// Pairs of files that are easier to judge together: first tests with what they test, then files
/// with those they import.
fn related_files(files: &[&ChangedFile]) -> Vec<(usize, usize)> {
    let paths: Vec<&str> = files.iter().map(|file| file.diff.path.as_str()).collect();
    let mut links = tests_with_code(&paths);
    links.extend(imports_among(files));
    links
}

/// Finds the changed file that each changed test is named after. Of several, that in the most similar
/// folder counts.
fn tests_with_code(paths: &[&str]) -> Vec<(usize, usize)> {
    let named: Vec<Named<'_>> = paths.iter().map(|path| Named::of(path)).collect();
    let mut code: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, own) in named.iter().enumerate().filter(|(_, own)| !own.is_test) {
        code.entry(own.topic).or_default().push(index);
    }
    let tests = named.iter().enumerate().filter(|(_, own)| own.is_test);
    let links = tests.filter_map(|(test, own)| {
        let found = code.get(own.topic)?.iter().copied();
        let found = found.filter(|&index| named[index].language == own.language);
        let best = found.max_by_key(|&index| {
            let folder = named[index].folder;
            let depth = folder.split('/').count();
            let shared = shared_folders(own.folder, folder);
            (shared, Reverse(depth), Reverse(index))
        });
        Some((test, best?))
    });
    links.collect()
}

/// What the path of a file says about it.
struct Named<'a> {
    folder: &'a str,
    /// The name without its ending and without what marks a test.
    topic: &'a str,
    language: &'a str,
    is_test: bool,
}

impl<'a> Named<'a> {
    fn of(path: &'a str) -> Self {
        const STARTS: [&str; 2] = ["test_", "test-"];
        const ENDS: [&str; 11] = [
            "_test", "-test", ".test", "_tests", "_spec", "-spec", ".spec", ".cy", "Tests", "Test",
            "Spec",
        ];
        let (mut folder, file) = path.rsplit_once('/').unwrap_or(("", path));
        let (stem, ending) = file.rsplit_once('.').unwrap_or((file, ""));
        let bare = STARTS.iter().find_map(|start| stem.strip_prefix(start));
        let bare = bare.or_else(|| ENDS.iter().find_map(|end| stem.strip_suffix(end)));
        let bare = bare.filter(|bare| !bare.is_empty());
        let is_test = bare.is_some() || is_test(path);
        let mut topic = bare.unwrap_or(stem);
        // In Rust, `cart/mod.rs` and `cart/tests.rs` are both about `cart`.
        let is_for_folder = ending == "rs" && ["mod", "tests", "test"].contains(&topic);
        if is_for_folder && !folder.is_empty() {
            (folder, topic) = folder.rsplit_once('/').unwrap_or(("", folder));
        }
        Self {
            folder,
            topic,
            language: language(ending),
            is_test: is_test || ending == "rs" && stem == "tests",
        }
    }
}

/// Endings that a test and its code can mix count as one language.
fn language(ending: &str) -> &str {
    match ending {
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" => "js",
        "c" | "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" => "c",
        "java" | "kt" | "scala" | "groovy" => "java",
        other => other,
    }
}

/// How many folders two paths have in common at their start and at their end, because tests often lie
/// in a second tree of the same shape.
fn shared_folders(one: &str, other: &str) -> usize {
    let same = |(one, other): &(&str, &str)| one == other;
    let start = one.split('/').zip(other.split('/')).take_while(same);
    let end = one.rsplit('/').zip(other.rsplit('/')).take_while(same);
    start.count() + end.count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use knightsaber_core::diff::parse;

    fn file(path: &str, size: usize) -> ChangedFile {
        let text = "x".repeat(size);
        let diff = format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-a\n+{text}\n"
        );
        ChangedFile {
            diff: parse(&diff).unwrap().remove(0),
            content: None,
            already_reviewed: false,
        }
    }

    #[test]
    fn splits_by_size_and_reports_what_was_left_out() {
        let files = [
            file("a", 300),
            file("b", 300),
            file("huge", 2000),
            file("c", 300),
            file("d", 300),
            file("e", 300),
        ];
        let plan = plan(&files, 800, 2);
        let batches: Vec<Vec<&str>> = plan
            .batches
            .iter()
            .map(|batch| batch.files.iter().map(|f| f.diff.path.as_str()).collect())
            .collect();
        assert_eq!(batches, [["a", "b"], ["c", "d"]]);
        let left_out: Vec<_> = plan.not_reviewed.iter().map(|n| n.path.as_str()).collect();
        assert_eq!(left_out, ["huge", "e"]);
    }

    fn paths_of(plan: &BatchPlan<'_>) -> Vec<Vec<String>> {
        let batches = plan.batches.iter();
        batches
            .map(|batch| batch.paths().map(str::to_owned).collect())
            .collect()
    }

    #[test]
    fn a_test_and_an_imported_file_share_the_batch_of_their_code() {
        let mut page = file("web/page.ts", 300);
        page.content = Some(format!(
            "{}\nimport {{ total }} from \"./cart\";",
            "x".repeat(300)
        ));
        let files = [
            page,
            file("web/other.ts", 300),
            file("shop/tax.py", 300),
            file("web/cart.ts", 300),
            file("tests/test_tax.py", 300),
            file("web/last.ts", 300),
        ];
        let expected = [
            ["web/page.ts", "web/cart.ts"],
            ["web/other.ts", "web/last.ts"],
            ["shop/tax.py", "tests/test_tax.py"],
        ];
        for _ in 0..3 {
            assert_eq!(paths_of(&plan(&files, 900, 9)), expected);
        }
    }

    #[test]
    fn imported_files_of_typed_languages_share_a_batch() {
        let importing = |path: &str, import: &str| {
            let mut file = file(path, 300);
            file.content = Some(format!("{import}\n{}", "x".repeat(300)));
            file
        };
        let files = [
            importing("shop/till.go", "import \"acme.test/shop/tax\""),
            importing("src/page.rs", "use crate::cart::Cart;"),
            importing("a/com/Till.java", "import com.cart.Item;"),
            file("tax/rate.go", 300),
            file("src/cart.rs", 300),
            file("a/com/cart/Item.java", 300),
        ];
        let expected = [
            ["shop/till.go", "tax/rate.go"],
            ["src/page.rs", "src/cart.rs"],
            ["a/com/Till.java", "a/com/cart/Item.java"],
        ];
        assert_eq!(paths_of(&plan(&files, 900, 9)), expected);
    }

    #[test]
    fn a_test_finds_its_code_in_many_languages() {
        for (test, code) in [
            ("tests/shop/test_cart.py", "src/shop/cart.py"),
            ("cart_test.go", "cart.go"),
            ("web/cart.test.tsx", "web/cart.ts"),
            ("web/__tests__/Cart.jsx", "web/Cart.vue"),
            ("src/test/java/a/CartTest.java", "src/main/java/a/Cart.java"),
            ("Shop.Tests/CartTests.cs", "Shop/Cart.cs"),
            ("spec/models/cart_spec.rb", "app/models/cart.rb"),
            ("src/cart/tests.rs", "src/cart/mod.rs"),
            ("src/cart/tests.rs", "src/cart.rs"),
            ("tests/cart.rs", "src/cart.rs"),
            ("lib/cart_test.cc", "lib/cart.h"),
        ] {
            // The others have the same name in another folder or language.
            let ending = code.rsplit('.').next().unwrap();
            let far = format!("x/y/z/w/v/cart.{ending}");
            let paths = [far.as_str(), "cart.sql", test, code];
            assert_eq!(tests_with_code(&paths), [(2, 3)], "{test}");
        }
        assert_eq!(tests_with_code(&["Latest.java", "La.java", "test.py"]), []);
    }

    #[test]
    fn groups_never_cost_a_batch_or_a_file() {
        // A small generator, so that every run tries the same.
        let mut state = 7_u64;
        let mut next = |below: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 33) as usize % below
        };
        for _ in 0..3_000 {
            let count = 1 + next(12);
            let sizes: Vec<usize> = (0..count).map(|_| 1 + next(100)).collect();
            let links: Vec<_> = (0..next(15)).map(|_| (next(count), next(count))).collect();
            let max = 1 + next(6);
            let packing = pack_together(&sizes, 100, max, || links.clone());
            let mut all: Vec<usize> = packing.batches.concat();
            all.extend(&packing.left_out);
            all.sort_unstable();
            assert_eq!(all, Vec::from_iter(0..count), "each file once");
            for batch in &packing.batches {
                assert!(room_of(batch, &sizes) <= 101, "{batch:?} of {sizes:?}");
            }
            // What filling one batch after the other would take.
            let (mut batches, mut used) = (1, 0);
            for size in &sizes {
                if used + size > 100 {
                    (batches, used) = (batches + 1, 0);
                }
                used += size + 1;
            }
            if batches <= max {
                assert!(packing.left_out.is_empty() && packing.batches.len() <= batches);
            }
        }
    }
}
