//! Image input learned from the endpoint's refusal (docs/transport.md). A model
//! whose metadata has nothing about images is sent them; a request rejection
//! ([`is_request_rejection`]) on a request that
//! carries image blocks is retried once with every image replaced by a text
//! placeholder, and when that retry succeeds the client withholds images from then
//! on. Error body text is not read: the retry is the diagnosis.

use std::pin::Pin;
use std::sync::atomic::Ordering;

use super::*;
use crate::record::project::UserPart;
use tokio::sync::futures::Notified;

/// What stands in for the image blocks of one result once the client withholds
/// them. Deterministic, so every request after the lesson projects the same bytes.
fn withheld_note(count: usize) -> String {
    format!("\n\n[{count} image block(s) withheld: the endpoint refused image input]")
}

impl Client {
    /// The endpoint's refusal of image input, as recorded by this client or a clone
    /// of it — `None` while images are sent. Read by the agent
    /// loop, which closes the tool layer's image gate and records the lesson
    /// (docs/tools.md).
    pub fn images_refused(&self) -> Option<&str> {
        self.images_refused.get().map(String::as_str)
    }

    /// Withhold images from every later request, citing `refusal`: what a resumed
    /// session restores from its log, so a lesson recorded before a restart is not
    /// paid for twice. A second call keeps the first refusal.
    pub fn refuse_images(&self, refusal: impl Into<String>) {
        let _ = self.images_refused.set(refusal.into());
    }

    /// [`Self::send_with_thinking_fallback`], with image refusal learned on the way
    /// (docs/transport.md): every attempt below passes through the thinking-off
    /// recovery, which sits between this and [`Self::send_request`] and matches a
    /// refusal by its wording, so a request refused for its thinking is answered
    /// there while one refused for its images falls through to this. A refusal that
    /// recovery has already retried comes back marked ([`recovery_retried`]), and
    /// this one leaves it alone: withholding the images would send the spelling the
    /// endpoint just refused. The image recovery runs only while no request carrying
    /// images has succeeded on this client: once one has, the model reads images, a
    /// later rejection has another cause, and stripping the history's images would
    /// move a prefix the provider has already cached. Every attempt reads against
    /// `abort`, the interrupt [`Self::send`] armed.
    pub(super) async fn send_with_image_fallback(
        &self,
        turns: &[WireTurn],
        tools: &[ToolDefinition],
        tool_choice: ToolChoice,
        cap: Option<u32>,
        mut abort: Pin<&mut Notified<'_>>,
        mut on_delta: impl FnMut(Streamed),
    ) -> Result<Completion, Error> {
        if self.images_refused().is_some() {
            return self
                .send_with_thinking_fallback(
                    &withhold_images(turns),
                    tools,
                    tool_choice,
                    cap,
                    abort,
                    on_delta,
                )
                .await;
        }
        if !carries_images(turns) {
            return self
                .send_with_thinking_fallback(turns, tools, tool_choice, cap, abort, on_delta)
                .await;
        }
        let refusal = match self
            .send_with_thinking_fallback(
                turns,
                tools,
                tool_choice,
                cap,
                abort.as_mut(),
                &mut on_delta,
            )
            .await
        {
            // A refusal the thinking-off recovery has already retried is not this
            // recovery's to answer: withholding the images would send the spelling the
            // endpoint just refused, and the same refusal would be met twice
            // (docs/transport.md).
            Err(e)
                if is_request_rejection(&e)
                    && !self.images_accepted.load(Ordering::Relaxed)
                    && !recovery_retried(&e) =>
            {
                e
            }
            answered => {
                if answered.is_ok() {
                    self.images_accepted.store(true, Ordering::Relaxed);
                }
                return answered;
            }
        };
        match self
            .send_with_thinking_fallback(
                &withhold_images(turns),
                tools,
                tool_choice,
                cap,
                abort,
                on_delta,
            )
            .await
        {
            Ok(completion) => {
                log::warn!(
                    "{} refused a request carrying images ({refusal}); this client \
                     withholds images from here on",
                    self.model
                );
                self.refuse_images(refusal.to_string());
                Ok(completion)
            }
            Err(_) => Err(refusal),
        }
    }
}

/// Whether any tool result in `turns` carries an image block.
fn carries_images(turns: &[WireTurn]) -> bool {
    turns.iter().any(|turn| match turn {
        WireTurn::User(parts) => parts
            .iter()
            .any(|part| matches!(part, UserPart::ToolResult { images, .. } if !images.is_empty())),
        _ => false,
    })
}

/// `turns` with each result's image blocks replaced by [`withheld_note`].
fn withhold_images(turns: &[WireTurn]) -> Vec<WireTurn> {
    let mut turns = turns.to_vec();
    for turn in &mut turns {
        let WireTurn::User(parts) = turn else {
            continue;
        };
        for part in parts {
            if let UserPart::ToolResult {
                content, images, ..
            } = part
                && !images.is_empty()
            {
                content.push_str(&withheld_note(images.len()));
                images.clear();
            }
        }
    }
    turns
}
