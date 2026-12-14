//! Pictures in a harness prompt. The turn's messages carry each prepared
//! image as an `image_url` part with a data URL; the prompt text keeps only a
//! note in its place, and each engine receives the image as an image block of
//! its own protocol.

use serde_json::{json, Value};

/// The note that stands in the prompt text where an image went beside it.
pub(super) const SENT: &str = "[Image attached separately]";
/// The note that stands in the prompt text for an image the engine cannot
/// take.
pub(super) const NOT_SHOWN: &str = "[An image is attached here, but this agent engine cannot show images, so it is not included. Tell the user if the request depends on it.]";

/// A prepared image of the prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::harness) struct Image {
    pub(super) mime: String,
    /// The image as base64.
    pub(super) data: String,
}

impl Image {
    fn url(&self) -> String {
        format!("data:{};base64,{}", self.mime, self.data)
    }
}

/// Replaces each image part of `message` with a note, and adds its image to
/// `images`. `native` says whether the engine receives the images.
pub(super) fn take(message: &mut Value, native: bool, images: &mut Vec<Image>) {
    let Some(parts) = message["content"].as_array_mut() else {
        return;
    };
    for part in parts.iter_mut() {
        let Some(url) = part["image_url"]["url"].as_str() else {
            continue;
        };
        if let Some((mime, data)) = url
            .strip_prefix("data:")
            .and_then(|rest| rest.split_once(";base64,"))
        {
            images.push(Image {
                mime: mime.to_owned(),
                data: data.to_owned(),
            });
        }
        *part = json!({"type":"text","text":if native {SENT} else {NOT_SHOWN}});
    }
}

/// Codex `turn/start` input items.
pub(super) fn codex(images: &[Image]) -> impl Iterator<Item = Value> + '_ {
    images
        .iter()
        .map(|image| json!({"type":"image","url":image.url()}))
}

/// Claude Code stream-json message content blocks.
pub(super) fn claude(images: &[Image]) -> impl Iterator<Item = Value> + '_ {
    images.iter().map(|image| {
        json!({"type":"image","source":{"type":"base64","media_type":image.mime,"data":image.data}})
    })
}

/// ACP `session/prompt` content blocks, which Pi's RPC `images` share.
pub(super) fn acp(images: &[Image]) -> impl Iterator<Item = Value> + '_ {
    images
        .iter()
        .map(|image| json!({"type":"image","mimeType":image.mime,"data":image.data}))
}

/// Whether an ACP agent's `initialize` result says its prompts take images.
pub(super) fn acp_accepts(initialized: &Value) -> bool {
    initialized["agentCapabilities"]["promptCapabilities"]["image"] == true
}

/// Whether a Pi model, as Pi describes it, reads images.
pub(super) fn pi_accepts(model: &Value) -> bool {
    model["input"]
        .as_array()
        .is_some_and(|input| input.iter().any(|kind| kind == "image"))
}
