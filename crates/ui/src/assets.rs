//! The styles, scripts, fonts and icons that every page loads.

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
pub(crate) static FAVICON: Asset = Asset::new(
    "/assets/brand/favicon.ico",
    "image/x-icon",
    include_bytes!("../assets/brand/favicon.ico"),
);
pub(crate) static FAVICON_16: Asset = Asset::new(
    "/assets/brand/favicon-16x16.png",
    "image/png",
    include_bytes!("../assets/brand/favicon-16x16.png"),
);
pub(crate) static FAVICON_32: Asset = Asset::new(
    "/assets/brand/favicon-32x32.png",
    "image/png",
    include_bytes!("../assets/brand/favicon-32x32.png"),
);
pub(crate) static TOUCH_ICON: Asset = Asset::new(
    "/assets/brand/apple-touch-icon.png",
    "image/png",
    include_bytes!("../assets/brand/apple-touch-icon.png"),
);
pub(crate) static ICON_192: Asset = Asset::new(
    "/assets/brand/icon-192x192.png",
    "image/png",
    include_bytes!("../assets/brand/icon-192x192.png"),
);
/// The logo in the size that GitHub wants for the picture of an App.
pub static ICON_512: Asset = Asset::new(
    "/assets/brand/icon-512x512.png",
    "image/png",
    include_bytes!("../assets/brand/icon-512x512.png"),
);
pub(crate) static WEB_MANIFEST: Asset = Asset::new(
    "/assets/brand/site.webmanifest",
    "application/manifest+json",
    include_bytes!("../assets/brand/site.webmanifest"),
);

/// Everything that the server has to answer for [`crate::layouts::Document`].
pub static ALL: [&Asset; 14] = [
    &PROA_CSS,
    &LOOK_CSS,
    &PROA_JS,
    &PARTS_JS,
    &THEME_JS,
    &INTER,
    &CHAKRA_PETCH,
    &FAVICON,
    &FAVICON_16,
    &FAVICON_32,
    &TOUCH_ICON,
    &ICON_192,
    &ICON_512,
    &WEB_MANIFEST,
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

    /// The share of light that WCAG gives a color like `#0a7040`.
    fn luminance(color: &str) -> f64 {
        let channel = |at: usize| {
            let value = u8::from_str_radix(&color[at..at + 2], 16).unwrap();
            let value = f64::from(value) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5)
    }

    #[test]
    fn quiet_text_can_be_read_in_light_and_in_dark() {
        let look = std::str::from_utf8(LOOK_CSS.bytes()).unwrap();
        let sides = |token: &str| -> Vec<f64> {
            let (_, rest) = look.split_once(&format!("{token}: light-dark(")).unwrap();
            let sides = rest.split(')').next().unwrap().split(", ");
            sides.map(luminance).collect()
        };
        for ink in ["--ink-2", "--ink-3", "--ink-faint", "--ink-comment"] {
            for face in ["--void", "--panel", "--surface", "--control", "--diff-none"] {
                for (ink_side, face_side) in sides(ink).into_iter().zip(sides(face)) {
                    let (low, high) = (ink_side.min(face_side), ink_side.max(face_side));
                    let contrast = (high + 0.05) / (low + 0.05);
                    assert!(contrast >= 4.5, "{ink} on {face}: {contrast:.2}");
                }
            }
        }
    }
}
