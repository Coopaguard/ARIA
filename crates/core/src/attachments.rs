//! Files joined to a message: picked by the user, or the screen ARIA was
//! allowed to capture.
//!
//! They wait **in the core**, not in the window, because a turn can end two
//! ways — typed, or spoken — and both come through [`Core::heard_turn`]. The
//! next turn takes everything waiting, whichever way it ends.
//!
//! The voice post has no `Read` and no disk: a file reaches it inside the
//! message, or not at all. So each one is read when it is joined, and goes
//! as what the engine can take:
//!
//! - text, pasted into the message, for every engine;
//! - an image or a PDF, as a block, for Claude Code;
//! - anything else, or anything too big, as its **path**: the voice post
//!   cannot open it, a delegated session can.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::Core;
use crate::events::Event;

/// Largest text pasted into the message. The voice post lives all day and
/// keeps every message in its context: a bigger file goes by path.
pub const TEXT_MAX: u64 = 100 * 1024;
/// Largest image sent as a block: the API refuses one over 5 MB.
pub const IMAGE_MAX: u64 = 5 * 1024 * 1024;
/// Largest PDF sent as a block.
pub const PDF_MAX: u64 = 10 * 1024 * 1024;
/// How many files may wait at once.
pub const PENDING_MAX: usize = 10;

/// One file, read.
#[derive(Clone, PartialEq)]
pub struct Attachment {
    pub id: String,
    pub name: String,
    /// Where it lies. `None` for the screen, which is never written to disk.
    pub path: Option<PathBuf>,
    pub size: u64,
    pub body: Body,
}

/// What the file holds, as far as an engine cares.
#[derive(Clone, PartialEq)]
pub enum Body {
    Text(String),
    Image { mime: &'static str, data: Arc<str> },
    Pdf { data: Arc<str> },
    /// Only the path goes: a type no engine reads, or too big.
    Path,
}

impl std::fmt::Debug for Body {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Body::Text(text) => write!(f, "Text({} octets)", text.len()),
            Body::Image { mime, data } => write!(f, "Image({mime}, {} octets)", data.len()),
            Body::Pdf { data } => write!(f, "Pdf({} octets)", data.len()),
            Body::Path => write!(f, "Path"),
        }
    }
}

impl std::fmt::Debug for Attachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Attachment({}, {} octets, {:?})", self.name, self.size, self.kind())
    }
}

/// What the window shows: an icon, a name, a cross. Never the content.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shown {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub size: u64,
}

/// Which icon the chip gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Image,
    Document,
    File,
}

/// What an engine takes as blocks rather than as words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Media {
    /// Text only: images and PDFs go by path.
    Text,
    /// Claude Code: images and PDFs as content blocks.
    Blocks,
}

impl Attachment {
    /// Read a file the user picked.
    pub fn read(path: &Path) -> Result<Self, String> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let meta = std::fs::metadata(path).map_err(|e| format!("« {name} » : {e}"))?;
        if !meta.is_file() {
            return Err(crate::tr!(fr: format!("« {name} » n'est pas un fichier."), en: format!("« {name} » is not a file.")));
        }
        let size = meta.len();
        let extension = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let body = if let Some(mime) = image_mime(&extension) {
            if size <= IMAGE_MAX {
                let bytes = std::fs::read(path).map_err(|e| format!("« {name} » : {e}"))?;
                Body::Image { mime, data: encode(&bytes) }
            } else {
                Body::Path
            }
        } else if extension == "pdf" {
            if size <= PDF_MAX {
                let bytes = std::fs::read(path).map_err(|e| format!("« {name} » : {e}"))?;
                Body::Pdf { data: encode(&bytes) }
            } else {
                Body::Path
            }
        } else if size <= TEXT_MAX {
            let bytes = std::fs::read(path).map_err(|e| format!("« {name} » : {e}"))?;
            text_of(&bytes).map(Body::Text).unwrap_or(Body::Path)
        } else {
            Body::Path
        };
        Ok(Self {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            path: Some(path.to_path_buf()),
            size,
            body,
        })
    }

    /// A PNG held in memory: the screen.
    pub fn png(name: impl Into<String>, bytes: &[u8]) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            path: None,
            size: bytes.len() as u64,
            body: Body::Image {
                mime: "image/png",
                data: encode(bytes),
            },
        }
    }

    pub fn kind(&self) -> Kind {
        match self.body {
            Body::Text(_) => Kind::Text,
            Body::Image { .. } => Kind::Image,
            Body::Pdf { .. } => Kind::Document,
            Body::Path => Kind::File,
        }
    }

    pub fn shown(&self) -> Shown {
        Shown {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: self.kind(),
            size: self.size,
        }
    }
}

fn encode(bytes: &[u8]) -> Arc<str> {
    base64::engine::general_purpose::STANDARD.encode(bytes).into()
}

fn image_mime(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    })
}

/// UTF-8 without a NUL byte is text. A BOM is dropped.
fn text_of(bytes: &[u8]) -> Option<String> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes.to_vec()).ok()
}

/// The words a message carries for its files, after what the user said.
///
/// Empty when there are none. The blocks themselves are [`blocks`].
pub fn prose(attached: &[Attachment], media: Media) -> String {
    let mut out = String::new();
    for file in attached {
        out.push_str("\n\n");
        match (&file.body, media) {
            (Body::Text(text), _) => {
                out.push_str(&format!("Attachment « {} »:\n```\n{text}\n```", file.name));
            }
            (Body::Image { .. }, Media::Blocks) => {
                out.push_str(&format!("Attachment « {} »: the image follows.", file.name));
            }
            (Body::Pdf { .. }, Media::Blocks) => {
                out.push_str(&format!("Attachment « {} »: the document follows.", file.name));
            }
            _ => match &file.path {
                Some(path) => out.push_str(&format!(
                    "Attachment « {} » ({}), at {}: you cannot open it. \
                     If it is needed, hand it to a session with this path.",
                    file.name,
                    weight(file.size),
                    path.display()
                )),
                None => out.push_str(&format!(
                    "Attachment « {} »: your engine does not receive images.",
                    file.name
                )),
            },
        }
    }
    out
}

/// The image and document blocks of a Claude Code user message.
pub fn blocks(attached: &[Attachment]) -> Vec<serde_json::Value> {
    attached
        .iter()
        .filter_map(|file| match &file.body {
            Body::Image { mime, data } => Some(serde_json::json!({
                "type": "image",
                "source": { "type": "base64", "media_type": mime, "data": &**data },
            })),
            Body::Pdf { data } => Some(serde_json::json!({
                "type": "document",
                "source": { "type": "base64", "media_type": "application/pdf", "data": &**data },
            })),
            _ => None,
        })
        .collect()
}

/// What the journal keeps of them: names. A thread replayed later is text.
pub fn names(attached: &[Attachment]) -> String {
    if attached.is_empty() {
        return String::new();
    }
    let names: Vec<&str> = attached.iter().map(|f| f.name.as_str()).collect();
    format!("\n(attachments: {})", names.join(", "))
}

fn weight(size: u64) -> String {
    match size {
        s if s < 1024 => format!("{s} o"),
        s if s < 1024 * 1024 => format!("{} Ko", s / 1024),
        s => format!("{:.1} Mo", s as f64 / (1024.0 * 1024.0)),
    }
}

/// The files waiting for the next turn.
#[derive(Default)]
pub struct Tray {
    pending: Mutex<Vec<Attachment>>,
}

impl Core {
    /// Join files to the next turn. Returns why each refused one was.
    pub fn attach_files(&self, paths: &[PathBuf]) -> Vec<String> {
        let mut refused = Vec::new();
        {
            let mut pending = self.attachments.pending.lock().unwrap();
            for path in paths {
                if pending.len() >= PENDING_MAX {
                    refused.push(format!("{PENDING_MAX} fichiers au plus par message."));
                    break;
                }
                if pending.iter().any(|f| f.path.as_deref() == Some(path.as_path())) {
                    continue;
                }
                match Attachment::read(path) {
                    Ok(file) => pending.push(file),
                    Err(e) => refused.push(e),
                }
            }
        }
        self.publish_pending();
        refused
    }

    /// The cross on a chip.
    pub fn detach_file(&self, id: &str) {
        self.attachments.pending.lock().unwrap().retain(|f| f.id != id);
        self.publish_pending();
    }

    /// What the window shows above the input, for a window that opens late.
    pub fn pending_attachments(&self) -> Vec<Shown> {
        self.attachments
            .pending
            .lock()
            .unwrap()
            .iter()
            .map(Attachment::shown)
            .collect()
    }

    /// Everything waiting, for the turn that just ended. Left in place when
    /// no agent is there to receive it.
    pub(crate) fn take_attachments(&self) -> Vec<Attachment> {
        let taken = std::mem::take(&mut *self.attachments.pending.lock().unwrap());
        if !taken.is_empty() {
            self.publish_pending();
            self.publish_sent(&taken);
        }
        taken
    }

    /// Show files in the exchange, as sent.
    pub(crate) fn publish_sent(&self, sent: &[Attachment]) {
        self.broker.publish(Event::AttachmentsSent {
            attachments: sent.iter().map(Attachment::shown).collect(),
        });
    }

    fn publish_pending(&self) {
        self.broker.publish(Event::AttachmentsPending {
            attachments: self.pending_attachments(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn each_kind_goes_as_what_the_engine_can_take() {
        let dir = tempfile::tempdir().unwrap();
        let text = Attachment::read(&file(dir.path(), "notes.md", b"\xEF\xBB\xBFbonjour")).unwrap();
        assert_eq!(text.body, Body::Text("bonjour".into()));
        let image = Attachment::read(&file(dir.path(), "photo.PNG", b"\x89PNG")).unwrap();
        assert_eq!(image.kind(), Kind::Image);
        let pdf = Attachment::read(&file(dir.path(), "devis.pdf", b"%PDF-1.7")).unwrap();
        assert_eq!(pdf.kind(), Kind::Document);
        let binary = Attachment::read(&file(dir.path(), "rapport.docx", b"PK\x03\x04\0\0")).unwrap();
        assert_eq!(binary.body, Body::Path);

        let all = [text, image, pdf, binary];
        let cli = prose(&all, Media::Blocks);
        assert!(cli.contains("```\nbonjour\n```"), "{cli}");
        assert!(cli.contains("« photo.PNG »: the image follows"), "{cli}");
        assert!(cli.contains("rapport.docx"), "{cli}");
        assert!(cli.contains("hand it to a session"), "{cli}");
        assert_eq!(blocks(&all).len(), 2);

        // An engine that reads text only is given the image's path instead.
        let plain = prose(&all, Media::Text);
        assert!(plain.contains(&dir.path().join("photo.PNG").display().to_string()), "{plain}");
    }

    #[test]
    fn a_big_text_goes_by_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let big = vec![b'a'; TEXT_MAX as usize + 1];
        let file = Attachment::read(&file(dir.path(), "journal.log", &big)).unwrap();
        assert_eq!(file.body, Body::Path);
    }

    #[test]
    fn files_wait_for_the_next_turn_and_leave_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new();
        let a = file(dir.path(), "a.txt", b"un");
        let refused = core.attach_files(&[a.clone(), a, dir.path().join("absent.txt")]);
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!(core.pending_attachments().len(), 1, "the same file twice is once");

        let taken = core.take_attachments();
        assert_eq!(taken.len(), 1);
        assert!(core.pending_attachments().is_empty());
        assert!(core.take_attachments().is_empty());
    }

    #[test]
    fn the_cross_removes_one() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new();
        core.attach_files(&[file(dir.path(), "a.txt", b"un"), file(dir.path(), "b.txt", b"deux")]);
        let first = core.pending_attachments()[0].id.clone();
        core.detach_file(&first);
        let left = core.pending_attachments();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].name, "b.txt");
    }
}
