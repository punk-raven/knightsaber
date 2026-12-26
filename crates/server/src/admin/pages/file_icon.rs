//! The icon for the type of a file. The pictures are from Material Icon Theme and lie unchanged in
//! `assets/file-icons`, next to their license.

use knightsaber_ui::assets::Asset;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

pub(in crate::admin) struct FileIcon {
    image: Asset,
    /// Takes the place of the other one on a light page, where that is hard to see.
    light: Option<Asset>,
    /// Hard to see on a light page, and the set has no other one. The stylesheet darkens it.
    is_pale: bool,
}

impl FileIcon {
    fn assets(&'static self) -> impl Iterator<Item = &'static Asset> {
        [&self.image].into_iter().chain(&self.light)
    }
}

macro_rules! picture {
    ($file:literal) => {
        Asset::new(
            concat!("/assets/file-icons/", $file, ".svg"),
            "image/svg+xml",
            include_bytes!(concat!("../../../assets/file-icons/", $file, ".svg")),
        )
    };
}

macro_rules! icon {
    ($file:literal) => {
        icon!($file, None, false)
    };
    ($file:literal pale) => {
        icon!($file, None, true)
    };
    ($file:literal on light $light:literal) => {
        icon!($file, Some(picture!($light)), false)
    };
    ($file:literal, $light:expr, $is_pale:literal) => {
        FileIcon {
            image: picture!($file),
            light: $light,
            is_pale: $is_pale,
        }
    };
}

macro_rules! icons {
    ($($name:ident: $file:literal $($more:ident)* $($light:literal)?;)+) => {
        $(static $name: FileIcon = icon!($file $($more)* $($light)?);)+
        static ALL: &[&FileIcon] = &[$(&$name),+];
    };
}

icons! {
    ASTRO: "astro";
    AUDIO: "audio";
    C: "c";
    C_HEADER: "h";
    CHANGELOG: "changelog";
    CMAKE: "cmake";
    CONSOLE: "console";
    CPP: "cpp";
    CSHARP: "csharp";
    CSS: "css";
    DART: "dart";
    DATABASE: "database" pale;
    DIFF: "diff";
    DOCKER: "docker";
    DOCUMENT: "document";
    ELIXIR: "elixir";
    ESLINT: "eslint";
    FILE: "file";
    FONT: "font";
    GIT: "git";
    GITHUB_WORKFLOW: "github-actions-workflow";
    GITLAB: "gitlab";
    GO: "go";
    GO_MOD: "go-mod";
    GRADLE: "gradle";
    GRAPHQL: "graphql";
    HTML: "html";
    IMAGE: "image";
    JAVA: "java";
    JAVASCRIPT: "javascript" pale;
    JSON: "json" pale;
    JUPYTER: "jupyter";
    KEY: "key";
    KOTLIN: "kotlin";
    LESS: "less";
    LICENSE: "license";
    LOCK: "lock" pale;
    LUA: "lua";
    MAKEFILE: "makefile";
    MARKDOWN: "markdown";
    MAVEN: "maven";
    NGINX: "nginx";
    NODEJS: "nodejs";
    NPM: "npm";
    PDF: "pdf";
    PHP: "php";
    POWERSHELL: "powershell";
    PRETTIER: "prettier";
    PRISMA: "prisma";
    PROTO: "proto";
    PYTHON: "python";
    REACT: "react";
    REACT_TS: "react_ts";
    README: "readme";
    RUBY: "ruby";
    RUST: "rust";
    SASS: "sass";
    SCALA: "scala";
    SETTINGS: "settings";
    SVELTE: "svelte";
    SVG: "svg" pale;
    SWIFT: "swift";
    TABLE: "table";
    TAILWIND: "tailwindcss";
    TERRAFORM: "terraform";
    TEST_JS: "test-js" pale;
    TEST_JSX: "test-jsx";
    TEST_TS: "test-ts";
    TOML: "toml" on light "toml_light";
    TSCONFIG: "tsconfig";
    TUNE: "tune" pale;
    TYPESCRIPT: "typescript";
    TYPESCRIPT_TYPES: "typescript-def";
    VIDEO: "video";
    VITE: "vite";
    VUE: "vue";
    XML: "xml";
    YAML: "yaml";
    ZIP: "zip";
}

/// Everything that the server has to answer for these icons.
pub(in crate::admin) fn assets() -> impl Iterator<Item = &'static Asset> {
    ALL.iter().flat_map(|icon| icon.assets())
}

/// A known name wins over the ending, and the longest known ending wins.
pub(super) fn icon_of(path: &str) -> &'static FileIcon {
    let path = path.to_ascii_lowercase();
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", &path));
    let endings = name.match_indices('.').map(|(dot, _)| &name[dot + 1..]);
    by_name(folder, name)
        .or_else(|| endings.into_iter().find_map(by_ending))
        .unwrap_or(&FILE)
}

fn by_name(folder: &str, name: &str) -> Option<&'static FileIcon> {
    // Without an ending, or with any.
    let stem = name.split_once('.').map_or(name, |(stem, _)| stem);
    Some(match stem {
        "dockerfile" | "containerfile" => &DOCKER,
        "readme" => &README,
        "license" | "licence" | "copying" => &LICENSE,
        "changelog" | "changes" => &CHANGELOG,
        "makefile" | "gnumakefile" => &MAKEFILE,
        _ => match name {
            ".dockerignore"
            | "docker-compose.yml"
            | "docker-compose.yaml"
            | "compose.yml"
            | "compose.yaml" => &DOCKER,
            "package.json" | ".nvmrc" | ".node-version" => &NODEJS,
            ".npmrc" | ".npmignore" => &NPM,
            "package-lock.json"
            | "npm-shrinkwrap.json"
            | "pnpm-lock.yaml"
            | "bun.lockb"
            | "go.sum"
            | "gradle.lockfile"
            | "packages.lock.json" => &LOCK,
            "cargo.toml" => &RUST,
            "go.mod" | "go.work" => &GO_MOD,
            ".gitignore" | ".gitattributes" | ".gitmodules" | ".gitkeep" => &GIT,
            ".gitlab-ci.yml" => &GITLAB,
            "codeowners" | ".editorconfig" | ".pylintrc" | "requirements.txt" | "pipfile" => {
                &SETTINGS
            }
            ".env" => &TUNE,
            "tsconfig.json" | "jsconfig.json" => &TSCONFIG,
            "cmakelists.txt" => &CMAKE,
            "gemfile" | "rakefile" => &RUBY,
            "pom.xml" => &MAVEN,
            "nginx.conf" => &NGINX,
            _ if name.starts_with(".env.") => &TUNE,
            _ if name.starts_with("license-") => &LICENSE,
            _ if name.starts_with("vite.config.") || name.starts_with("vitest.config.") => &VITE,
            _ if name.starts_with("tailwind.config.") => &TAILWIND,
            _ if name.starts_with(".eslint") || name.starts_with("eslint.config.") => &ESLINT,
            _ if name.starts_with(".prettier") || name.starts_with("prettier.config.") => &PRETTIER,
            _ if name.starts_with("tsconfig.") && name.ends_with(".json") => &TSCONFIG,
            _ if folder.ends_with(".github/workflows") => &GITHUB_WORKFLOW,
            _ => return None,
        },
    })
}

fn by_ending(ending: &str) -> Option<&'static FileIcon> {
    Some(match ending {
        "astro" => &ASTRO,
        "mp3" | "wav" | "ogg" | "flac" | "m4a" => &AUDIO,
        "c" => &C,
        "h" => &C_HEADER,
        "cmake" => &CMAKE,
        "sh" | "bash" | "zsh" | "fish" | "bat" | "cmd" => &CONSOLE,
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => &CPP,
        "cs" => &CSHARP,
        "css" => &CSS,
        "dart" => &DART,
        "sql" | "db" | "sqlite" | "sqlite3" => &DATABASE,
        "diff" | "patch" => &DIFF,
        "dockerfile" => &DOCKER,
        "txt" | "log" | "adoc" | "doc" | "docx" | "rtf" => &DOCUMENT,
        "ex" | "exs" | "eex" | "heex" => &ELIXIR,
        "woff" | "woff2" | "ttf" | "otf" | "eot" => &FONT,
        "go" => &GO,
        "gradle" | "gradle.kts" => &GRADLE,
        "graphql" | "gql" => &GRAPHQL,
        "html" | "htm" | "xhtml" => &HTML,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "ico" | "bmp" | "tiff" => &IMAGE,
        "java" | "jar" => &JAVA,
        "js" | "mjs" | "cjs" => &JAVASCRIPT,
        "json" | "jsonc" | "json5" | "jsonl" => &JSON,
        "ipynb" => &JUPYTER,
        "pem" | "key" | "crt" | "cer" | "pub" => &KEY,
        "kt" | "kts" => &KOTLIN,
        "less" => &LESS,
        "lock" | "lock.hcl" => &LOCK,
        "lua" => &LUA,
        "mk" => &MAKEFILE,
        "md" | "mdx" | "markdown" | "rst" => &MARKDOWN,
        "pdf" => &PDF,
        "php" => &PHP,
        "ps1" | "psm1" => &POWERSHELL,
        "prisma" => &PRISMA,
        "proto" => &PROTO,
        "py" | "pyi" | "pyw" => &PYTHON,
        "jsx" => &REACT,
        "tsx" => &REACT_TS,
        "rb" | "erb" | "gemspec" => &RUBY,
        "rs" => &RUST,
        "scss" | "sass" => &SASS,
        "scala" | "sbt" => &SCALA,
        "ini" | "cfg" | "conf" | "config" | "properties" => &SETTINGS,
        "svelte" => &SVELTE,
        "svg" => &SVG,
        "swift" => &SWIFT,
        "csv" | "tsv" | "xls" | "xlsx" => &TABLE,
        "tf" | "tfvars" | "hcl" => &TERRAFORM,
        "test.js" | "spec.js" | "test.mjs" | "spec.mjs" => &TEST_JS,
        "test.jsx" | "spec.jsx" | "test.tsx" | "spec.tsx" => &TEST_JSX,
        "test.ts" | "spec.ts" => &TEST_TS,
        "toml" => &TOML,
        "env" => &TUNE,
        "ts" | "mts" | "cts" => &TYPESCRIPT,
        "d.ts" | "d.mts" | "d.cts" => &TYPESCRIPT_TYPES,
        "mp4" | "webm" | "mov" | "avi" => &VIDEO,
        "vue" => &VUE,
        "xml" | "xsd" | "xsl" | "plist" => &XML,
        "yaml" | "yml" => &YAML,
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "7z" | "rar" => &ZIP,
        _ => return None,
    })
}

/// The browser only fetches the one of two pictures that the stylesheet shows.
impl<L: DataLoader> WebRenderSync<L> for &'static FileIcon {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let class = match (&self.light, self.is_pale) {
            (Some(_), _) => "rv-icon on-dark",
            (None, true) => "rv-icon is-pale",
            (None, false) => "rv-icon",
        };
        html_sync! {
            <img class={class} src={self.image.url()} width="16" height="16" alt="" loading="lazy" />
            {self.light.as_ref().map(|light| html_sync! {
                <img class="rv-icon on-light" src={light.url()} width="16" height="16" alt="" loading="lazy" />
            })}
        }
        .render(cx)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn names_win_over_endings_and_long_endings_over_short_ones() {
        for (path, icon) in [
            ("shop/invoices.py", "python"),
            ("SHOP/INVOICES.PY", "python"),
            ("web/total.ts", "typescript"),
            ("web/total.d.ts", "typescript-def"),
            ("web/total.test.ts", "test-ts"),
            ("web/List.spec.tsx", "test-jsx"),
            ("web/List.tsx", "react_ts"),
            ("web/list.test.fixture.json", "json"),
            ("Dockerfile", "docker"),
            ("deploy/Dockerfile.arm", "docker"),
            ("deploy/web.Dockerfile", "docker"),
            ("package.json", "nodejs"),
            ("other/package.json/data.json", "json"),
            ("package-lock.json", "lock"),
            ("Cargo.toml", "rust"),
            ("Cargo.lock", "lock"),
            ("clippy.toml", "toml"),
            ("go.mod", "go-mod"),
            ("README", "readme"),
            ("docs/readme.md", "readme"),
            ("LICENSE-MIT", "license"),
            (".env", "tune"),
            (".env.example", "tune"),
            (".gitignore", "git"),
            (".github/workflows/ci.yml", "github-actions-workflow"),
            ("ci.yml", "yaml"),
            ("build.gradle.kts", "gradle"),
            ("notes.unknown", "file"),
            ("no-ending", "file"),
            ("ends.with.", "file"),
            ("", "file"),
            ("shop/", "file"),
            ("..", "file"),
            ("caf\u{e9}.\u{202e}yp", "file"),
        ] {
            let expected = format!("/assets/file-icons/{icon}.svg");
            assert_eq!(icon_of(path).image.path(), expected, "{path}");
        }
    }

    #[test]
    fn every_picture_of_the_folder_is_served_once() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/file-icons");
        let files = std::fs::read_dir(folder).unwrap();
        let files = files.map(|file| file.unwrap().file_name().into_string().unwrap());
        let files: HashSet<_> = files
            .filter(|name| name.ends_with(".svg"))
            .map(|name| format!("/assets/file-icons/{name}"))
            .collect();
        let served: Vec<_> = assets().map(|asset| asset.path().to_owned()).collect();
        assert_eq!(served.len(), files.len());
        assert_eq!(served.into_iter().collect::<HashSet<_>>(), files);
    }

    #[test]
    fn the_pictures_hold_no_scripts_and_load_nothing() {
        for asset in assets() {
            let svg = std::str::from_utf8(asset.bytes()).unwrap();
            let svg = svg.replace("http://www.w3.org/", "");
            for bad in ["<script", "http", "data:", "<style", "<foreignObject"] {
                assert!(!svg.contains(bad), "{bad} in {}", asset.path());
            }
        }
    }
}
