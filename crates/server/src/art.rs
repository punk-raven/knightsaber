//! The pictures in comments and in the panel. Anyone may load them, because GitHub has to.

use axum::Router;
use axum::http::StatusCode;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS,
};
use axum::routing::{any, get};
use knightsaber_core::finding::{Category, Severity};

use crate::admin::LASTING;

/// Browsers and GitHub keep a picture for good, so a changed picture needs a new version here.
macro_rules! folder {
    () => {
        "/art/v1/"
    };
}

/// The width and height at which icons are shown, in pixels. The score is as large as its file.
pub(crate) const ICON_SIZE: u32 = 16;

macro_rules! pictures {
    ($($picture:ident = $name:literal,)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum Picture {
            $($picture,)+
        }

        impl Picture {
            const ALL: &[Self] = &[$(Self::$picture,)+];

            /// Where this server has the picture.
            pub const fn path(self) -> &'static str {
                match self {
                    $(Self::$picture => concat!(folder!(), $name, ".svg"),)+
                }
            }

            const fn svg(self) -> &'static [u8] {
                match self {
                    $(Self::$picture => include_bytes!(concat!("../assets/art/", $name, ".svg")),)+
                }
            }
        }
    };
}

pictures! {
    MustFix = "must-fix",
    ShouldFix = "should-fix",
    Suggestion = "suggestion",
    FunctionalCorrectness = "functional-correctness",
    Security = "security",
    AccessAndPrivacy = "access-and-privacy",
    DataIntegrity = "data-integrity",
    Concurrency = "concurrency",
    Reliability = "reliability",
    Performance = "performance",
    Architecture = "architecture",
    ApiContract = "api-contract",
    Maintainability = "maintainability",
    Tests = "tests",
    Documentation = "documentation",
    Score1 = "score-1",
    Score2 = "score-2",
    Score3 = "score-3",
    Score4 = "score-4",
    Score5 = "score-5",
    Matches = "matches",
    NotChecked = "not-checked",
    Regression = "regression",
    ProofMatches = "proof-matches",
    ProofFailed = "proof-failed",
    ProofRegression = "proof-regression",
    ProofNotChecked = "proof-not-checked",
    AnswerExplained = "answer-explained",
    AnswerWrong = "answer-wrong",
    AnswerStill = "answer-still",
    AnswerUnchanged = "answer-unchanged",
    AnswerFixed = "answer-fixed",
    AnswerAside = "answer-aside",
}

/// A picture with the severity and the category of a finding, which begins its comment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FindingLine {
    pub path: &'static str,
    svg: &'static [u8],
}

macro_rules! finding_lines {
    ($($category:ident = $name:literal,)+) => {
        impl FindingLine {
            const ALL: &[Self] = &[
                $(finding_line!("must-fix", $name),
                finding_line!("should-fix", $name),
                finding_line!("suggestion", $name),)+
            ];

            pub const fn new(severity: Severity, category: Category) -> Self {
                match (severity, category) {
                    $((Severity::MustFix, Category::$category) => finding_line!("must-fix", $name),
                    (Severity::ShouldFix, Category::$category) => {
                        finding_line!("should-fix", $name)
                    }
                    (Severity::Suggestion, Category::$category) => {
                        finding_line!("suggestion", $name)
                    })+
                }
            }
        }
    };
}

macro_rules! finding_line {
    ($severity:literal, $category:literal) => {
        Self {
            path: concat!(folder!(), "finding-", $severity, "-", $category, ".svg"),
            svg: include_bytes!(concat!(
                "../assets/art/finding-",
                $severity,
                "-",
                $category,
                ".svg"
            )),
        }
    };
}

finding_lines! {
    FunctionalCorrectness = "functional-correctness",
    Security = "security",
    AccessAndPrivacy = "access-and-privacy",
    DataIntegrity = "data-integrity",
    Concurrency = "concurrency",
    Reliability = "reliability",
    Performance = "performance",
    Architecture = "architecture",
    ApiContract = "api-contract",
    Maintainability = "maintainability",
    Tests = "tests",
    Documentation = "documentation",
}

impl From<Severity> for Picture {
    fn from(severity: Severity) -> Self {
        match severity {
            Severity::MustFix => Self::MustFix,
            Severity::ShouldFix => Self::ShouldFix,
            Severity::Suggestion => Self::Suggestion,
        }
    }
}

impl From<Category> for Picture {
    fn from(category: Category) -> Self {
        match category {
            Category::FunctionalCorrectness => Self::FunctionalCorrectness,
            Category::Security => Self::Security,
            Category::AccessAndPrivacy => Self::AccessAndPrivacy,
            Category::DataIntegrity => Self::DataIntegrity,
            Category::Concurrency => Self::Concurrency,
            Category::Reliability => Self::Reliability,
            Category::Performance => Self::Performance,
            Category::Architecture => Self::Architecture,
            Category::ApiContract => Self::ApiContract,
            Category::Maintainability => Self::Maintainability,
            Category::Tests => Self::Tests,
            Category::Documentation => Self::Documentation,
        }
    }
}

/// Has one route for each picture, so nothing that a visitor sends is ever looked up.
pub(crate) fn router() -> Router {
    // Otherwise the panel would answer and ask for the password.
    let unknown = Router::new().route("/art/{*path}", any(StatusCode::NOT_FOUND));
    let pictures = Picture::ALL.iter();
    let pictures = pictures.map(|picture| (picture.path(), picture.svg()));
    let lines = FindingLine::ALL.iter().map(|line| (line.path, line.svg));
    pictures.chain(lines).fold(unknown, |router, (path, svg)| {
        let headers = [
            (CONTENT_TYPE, "image/svg+xml"),
            (CACHE_CONTROL, LASTING),
            (X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox"),
        ];
        router.route(path, get(move || async move { (headers, svg) }))
    })
}
