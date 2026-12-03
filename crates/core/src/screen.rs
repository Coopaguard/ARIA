//! Letting the main agent or a session see the user's screen, once per yes.
//!
//! The tool ([`crate::mcp::screen`]) asks **itself**, before anything is
//! captured, rather than leaning on the engine's permission prompt: that way
//! the question is asked whatever the engine, the profile or the relay, and
//! no "always" can be granted. A request does not expire, like any other.
//!
//! The capture is `app/`'s ([`Screen`]): the core knows a PNG, not a desktop.
//! What comes back is an [`Attachment`], shown in the exchange like a file
//! the user joined — nothing more, nothing less.

use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;

use crate::Core;
use crate::attachments::Attachment;
use crate::events::Event;
use crate::permissions::{Channel, Decision, Risk};

/// What the audit calls it.
pub fn audited_as() -> &'static str {
    crate::tr!(fr: "capture d'écran", en: "screen capture")
}

/// Takes a picture of the screen. Blocking: it is called off the runtime.
pub trait Screen: Send + Sync {
    /// The screen, as a PNG.
    fn capture(&self) -> Result<Vec<u8>, String>;
}

/// What came of an ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    Allowed,
    Refused,
    /// Another ask was open: nothing was put to the user.
    Busy,
}

/// The one ask that may be open.
#[derive(Default)]
pub struct Desk {
    open: Mutex<Option<(String, oneshot::Sender<bool>)>>,
}

impl Core {
    /// Hand the core what captures the screen. `app/` owns it.
    pub fn attach_screen(&self, screen: Arc<dyn Screen>) {
        *self.screen.lock().unwrap() = Some(screen);
    }

    /// Ask the user, and wait. [`Asked::Busy`] when an ask is already open:
    /// two cards for one screen would be one too many, and the second caller
    /// — the main agent or another session — is told so rather than told no.
    pub async fn ask_screen(&self) -> Asked {
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut open = self.screen_desk.open.lock().unwrap();
            if open.is_some() {
                return Asked::Busy;
            }
            *open = Some((id.clone(), tx));
        }
        tracing::info!("capture d'écran demandée à l'utilisateur");
        self.broker.publish(Event::ScreenAsked { id });
        if rx.await.unwrap_or(false) {
            Asked::Allowed
        } else {
            Asked::Refused
        }
    }

    /// The ask on screen, for a window that opens late.
    pub fn screen_ask(&self) -> Option<String> {
        self.screen_desk
            .open
            .lock()
            .unwrap()
            .as_ref()
            .map(|(id, _)| id.clone())
    }

    /// The user's click. Audited like a permission, never remembered.
    pub fn answer_screen(&self, id: &str, allowed: bool) -> Result<(), String> {
        let tx = {
            let mut open = self.screen_desk.open.lock().unwrap();
            match open.take() {
                Some((held, tx)) if held == id => tx,
                other => {
                    *open = other;
                    return Err("Cette demande n'existe plus.".into());
                }
            }
        };
        self.record_decision(
            None,
            audited_as(),
            None,
            Risk::Medium,
            if allowed { Decision::Allow } else { Decision::Deny },
            Channel::Window,
        );
        let _ = tx.send(allowed);
        self.broker.publish(Event::ScreenClosed {
            id: id.into(),
            allowed,
        });
        Ok(())
    }

    /// Refuse an open ask: STOP.
    pub fn refuse_screen(&self) {
        if let Some(id) = self.screen_ask() {
            let _ = self.answer_screen(&id, false);
        }
    }

    /// Take the picture. Call only after [`Self::ask_screen`] said yes.
    pub async fn capture_screen(&self) -> Result<Attachment, String> {
        let screen = self
            .screen
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| "ARIA cannot capture the screen on this system.".to_string())?;
        let png = tokio::task::spawn_blocking(move || screen.capture())
            .await
            .map_err(|e| format!("the capture broke off: {e}"))??;
        let file = Attachment::png("capture.png", &png);
        self.publish_sent(std::slice::from_ref(&file));
        Ok(file)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One white pixel, whatever is asked.
    pub struct Still;

    impl Screen for Still {
        fn capture(&self) -> Result<Vec<u8>, String> {
            Ok(b"\x89PNG fausse".to_vec())
        }
    }

    async fn asked(core: &Arc<Core>) -> String {
        for _ in 0..100 {
            if let Some(id) = core.screen_ask() {
                return id;
            }
            tokio::task::yield_now().await;
        }
        panic!("nothing was asked");
    }

    #[tokio::test]
    async fn every_capture_is_asked_and_a_no_is_a_no() {
        let core = Core::new();
        core.attach_screen(Arc::new(Still));

        let waiting = tokio::spawn({
            let core = Arc::clone(&core);
            async move { core.ask_screen().await }
        });
        let id = asked(&core).await;
        assert_eq!(core.ask_screen().await, Asked::Busy, "a second ask is not put");
        core.answer_screen(&id, true).unwrap();
        assert_eq!(waiting.await.unwrap(), Asked::Allowed);
        assert!(core.screen_ask().is_none());

        // The yes is not kept: the next one is asked again.
        let waiting = tokio::spawn({
            let core = Arc::clone(&core);
            async move { core.ask_screen().await }
        });
        let id = asked(&core).await;
        assert!(core.answer_screen("autre", true).is_err());
        core.answer_screen(&id, false).unwrap();
        assert_eq!(waiting.await.unwrap(), Asked::Refused);
    }

    #[tokio::test]
    async fn stop_refuses_an_open_ask() {
        let core = Core::new();
        let waiting = tokio::spawn({
            let core = Arc::clone(&core);
            async move { core.ask_screen().await }
        });
        asked(&core).await;
        core.refuse_screen();
        assert_eq!(waiting.await.unwrap(), Asked::Refused);
    }

    #[tokio::test]
    async fn the_capture_is_an_attachment_like_any_other() {
        let core = Core::new();
        assert!(core.capture_screen().await.is_err(), "nothing attached, nothing captured");
        core.attach_screen(Arc::new(Still));
        let file = core.capture_screen().await.unwrap();
        assert_eq!(file.name, "capture.png");
        assert_eq!(file.kind(), crate::attachments::Kind::Image);
    }
}
