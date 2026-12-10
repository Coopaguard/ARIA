//! The page actually served: what the session sent, made into a document.
//!
//! # What changed on 2026-12-10, and why
//!
//! Until then a tile was a **fragment** of styleless HTML and nothing else: a
//! `<!doctype>`, an `<html>`, a `<style>` or a `style=` were refused by
//! `crate::mcp::overrides_the_design`, and the tool's description spent most of
//! its length announcing seven class names. The look was consistent and the
//! tile was **closed** — a session could not show a page it had written, a
//! graph, or the Markdown it already had in hand.
//!
//! So the refusal is gone and the cascade does the work instead. Three things
//! hold the design together now, and none of them says no:
//!
//! - **ARIA's sheet is laid in a `@layer`.** Unlayered author styles beat
//!   layered ones *property by property*, so a tile that writes `color: red`
//!   gets red text and keeps everything else — no `!important` war, nothing to
//!   override, and nothing for us to guess.
//! - **A tile that dresses itself gets the palette only** ([`dressed`]): the
//!   variables and the reading font, never the opinionated sheet. The opposite
//!   — a flex body and amber headings under someone else's layout — is the one
//!   combination that looks broken.
//! - **A whole document is served as it is**, with two injections and no
//!   reshaping: our stylesheet, and the script that tells the window the tile
//!   arrived and how tall it is.
//!
//! What contains a tile has not changed and must not: the separate origin
//! (decision 10), [`super::DEFAULT_CSP`], `frame-ancestors`, and the closed
//! `tools/call` filter. None of them ever depended on the markup being tame.

use std::borrow::Cow;

use super::{ARRIVED, Format, escape, markdown};

/// The palette, read from the one place it is defined.
///
/// `ui/src/styles/tokens.css` is the window's own `:root`, imported verbatim
/// from the mock-up. Reading it at compile time is what stops a tile from
/// slowly becoming a second theme.
const TOKENS: &str = include_str!("../../../../ui/src/styles/tokens.css");

/// The floor: a reset, the reading font, and what a diagram needs. Every tile
/// gets this one, whatever it writes.
const BASE_CSS: &str = include_str!("../../../../ui/src/styles/tile-base.css");

/// ARIA's own look for a tile's contents, laid only over a tile that wrote no
/// style of its own.
///
/// It lives under `ui/` although the window never loads it, because the rule in
/// this repository is that the design is edited there.
const TILE_CSS: &str = include_str!("../../../../ui/src/styles/tile.css");

/// Mermaid: the renderer, and the configuration that makes a diagram look like
/// the rest of the window.
///
/// # Three things worth knowing before touching this
///
/// - **It is injected only when a diagram is on the page** — the build is a
///   few megabytes, and an ordinary tile must not pay for it.
/// - **The theme is read from the document**, with `getComputedStyle`, so the
///   palette stays defined in `ui/src/styles/tokens.css` alone. A colour
///   written here would be a second theme that drifts.
/// - **The source is hidden while it renders**, by a class on `<html>` that the
///   script itself adds and removes. A bare `visibility: hidden` in the sheet
///   would hide the diagram for good on the day the script fails to load,
///   which is the one failure mode that must stay legible.
///
/// `securityLevel: 'strict'` is Mermaid's own: no HTML in labels, no click
/// handlers from the diagram's text. The containment that matters is still the
/// origin and the policy.
const MERMAID_BOOT: &str = "<style>html.mermaid-wait pre.mermaid:not([data-processed])\
{visibility:hidden}</style>\n\
<script src=\"/lib/mermaid.min.js\"></script>\n\
<script>(function(){try{if(typeof mermaid===\"undefined\")return;\
var h=document.documentElement,s=getComputedStyle(h),\
v=function(n,d){var x=s.getPropertyValue(n).trim();return x||d},\
amber=v(\"--amber\",\"#ffb347\"),text=v(\"--text\",\"#cfeaff\"),dim=v(\"--dim\",\"#6b98b6\");\
h.classList.add(\"mermaid-wait\");\
mermaid.initialize({startOnLoad:false,securityLevel:\"strict\",theme:\"base\",\
fontFamily:v(\"--font-read\",\"system-ui\"),themeVariables:{darkMode:true,\
background:\"transparent\",primaryColor:\"rgba(255,179,71,0.10)\",primaryBorderColor:amber,\
primaryTextColor:text,secondaryColor:\"rgba(64,220,255,0.10)\",\
secondaryBorderColor:v(\"--cyan\",\"#40dcff\"),tertiaryColor:\"transparent\",\
tertiaryBorderColor:dim,lineColor:amber,textColor:text,titleColor:amber,\
nodeBorder:amber,mainBkg:\"rgba(255,179,71,0.08)\",clusterBkg:\"transparent\",\
clusterBorder:dim,edgeLabelBackground:\"#0a1018\",fontSize:\"14px\"}});\
var done=function(){h.classList.remove(\"mermaid-wait\")};\
Promise.resolve(mermaid.run({querySelector:\"pre.mermaid\",suppressErrors:true}))\
.then(done,done)}catch(e){}})()</script>";

/// What the sandbox serves for one tile.
///
/// `title` lands in `<title>` and is the one caller-supplied string outside the
/// body, so it is escaped. The body is **not** escaped: it is HTML on purpose.
pub fn page(title: &str, body: &str, format: Format) -> String {
    let content: Cow<'_, str> = match format {
        Format::Html => Cow::Borrowed(body),
        Format::Markdown => Cow::Owned(markdown::to_html(body)),
        Format::Mermaid => Cow::Owned(markdown::diagram(body)),
    };

    // Read from the **source** and not from the rendered HTML. Seen on screen
    // the day this shipped: Markdown emits `style="text-align: right"` for a
    // right-aligned column, so one `|---:|` in a table made the whole tile
    // look like a tile that had dressed itself — no amber headings, no
    // dressed table, for a style the session never wrote. What decides is
    // what the session wrote, here as everywhere; raw HTML carrying a
    // `<style>` inside Markdown is in the source too, so it still counts.
    let sheet = sheet(dressed(body));
    let mermaid = if markdown::names_a_diagram(&content) && super::assets().is_some() {
        MERMAID_BOOT
    } else {
        ""
    };

    if is_a_document(&content) {
        // Served as it is. The two injections are placed by looking for a tag,
        // not by parsing: a cooperating model's document is what this handles,
        // and the fallbacks below are what happens when it is not — the
        // stylesheet and the script end up at the end of the document, where
        // both still work.
        let mut page = into_head(content.into_owned(), &sheet);
        page = before_body_end(page, &format!("\n{mermaid}\n{ARRIVED}\n"));
        page
    } else {
        format!(
            "<!doctype html>\n<html lang=\"{}\"><head><meta charset=\"utf-8\">\n\
             <title>{}</title>\n{sheet}\n</head><body>\n{content}\n{mermaid}\n{ARRIVED}\n\
             </body></html>",
            crate::lang::current().tag(),
            escape(title),
        )
    }
}

/// ARIA's stylesheet, in the layer that lets the tile's own win.
fn sheet(dressed: bool) -> String {
    let mut sheet = String::with_capacity(TOKENS.len() + BASE_CSS.len() + TILE_CSS.len() + 64);
    sheet.push_str("<style>\n@layer aria {\n");
    sheet.push_str(TOKENS);
    sheet.push('\n');
    sheet.push_str(BASE_CSS);
    if !dressed {
        sheet.push('\n');
        sheet.push_str(TILE_CSS);
    }
    sheet.push_str("\n}\n</style>");
    sheet
}

/// Whether the tile brought styling of its own.
///
/// # What this decides, and what it used to
///
/// This is `crate::mcp::overrides_the_design` with its sense reversed. It was a
/// refusal until 2026-12-10 — a `<style>` or a `style=` meant the tile did not
/// get shown at all — and it is now a choice between two layers: a tile that
/// dresses itself gets the palette and the reading font, and keeps its own
/// layout.
///
/// Matched on the lowercased text rather than parsed, same as before, and the
/// limit is worth writing down: `lifestyle="…"` would read as styling. The
/// price of being wrong is a tile that misses the opinionated sheet, never a
/// tile that is refused or a hole in anything.
pub fn dressed(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    lower.contains("<style") || lower.contains("style=") || lower.contains("<link")
}

/// Whether what the session sent is a whole document rather than a fragment.
fn is_a_document(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    lower.contains("<!doctype") || lower.contains("<html")
}

/// Put `snippet` inside the document's head, or as near to it as the document
/// allows.
fn into_head(page: String, snippet: &str) -> String {
    for opening in ["<head", "<html"] {
        if let Some(at) = after_tag(&page, opening) {
            let mut out = String::with_capacity(page.len() + snippet.len() + 2);
            out.push_str(&page[..at]);
            out.push('\n');
            out.push_str(snippet);
            out.push_str(&page[at..]);
            return out;
        }
    }
    // A `<!doctype>` and no `<html>`: the browser opens the body itself, and a
    // `<style>` at the top of it applies to everything under it.
    format!("{snippet}\n{page}")
}

/// Put `snippet` before `</body>`, or at the end of the document.
fn before_body_end(page: String, snippet: &str) -> String {
    match find_ci(&page, "</body") {
        Some(at) => {
            let mut out = String::with_capacity(page.len() + snippet.len());
            out.push_str(&page[..at]);
            out.push_str(snippet);
            out.push_str(&page[at..]);
            out
        }
        None => format!("{page}{snippet}"),
    }
}

/// The byte index just after the `>` that closes the first `opening` tag.
fn after_tag(page: &str, opening: &str) -> Option<usize> {
    let at = find_ci(page, opening)?;
    let close = page[at..].find('>')?;
    Some(at + close + 1)
}

/// Case-insensitive search, in bytes.
///
/// `to_ascii_lowercase` and not `to_lowercase`: the first maps ASCII only and
/// therefore **keeps every byte index**, which is the whole point — an index
/// found in the copy is used in the original. `to_lowercase` can change a
/// string's length (`İ` becomes two characters) and would hand back an index
/// that slices through a character.
fn find_ci(page: &str, needle: &str) -> Option<usize> {
    page.to_ascii_lowercase().find(needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fragment_is_dressed_by_the_core() {
        let page = page("Météo", "<p class=\"big\">12°</p>", Format::Html);
        assert!(page.starts_with("<!doctype html>"), "{page}");
        assert!(page.contains("<p class=\"big\">12°</p>"), "servi tel quel");
        assert!(page.contains("--amber"), "la palette de la fenêtre");
        assert!(page.contains(".big"), "la feuille opinionée");
        assert!(page.contains("@layer aria"), "dans sa couche");
        assert!(
            page.contains("tile.arrived"),
            "et le script qui dit « je suis là »"
        );
    }

    /// The whole point of 2026-12-10: a page a session wrote is served as a
    /// page, not refused and not taken apart.
    #[test]
    fn a_whole_document_is_served_as_it_is() {
        let sent = "<!doctype html>\n<html lang=\"en\"><head><title>Mine</title>\
                    <style>body{background:#fff}</style></head>\
                    <body><h1>Report</h1></body></html>";
        let page = page("ignoré", sent, Format::Html);

        assert!(page.starts_with("<!doctype html>"), "{page}");
        assert!(
            page.contains("<title>Mine</title>"),
            "son titre reste le sien"
        );
        assert!(page.contains("<h1>Report</h1>"));
        assert!(page.contains("body{background:#fff}"), "son style aussi");
        // The two injections, and nothing else.
        assert!(page.contains("@layer aria"));
        assert!(page.contains("tile.arrived"));
        // It dressed itself, so it gets the palette and not the layout.
        assert!(page.contains("--amber"), "les variables");
        assert!(!page.contains(".big"), "pas la feuille opinionée : {page}");
        // Placed where they belong: the sheet in the head, the script at the
        // end of the body.
        let sheet = page.find("@layer aria").expect("la feuille");
        let body = page.find("<body").expect("le corps");
        assert!(sheet < body, "la feuille est dans la tête");
        assert!(page.find("tile.arrived").expect("le script") > body);
    }

    /// A document with no `<head>` at all — a model writes this often enough —
    /// still gets both injections somewhere they work.
    #[test]
    fn a_document_without_a_head_still_gets_what_it_needs() {
        let page = page("", "<html><body><p>nu</p></body></html>", Format::Html);
        assert!(page.contains("@layer aria"), "{page}");
        assert!(page.contains("tile.arrived"), "{page}");
        let script = page.find("tile.arrived").expect("le script");
        assert!(script < page.find("</body").expect("la fin du corps"));
    }

    #[test]
    fn a_tile_that_writes_no_style_gets_the_whole_sheet() {
        let bare = page("", "<p>23°</p>", Format::Html);
        assert!(bare.contains(".big"), "la feuille opinionée");

        let own = page("", "<p style=\"color:red\">23°</p>", Format::Html);
        assert!(own.contains("--amber"), "la palette, toujours");
        assert!(!own.contains(".big"), "mais pas la feuille");
        assert!(own.contains("color:red"), "et ce qu'elle a écrit reste");
    }

    /// `font-family` in the base sheet is what a document without any style
    /// inherits, so it has to be there whichever layer is laid.
    #[test]
    fn the_reading_font_is_in_the_floor_and_not_in_the_opinionated_sheet() {
        let dressed = page("", "<style>p{margin:0}</style><p>x</p>", Format::Html);
        assert!(dressed.contains("--font-read"), "{dressed}");
    }

    #[test]
    fn markdown_becomes_html_in_the_tile() {
        let page = page("Trajet", "# Lyon\n\n- péage\n- essence\n", Format::Markdown);
        assert!(page.contains("<h1>Lyon</h1>"), "{page}");
        assert!(page.contains("<li>péage</li>"), "{page}");
    }

    /// Seen on screen the day this shipped: one `|---:|` in a Markdown table
    /// emits `style="text-align: right"`, and reading the rendered HTML made
    /// the whole tile look undressed — for a style the session never wrote.
    #[test]
    fn an_aligned_column_does_not_cost_the_tile_its_look() {
        let page = page("", "| a | b |\n|---|---:|\n| 1 | 2 |\n", Format::Markdown);
        assert!(page.contains("text-align: right"), "l'alignement reste");
        assert!(page.contains(".big"), "et la feuille d'ARIA aussi : {page}");
    }

    #[test]
    fn a_body_that_is_only_a_diagram_needs_no_fence() {
        let page = page("", "flowchart LR\n  A-->B", Format::Mermaid);
        assert!(
            page.contains("<pre class=\"mermaid\">flowchart LR"),
            "{page}"
        );
    }

    /// The renderer is a few megabytes: a tile that shows no diagram must not
    /// ask for it.
    #[test]
    fn the_renderer_is_asked_for_only_when_there_is_a_diagram() {
        assert!(!page("", "<p>12°</p>", Format::Html).contains("mermaid.min.js"));
    }

    #[test]
    fn a_title_cannot_close_the_tag_it_sits_in() {
        let page = page("</title><script>alert(1)</script>", "<p>ok", Format::Html);
        assert!(!page.contains("<script>alert"), "{page}");
    }

    /// A screen reader announces a tile in the language of its text, and the
    /// text is in the user's — never « fr » because the repository is French.
    /// Not set with `lang::set` here: it is global, and a test that moved it
    /// would move it under every other test running beside it.
    #[test]
    fn the_page_is_in_the_language_the_user_speaks() {
        let tag = crate::lang::current().tag();
        assert!(page("", "<p>x</p>", Format::Html).contains(&format!("<html lang=\"{tag}\"")),);
    }

    /// `dressed` is a word match, and the honest thing is to say where it is
    /// wrong rather than to pretend it parses.
    #[test]
    fn what_counts_as_dressing_itself() {
        assert!(dressed("<style>p{color:red}</style>"));
        assert!(dressed("<p style=\"color:red\">"));
        assert!(dressed("<link rel=stylesheet href=x>"));
        assert!(!dressed("<p>un style de vie</p>"));
        // The two known false positives, written down rather than papered
        // over: a word that happens to end in the one we look for. Each costs
        // the opinionated sheet on one tile, and nothing else.
        assert!(dressed("<p data-lifestyle=\"x\">"));
        assert!(dressed("<styles>12</styles>"));
    }
}
