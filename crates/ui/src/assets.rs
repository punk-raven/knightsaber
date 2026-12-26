//! The styles, scripts and fonts that every page loads.

use std::sync::OnceLock;

use sha2::{Digest, Sha256};

/// A file that is part of the program.
#[derive(Debug)]
pub struct Asset {
    path: &'static str,
    content_type: &'static str,
    bytes: &'static [u8],
    url: OnceLock<String>,
}

impl Asset {
    #[must_use]
    pub const fn new(path: &'static str, content_type: &'static str, bytes: &'static [u8]) -> Self {
        Self {
            path,
            content_type,
            bytes,
            url: OnceLock::new(),
        }
    }

    /// Where the server has it.
    #[must_use]
    pub const fn path(&self) -> &'static str {
        self.path
    }

    #[must_use]
    pub const fn content_type(&self) -> &'static str {
        self.content_type
    }

    #[must_use]
    pub const fn bytes(&self) -> &'static [u8] {
        self.bytes
    }

    /// The address for a page. It changes with the content, so a browser may keep the file for
    /// good and still never mixes two releases.
    #[must_use]
    pub fn url(&self) -> &str {
        self.url.get_or_init(|| {
            let hash = hex::encode(Sha256::digest(self.bytes));
            format!("{}?v={}", self.path, &hash[..12])
        })
    }
}

pub(crate) static PROA_CSS: Asset = Asset::new(
    "/assets/proa-free.css",
    "text/css",
    include_bytes!("../assets/proa-free.css"),
);
pub(crate) static LOOK_CSS: Asset = Asset::new(
    "/assets/cyberpunk.css",
    "text/css",
    include_bytes!("../assets/cyberpunk.css"),
);
pub(crate) static PROA_JS: Asset = Asset::new(
    "/assets/proa-free.js",
    "text/javascript",
    include_bytes!("../assets/proa-free.js"),
);
pub(crate) static PARTS_JS: Asset = Asset::new(
    "/assets/parts.js",
    "text/javascript",
    include_bytes!("../assets/parts.js"),
);
pub(crate) static THEME_JS: Asset = Asset::new(
    "/assets/theme.js",
    "text/javascript",
    include_bytes!("../assets/theme.js"),
);
/// The stylesheet names the fonts by their plain path, so another font needs another file name.
pub(crate) static INTER: Asset = Asset::new(
    "/assets/fonts/inter-latin.woff2",
    "font/woff2",
    include_bytes!("../assets/fonts/inter-latin.woff2"),
);
pub(crate) static CHAKRA_PETCH: Asset = Asset::new(
    "/assets/fonts/chakra-petch-latin-600.woff2",
    "font/woff2",
    include_bytes!("../assets/fonts/chakra-petch-latin-600.woff2"),
);

/// Everything that the server has to answer for [`crate::layouts::Document`].
pub static ALL: [&Asset; 7] = [
    &PROA_CSS,
    &LOOK_CSS,
    &PROA_JS,
    &PARTS_JS,
    &THEME_JS,
    &INTER,
    &CHAKRA_PETCH,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_follows_the_content() {
        static ONE: Asset = Asset::new("/a.css", "text/css", b"one");
        static TWO: Asset = Asset::new("/a.css", "text/css", b"two");
        assert_ne!(ONE.url(), TWO.url());
        assert!(ONE.url().starts_with("/a.css?v="));
    }

    #[test]
    fn the_stylesheet_names_the_fonts_that_are_served() {
        let look = std::str::from_utf8(LOOK_CSS.bytes()).unwrap();
        for font in [&INTER, &CHAKRA_PETCH] {
            let name = font.path().strip_prefix("/assets/").unwrap();
            assert!(look.contains(&format!("url('{name}')")), "{name}");
        }
    }

    #[test]
    fn every_color_is_a_token_with_a_light_and_a_dark_side() {
        let look = std::str::from_utf8(LOOK_CSS.bytes()).unwrap();
        let (_, rules) = look.split_once("/* 2. Base").unwrap();
        let fixed: Vec<_> = rules
            .lines()
            .filter(|line| !line.contains("url("))
            .filter(|line| line.contains(": ") && (line.contains(" #") || line.contains("rgb(")))
            .collect();
        assert!(fixed.is_empty(), "{fixed:#?}");
    }
}
