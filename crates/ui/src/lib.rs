//! The look of the panel: Proa's components, our own parts next to them, the frame around every
//! page, and the files that a browser loads for them.

pub mod assets;
/// Proa's components, exactly as `proa ui add` wrote them: our lints and rustfmt leave them alone.
/// Without those that need RSJS, because they only link in a build by Proa's own tool. Their
/// replacements are in [`parts`].
#[cfg_attr(rustfmt, rustfmt::skip)]
#[allow(ambiguous_glob_reexports, clippy::all)]
pub mod components;
pub mod icons;
pub mod layouts;
pub mod markdown;
pub mod parts;
