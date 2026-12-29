use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result, bail, ensure};
use knightsaber_core::diff;
use knightsaber_core::filter::ReviewFilter;
use knightsaber_engine::knowledge::Repository;
use knightsaber_engine::{ChangedFile, Codebase, DocChecks, PullRequest, SourceFile};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Larger source files are usually generated.
const MAX_SOURCE_BYTES: u64 = 200_000;
const SYMLINK: &str = "120000";

/// The top folder of the checkout that a folder belongs to.
pub async fn root(folder: &Path) -> Result<PathBuf> {
    let output = run(folder, &["rev-parse", "--show-toplevel"]).await?;
    let path = String::from_utf8(output).context("the path of the repository is not UTF-8")?;
    let path = path.strip_suffix('\n').unwrap_or(&path);
    ensure!(!path.is_empty(), "there is no repository in this folder");
    Ok(path.into())
}

/// The full id of the commit that a revision names. Everything else is refused, such as an option
/// of git, a range or a path.
pub async fn commit(repo: &Path, revision: &str) -> Result<String> {
    let name = format!("{revision}^{{commit}}");
    let is_plain = !revision.is_empty() && !revision.starts_with('-');
    let found = if is_plain {
        let args = [
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &name,
        ];
        run(repo, &args).await.ok()
    } else {
        None
    };
    let id = found.and_then(|id| String::from_utf8(id).ok());
    let id = id.as_deref().unwrap_or_default().trim();
    let is_id = id.len() >= 40 && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    ensure!(
        is_id,
        "{revision:?} does not name a commit of this repository"
    );
    Ok(id.to_owned())
}

/// Reads a change and the code around it. With `whole`, that is also code in other languages and
/// configuration, which only lookups need.
pub async fn load(
    repo: &Path,
    base: &str,
    head: &str,
    filter: &ReviewFilter,
    whole: bool,
) -> Result<PullRequest> {
    let range = format!("{base}...{head}");
    let patch = run(
        repo,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--find-renames",
            "--unified=3",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--end-of-options",
            &range,
            // Or a name with a bracket that leads to no commit counts as a pattern for files.
            "--",
        ],
    )
    .await?;
    let message = run(
        repo,
        &["log", "-1", "--format=%B", "--end-of-options", head, "--"],
    )
    .await?;
    let message = String::from_utf8_lossy(&message);
    let (title, description) = message
        .trim()
        .split_once('\n')
        .unwrap_or((message.trim(), ""));

    let (diffs, skipped): (Vec<_>, Vec<_>) = diff::parse(&String::from_utf8_lossy(&patch))?
        .into_iter()
        .partition(|file| filter.keeps(file));
    let names: Vec<String> = diffs
        .iter()
        .map(|file| format!("{head}:{}", file.path))
        .collect();
    let contents = read_blobs(repo, &names).await?;
    let whole =
        whole || DocChecks::default().needs_whole_repository(diffs.iter().map(|d| d.path.as_str()));
    let changed = diffs.iter().chain(&skipped);
    let changed: Vec<&str> = changed.map(|file| file.path.as_str()).collect();
    let reads_code = Codebase::reader(&changed, true);
    let reads = |path: &str| reads_code(path) || (whole && Repository::reads(path, filter));
    Ok(PullRequest {
        title: title.trim().to_owned(),
        description: description.trim().to_owned(),
        files: diffs
            .into_iter()
            .zip(contents)
            .map(|(diff, content)| ChangedFile {
                diff,
                content,
                already_reviewed: false,
            })
            .collect(),
        skipped: skipped.into_iter().map(Into::into).collect(),
        codebase: Codebase::new(files(repo, head, MAX_SOURCE_BYTES, reads).await?),
    })
}

/// Reads the files of one version that `reads` accepts and that are not larger than `max_bytes`.
pub async fn files(
    repo: &Path,
    commit: &str,
    max_bytes: u64,
    reads: impl Fn(&str) -> bool,
) -> Result<Vec<SourceFile>> {
    let listing = run(
        repo,
        &[
            "ls-tree",
            "-r",
            "-z",
            "--full-tree",
            "--format=%(objectmode) %(objectsize) %(objectname) %(path)",
            "--end-of-options",
            commit,
        ],
    )
    .await?;
    let listing = String::from_utf8_lossy(&listing);
    let (names, paths): (Vec<String>, Vec<&str>) = listing
        .split('\0')
        .filter_map(|entry| {
            let (mode, rest) = entry.split_once(' ')?;
            let (size, rest) = rest.split_once(' ')?;
            let (id, path) = rest.split_once(' ')?;
            let is_small = size.parse::<u64>().is_ok_and(|size| size <= max_bytes);
            let is_wanted = mode != SYMLINK && is_small && reads(path);
            is_wanted.then(|| (id.to_owned(), path))
        })
        .unzip();
    let contents = read_blobs(repo, &names).await?;
    let files = paths.into_iter().zip(contents);
    let files = files.filter_map(|(path, content)| {
        Some(SourceFile {
            path: path.to_owned(),
            content: content?,
        })
    });
    Ok(files.collect())
}

pub async fn run(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .context("could not start git")?;
    if !output.status.success() {
        bail!(
            "git failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

/// Returns nothing for a name with a line break in it, because git takes one name from each line.
async fn read_blobs(repo: &Path, names: &[String]) -> Result<Vec<Option<String>>> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("could not start git")?;
    let mut stdin = child.stdin.take().context("git stdin is unavailable")?;
    let mut request = String::new();
    for name in names {
        // Git answers an empty line like the name of a missing file.
        request.push_str(if name.contains('\n') { "" } else { name });
        request.push('\n');
    }
    let writer = tokio::spawn(async move { stdin.write_all(request.as_bytes()).await });
    let output = child.wait_with_output().await?;
    writer.await??;
    if !output.status.success() {
        bail!("git cat-file failed");
    }
    split_blobs(&output.stdout, names.len())
}

fn split_blobs(mut rest: &[u8], count: usize) -> Result<Vec<Option<String>>> {
    let mut blobs = Vec::with_capacity(count);
    for _ in 0..count {
        let end = rest
            .iter()
            .position(|byte| *byte == b'\n')
            .context("git cat-file ended early")?;
        let header = String::from_utf8_lossy(&rest[..end]).into_owned();
        rest = &rest[end + 1..];
        if header.ends_with(" missing") {
            blobs.push(None);
            continue;
        }
        let size: usize = header
            .rsplit(' ')
            .next()
            .and_then(|size| size.parse().ok())
            .context("unexpected git cat-file header")?;
        let body = rest.get(..size).context("git cat-file ended early")?;
        blobs.push(String::from_utf8(body.to_vec()).ok());
        rest = rest.get(size + 1..).unwrap_or_default();
    }
    Ok(blobs)
}
