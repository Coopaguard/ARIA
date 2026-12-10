//! Keeping a tile: what it can be saved as, and what to write.
//!
//! # Why the core says what, and `app/` says where
//!
//! The same split as everywhere else in this repository. The core knows what a
//! tile *is* — its source, its format, the files its session declared — and can
//! therefore say what it can honestly become. It resolves no path: the folder a
//! file lands in is the user's downloads folder, found in `app/`
//! ([`crate::agent::instructions::Home::deliveries`]), like every other thing
//! ARIA makes for them.
//!
//! # Why nothing is converted
//!
//! A tile is offered the formats it already holds and no others:
//!
//! - **Markdown** only when the session wrote Markdown — its own source, byte
//!   for byte. Turning an HTML tile into Markdown would mean deciding what to
//!   drop from a layout, silently, in a file nobody will reread against the
//!   original.
//! - **HTML** always, because the served document always exists and is
//!   standalone: ARIA's stylesheet is embedded in it (decision 10 makes that
//!   mandatory, not a choice), so the file opens in a browser looking like it
//!   did in the panel.
//! - **Each declared file as itself** — the PDF as the PDF, the image as the
//!   image. Copied rather than read into memory: a session may have declared a
//!   video.
//!
//! The one thing a saved HTML file does not carry is those declared files: it
//! refers to them as `f/<name>`, which resolved against the sandbox origin.
//! They are saved beside it, one at a time, by the user asking for them — and
//! that is said rather than papered over, because a silent half-export is
//! worse than an explicit one.

use std::path::PathBuf;

use super::{Format, Tile};

/// One line of the « save as » menu.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Saving {
    /// What the window sends back. `html`, `markdown`, `mermaid`, or
    /// `f:<declared name>`.
    pub id: String,
    /// What the menu reads. A format's name, or the file's own name — neither
    /// is translated, because neither is a word of ours.
    pub label: String,
}

/// What to write, once a format has been picked.
#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// Bytes the core built: the served document, or the session's source.
    Bytes(Vec<u8>),
    /// A file to copy where it lies — a declared one, which may be large.
    Copy(PathBuf),
}

/// How a declared file is named in a [`Saving::id`].
const FILE: &str = "f:";

impl Tile {
    /// What this tile can be saved as, in the order the menu shows them.
    ///
    /// The source first when there is one, because it is the thing the session
    /// actually wrote; then the page; then each file.
    pub fn savings(&self) -> Vec<Saving> {
        let mut savings = Vec::new();
        match self.format {
            Format::Markdown => savings.push(Saving {
                id: "markdown".into(),
                label: "Markdown".into(),
            }),
            Format::Mermaid => savings.push(Saving {
                id: "mermaid".into(),
                label: "Mermaid".into(),
            }),
            Format::Html => {}
        }
        savings.push(Saving {
            id: "html".into(),
            label: "HTML".into(),
        });
        for file in &self.files {
            savings.push(Saving {
                id: format!("{FILE}{}", file.name),
                label: file.name.clone(),
            });
        }
        savings
    }

    /// The file to write for one of [`Tile::savings`], as `(name, content)`.
    ///
    /// `None` for an id this tile does not offer — a menu left open while the
    /// session refreshed the tile into another format, which is a race the
    /// window cannot prevent and must not crash on.
    pub fn save(&self, id: &str) -> Option<(String, Content)> {
        if let Some(name) = id.strip_prefix(FILE) {
            // Resolved against what the session **declared**, exactly as the
            // sandbox resolves a request: the name is the containment.
            let file = self.file(name)?;
            return Some((file.name.clone(), Content::Copy(PathBuf::from(&file.path))));
        }
        let (extension, bytes) = match (id, self.format) {
            ("markdown", Format::Markdown) => ("md", self.body.clone().into_bytes()),
            ("mermaid", Format::Mermaid) => ("mmd", self.body.clone().into_bytes()),
            ("html", _) => ("html", self.document().into_bytes()),
            _ => return None,
        };
        Some((
            format!("{}.{extension}", stem(&self.title)),
            Content::Bytes(bytes),
        ))
    }
}

/// A file name built from a tile's title.
///
/// Windows refuses `<>:"/\|?*`, and a title is a sentence a model wrote — it
/// may hold any of them, or nothing at all. Accents are kept: this is a name
/// the user reads in their own folder, and `Météo.html` is the right name.
///
/// Trailing dots and spaces are dropped as well, which Windows also refuses,
/// and the whole is capped: a title can be a paragraph.
pub fn stem(title: &str) -> String {
    let mut out = String::new();
    let mut last_was_dash = false;
    for character in title.chars() {
        let keep = match character {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => false,
            c if c.is_control() => false,
            _ => true,
        };
        if keep && !character.is_whitespace() {
            out.push(character);
            last_was_dash = false;
        } else if !out.is_empty() && !last_was_dash {
            out.push('-');
            last_was_dash = true;
        }
        if out.chars().count() >= 60 {
            break;
        }
    }
    let out = out.trim_matches(['-', '.', ' ']).to_string();
    if out.is_empty() { "tuile".into() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::SessionId;
    use crate::tiles::{Registry, TileFile};

    fn tile(body: &str, format: Format, files: Vec<TileFile>) -> Tile {
        Registry::default().add(SessionId::new(), "Météo · Lyon", body, format, files, None)
    }

    #[test]
    fn an_html_tile_offers_its_page_and_nothing_it_does_not_hold() {
        let tile = tile("<p>23°</p>", Format::Html, vec![]);
        assert_eq!(
            tile.savings(),
            vec![Saving {
                id: "html".into(),
                label: "HTML".into()
            }]
        );
        assert!(tile.save("markdown").is_none(), "rien à convertir");

        let (name, content) = tile.save("html").expect("la page");
        assert_eq!(name, "Météo-·-Lyon.html");
        let Content::Bytes(bytes) = content else {
            panic!("une page est construite, pas copiée")
        };
        let page = String::from_utf8(bytes).expect("utf-8");
        // Standalone: the look travels with it, or the file opens naked.
        assert!(page.starts_with("<!doctype html>"), "{page}");
        assert!(page.contains("--amber"), "{page}");
        assert!(page.contains("<p>23°</p>"));
    }

    /// The point of keeping `Tile::body` as the source: what is written is
    /// what the session wrote, not a round trip through HTML.
    #[test]
    fn a_markdown_tile_saves_the_source_the_session_sent() {
        let source = "# Lyon\n\n- 12 °C\n";
        let tile = tile(source, Format::Markdown, vec![]);
        assert_eq!(
            tile.savings().first().map(|s| s.id.as_str()),
            Some("markdown")
        );
        let (name, content) = tile.save("markdown").expect("la source");
        assert_eq!(name, "Météo-·-Lyon.md");
        assert_eq!(content, Content::Bytes(source.as_bytes().to_vec()));
        // And the page is still offered beside it.
        assert!(tile.save("html").is_some());
    }

    #[test]
    fn a_diagram_saves_as_a_diagram() {
        let tile = tile("flowchart LR\n A-->B", Format::Mermaid, vec![]);
        let (name, _) = tile.save("mermaid").expect("la source");
        assert!(name.ends_with(".mmd"), "{name}");
    }

    /// A declared file is copied under its declared name, and a name nobody
    /// declared resolves to nothing — the same containment as the sandbox.
    #[test]
    fn a_declared_file_is_saved_as_itself() {
        let tile = tile(
            "<p>x</p>",
            Format::Html,
            vec![TileFile {
                name: "lettre.pdf".into(),
                path: "C:/tmp/brouillon final.pdf".into(),
            }],
        );
        assert_eq!(
            tile.savings().last(),
            Some(&Saving {
                id: "f:lettre.pdf".into(),
                label: "lettre.pdf".into()
            })
        );
        assert_eq!(
            tile.save("f:lettre.pdf"),
            Some((
                "lettre.pdf".into(),
                Content::Copy(PathBuf::from("C:/tmp/brouillon final.pdf"))
            ))
        );
        assert!(tile.save("f:../../etc/passwd").is_none());
        assert!(tile.save("f:autre.pdf").is_none());
    }

    #[test]
    fn a_title_is_made_into_a_name_windows_accepts() {
        assert_eq!(stem("Rapport: mars/avril"), "Rapport-mars-avril");
        assert_eq!(stem("  "), "tuile");
        assert_eq!(stem(""), "tuile");
        // A separator cannot survive, and the leading dots go with the trim:
        // what the app joins to the downloads folder is one plain name.
        assert_eq!(stem("../../etc/passwd"), "etc-passwd");
        assert_eq!(stem("Météo"), "Météo");
        assert!(!stem(&"long ".repeat(40)).contains(char::is_whitespace));
        assert!(stem(&"long ".repeat(40)).chars().count() <= 60);
        // A tile with no title at all still saves under a name.
        let tile = Registry::default().add(
            SessionId::new(),
            "",
            "<p>x</p>",
            Format::Html,
            vec![],
            None,
        );
        assert_eq!(tile.save("html").expect("la page").0, "tuile.html");
    }
}
