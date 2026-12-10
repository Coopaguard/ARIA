//! Markdown, turned into the HTML a tile shows.
//!
//! # Why the core renders it and the tile does not
//!
//! A tile is one static document on an origin with **no network**
//! ([`super::DEFAULT_CSP`]), so a Markdown renderer living inside it would be
//! another megabyte to serve and a second place where the look is decided.
//! Rendering here makes it a pure function of the body: testable, identical for
//! every engine, and it leaves [`super::Tile::body`] holding the **source** the
//! session sent rather than a derivative of it.
//!
//! # What a session may write
//!
//! CommonMark, plus the four extensions a report actually needs — tables,
//! strikethrough, task lists, footnotes — and **raw HTML passes through**. That
//! last one is deliberate: a session mixing a `<table>` into its Markdown is
//! not an attack to parry, and what contains a tile is the separate origin and
//! the policy, never a sanitiser (decision 10). Sanitising here would buy
//! nothing and would silently drop markup a session meant.
//!
//! The one thing that is not CommonMark: a fenced block labelled `mermaid`
//! becomes a **diagram** rather than a listing. See [`diagram`].

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd, html};

/// The info string that turns a fenced block into a diagram.
const MERMAID: &str = "mermaid";

/// The class Mermaid itself looks for, and the one the stylesheet dresses.
pub const DIAGRAM_CLASS: &str = "mermaid";

/// What a session's Markdown becomes.
pub fn to_html(source: &str) -> String {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_FOOTNOTES);

    // The fenced blocks labelled `mermaid` are lifted out of the stream and
    // replaced by one `Event::Html`, because `push_html` would otherwise write
    // them as `<pre><code class="language-mermaid">` — a listing of the
    // diagram's source, which is exactly what the user does not want to read.
    //
    // Deliberately a pass over the events rather than a search in the rendered
    // HTML: here the fence is already a fence, so an indented `graph TD` inside
    // a quoted example stays an example.
    let mut events = Vec::new();
    let mut inside: Option<String> = None;
    for event in Parser::new_ext(source, options) {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(ref info)))
                if info.trim().eq_ignore_ascii_case(MERMAID) =>
            {
                inside = Some(String::new());
            }
            Event::End(TagEnd::CodeBlock) if inside.is_some() => {
                let source = inside.take().unwrap_or_default();
                events.push(Event::Html(diagram(&source).into()));
            }
            Event::Text(text) if inside.is_some() => {
                if let Some(held) = inside.as_mut() {
                    held.push_str(&text);
                }
            }
            // Nothing else occurs inside a code block, but a future extension
            // might; dropping it is the only safe thing to do with a diagram's
            // source, which must reach Mermaid as text.
            _ if inside.is_some() => {}
            other => events.push(other),
        }
    }

    let mut out = String::with_capacity(source.len() + source.len() / 2);
    html::push_html(&mut out, events.into_iter());
    out
}

/// One diagram, as the markup Mermaid looks for.
///
/// Escaped, and that is not about safety — the diagram's source is as trusted
/// as the rest of the tile. It is about `-->`: an arrow in a flowchart is three
/// characters a parser reads as the end of a comment, and `A-->B` left raw
/// renders as a broken fragment rather than an arrow.
pub fn diagram(source: &str) -> String {
    format!(
        "<pre class=\"{DIAGRAM_CLASS}\">{}</pre>",
        super::escape(source.trim_end())
    )
}

/// Whether this HTML holds a diagram, and therefore needs Mermaid loaded.
///
/// Exact for what [`to_html`] and [`diagram`] write, and a heuristic for HTML a
/// session wrote by hand: the word has to sit in a `class` attribute, so a tile
/// that merely talks about mermaids does not pull a megabyte of script. The
/// cost of being wrong is one unloaded script or one wasted load, never a
/// broken tile.
pub fn names_a_diagram(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    lower.match_indices(MERMAID).any(|(at, _)| {
        let from = at.saturating_sub(24);
        lower[from..at].contains("class")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_four_extensions_a_report_needs_are_on() {
        let html = to_html(
            "| Ville | °C |\n|---|---:|\n| Lyon | 12 |\n\n\
             ~~annulé~~\n\n- [x] fait\n- [ ] reste\n",
        );
        assert!(html.contains("<table>"), "{html}");
        assert!(html.contains("<del>"), "{html}");
        assert!(html.contains("type=\"checkbox\""), "{html}");
    }

    /// Alignment comes out as an inline style, which is the one place a
    /// `style=` in a tile is written by us and not by the session. It is why
    /// `super::wrap::dressed` reads the **source** and not this.
    #[test]
    fn a_right_aligned_column_keeps_its_alignment() {
        let html = to_html("| a | b |\n|---|---:|\n| 1 | 2 |\n");
        assert!(html.contains("text-align: right"), "{html}");
    }

    #[test]
    fn raw_html_passes_through() {
        let html = to_html("Avant\n\n<p class=\"big\">12°</p>\n\nAprès");
        assert!(html.contains("<p class=\"big\">12°</p>"), "{html}");
    }

    #[test]
    fn a_mermaid_fence_becomes_a_diagram_and_another_fence_stays_a_listing() {
        let html = to_html(
            "# Trajet\n\n```mermaid\nflowchart LR\n  A-->B\n```\n\n```rust\nfn main() {}\n```\n",
        );
        assert!(
            html.contains("<pre class=\"mermaid\">flowchart LR"),
            "{html}"
        );
        // The arrow survives as an arrow, not as the end of something.
        assert!(html.contains("A--&gt;B"), "{html}");
        assert!(!html.contains("language-mermaid"), "{html}");
        assert!(
            html.contains("language-rust"),
            "une autre clôture reste un listing : {html}"
        );
        assert!(names_a_diagram(&html));
    }

    /// The upper case spelling of the info string is the same fence. A model
    /// writes ` ```Mermaid ` often enough.
    #[test]
    fn the_info_string_is_read_without_regard_to_case() {
        assert!(to_html("```Mermaid\ngraph TD\n```\n").contains("class=\"mermaid\""));
    }

    #[test]
    fn a_tile_that_merely_says_the_word_does_not_load_the_renderer() {
        assert!(!names_a_diagram(
            "<p>La petite sirène, mermaid en anglais.</p>"
        ));
        assert!(names_a_diagram("<pre class='mermaid'>graph TD</pre>"));
        assert!(names_a_diagram(
            "<div class=\"card mermaid\">graph TD</div>"
        ));
    }
}
