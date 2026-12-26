//! Renders the Markdown of prompts for the preview. The text comes from people, so the result
//! holds no HTML of theirs, no links and no images.

use pulldown_cmark::{Event, HeadingLevel, Parser, Tag, TagEnd, html};

/// HTML that is safe to put into a page.
#[must_use]
pub fn preview(text: &str) -> String {
    let events = Parser::new(text).filter_map(|event| match event {
        Event::Html(raw) | Event::InlineHtml(raw) => Some(Event::Text(raw)),
        // Keeps the text of a link and drops its target, which could be `javascript:`.
        Event::Start(Tag::Link { .. } | Tag::Image { .. })
        | Event::End(TagEnd::Link | TagEnd::Image) => None,
        Event::Start(Tag::HtmlBlock) => Some(Event::Start(Tag::Paragraph)),
        Event::End(TagEnd::HtmlBlock) => Some(Event::End(TagEnd::Paragraph)),
        // The page has its own h1 to h3. The attributes of a heading are the author's.
        Event::Start(Tag::Heading { level, .. }) => Some(Event::Start(Tag::Heading {
            level: below_page_headings(level),
            id: None,
            classes: Vec::new(),
            attrs: Vec::new(),
        })),
        Event::End(TagEnd::Heading(level)) => {
            Some(Event::End(TagEnd::Heading(below_page_headings(level))))
        }
        other => Some(other),
    });
    let mut rendered = String::with_capacity(text.len() * 3 / 2);
    html::push_html(&mut rendered, events);
    rendered
}

const fn below_page_headings(level: HeadingLevel) -> HeadingLevel {
    match level {
        HeadingLevel::H1 => HeadingLevel::H4,
        HeadingLevel::H2 => HeadingLevel::H5,
        _ => HeadingLevel::H6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_what_prompts_use() {
        let shown = preview(
            "# Flag\n\n- **bold** and *italic*\n- `code`\n\n1. one\n\n```sql\nDROP TABLE a;\n```",
        );
        for part in [
            "<h4>Flag</h4>",
            "<strong>bold</strong> and <em>italic</em>",
            "<code>code</code>",
            "<ol>\n<li>one</li>",
            "<pre><code class=\"language-sql\">DROP TABLE a;",
        ] {
            assert!(shown.contains(part), "{part} is missing in {shown}");
        }
    }

    #[test]
    fn hostile_text_stays_text() {
        let hostile = [
            "<script>alert(1)</script>",
            "a <img src=x onerror=alert(1)> b",
            "[click](javascript:alert(1))",
            "![pixel](https://evil.example/x.png)",
            "<https://evil.example>",
            "<style>*{display:none}</style>",
            "```\"><script>alert(1)</script>\nx\n```",
            "`</code><script>alert(1)</script>`",
            "# <svg onload=alert(1)>",
            "- <iframe src=//evil.example>\n\n&lt;script&gt;alert(1)&lt;/script&gt;",
        ];
        for text in hostile {
            let shown = preview(text);
            for tag in ["<script", "<img", "<a ", "<style", "<svg", "<iframe"] {
                assert!(!shown.contains(tag), "{text} became {shown}");
            }
            assert!(!shown.contains("href") && !shown.contains("javascript:"));
        }
    }
}
