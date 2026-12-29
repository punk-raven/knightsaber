//! The look of the panel: Proa's components, our own parts next to them, the frame around every
//! page, and the files that a browser loads for them.

pub mod assets;
/// The components of Proa that the panel uses, without the parts that it does not use. Our lints and
/// rustfmt leave them alone. Those that need RSJS only link in a build by Proa's own tool. Their
/// replacements are in [`parts`].
#[cfg_attr(rustfmt, rustfmt::skip)]
#[allow(ambiguous_glob_reexports, clippy::all)]
pub mod components;
pub mod icons;
pub mod layouts;
pub mod markdown;
pub mod parts;
