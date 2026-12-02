//! Bounded wire updates for a complete, locally retained remote chat snapshot.
use anyhow::ensure;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{client::endpoint, config::RemoteConfig};
use crate::agent::{Image, session::SessionId};
use std::sync::Arc;

const ATTACHMENT_PREFIX: &str = "./api/remote/chat/sessions/";
pub(crate) const MAX_PREVIEW_BYTES: usize = 8 * 1024 * 1024;

pub(crate) fn message_index(value: &str) -> Option<usize> {
    if value.is_empty()
        || (value.len() > 1 && value.starts_with('0'))
        || !value.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    value.parse().ok()
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct ImageAttachment {
    pub message: usize,
    pub index: usize,
    pub tool: bool,
    mime: &'static str,
}

impl ImageAttachment {
    pub(crate) fn parse(session: &SessionId, url: &str, mime: &str) -> Option<Self> {
        let session = session.as_str();
        if session.is_empty()
            || session.len() > 256
            || !session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_'))
        {
            return None;
        }
        let tail = url
            .strip_prefix(ATTACHMENT_PREFIX)?
            .strip_prefix(session)?
            .strip_prefix("/attachments/")?;
        let (message, tail) = tail.split_once('/')?;
        let (kind, index) = tail.split_once('/')?;
        Some(Self {
            message: message_index(message)?,
            index: message_index(index)?,
            tool: match kind {
                "images" => false,
                "tool_images" => true,
                _ => return None,
            },
            mime: match mime {
                "image/png" => "image/png",
                "image/jpeg" => "image/jpeg",
                "image/webp" => "image/webp",
                _ => return None,
            },
        })
    }

    fn route(self, session: &SessionId) -> String {
        let kind = if self.tool { "tool_images" } else { "images" };
        format!(
            "{ATTACHMENT_PREFIX}{}/attachments/{}/{kind}/{}",
            session.as_str(),
            self.message,
            self.index
        )
    }
}

#[derive(Clone)]
pub(crate) struct ImageClient {
    http: reqwest::Client,
    base: reqwest::Url,
    decode_slot: Arc<tokio::sync::Semaphore>,
}

impl ImageClient {
    pub(crate) fn new(config: &RemoteConfig) -> anyhow::Result<Self> {
        endpoint(&config.server)?;
        let mut auth: reqwest::header::HeaderValue =
            format!("Bearer {}", config.load_credential()?.token).parse()?;
        auth.set_sensitive(true);
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::AUTHORIZATION, auth);
        Ok(Self {
            http: reqwest::Client::builder()
                .default_headers(headers)
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .timeout(std::time::Duration::from_secs(8))
                .build()?,
            base: config.server.clone(),
            decode_slot: Arc::new(tokio::sync::Semaphore::new(1)),
        })
    }

    pub(crate) async fn fetch(
        &self,
        session: &SessionId,
        attachment: ImageAttachment,
        budget: usize,
    ) -> anyhow::Result<Image> {
        let route = attachment.route(session);
        ensure!(
            ImageAttachment::parse(session, &route, attachment.mime) == Some(attachment),
            "Invalid image attachment route"
        );
        let url = self.base.join(&route)?;
        ensure!(
            url.origin() == self.base.origin(),
            "Image attachment origin mismatch"
        );
        let limit = budget.min(MAX_PREVIEW_BYTES);
        ensure!(limit > 0, "Image preview budget exhausted");
        let mut response = self.http.get(url).send().await?;
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "Image attachment unavailable"
        );
        ensure!(
            response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .is_some_and(|mime| mime.as_bytes() == attachment.mime.as_bytes()),
            "Unexpected image media type"
        );
        ensure!(
            response
                .content_length()
                .is_none_or(|len| len <= limit as u64),
            "Image attachment exceeds preview budget"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                chunk.len() <= limit - bytes.len(),
                "Image attachment exceeds preview budget"
            );
            bytes.extend_from_slice(&chunk);
        }
        // An already-started blocking decode cannot be aborted on session switch.
        let decode = self.decode_slot.clone().acquire_owned().await?;
        tokio::task::spawn_blocking(move || {
            let _slot = decode;
            ensure!(
                image::guess_format(&bytes)?.to_mime_type() == attachment.mime,
                "Image attachment type mismatch"
            );
            Image::from_bytes(&bytes)
        })
        .await?
    }
}

pub(crate) const MAX_HISTORY_BYTES: usize = 64 * 1024 * 1024;
const CHUNK: usize = 32 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Frame {
    base: String,
    start: usize,
    end: usize,
    offset: usize,
    data: String,
    done: bool,
    #[serde(default)]
    patch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Value>,
}

fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

pub(crate) fn frames(before: &str, after: &str) -> anyhow::Result<Vec<Frame>> {
    ensure!(
        after.len() <= MAX_HISTORY_BYTES,
        "Remote history exceeds assembly limit"
    );
    if let (Ok(old), Ok(new)) = (
        serde_json::from_str::<serde_json::Value>(before),
        serde_json::from_str::<serde_json::Value>(after),
    ) {
        let mut edits = Vec::new();
        diff(&old, &new, &mut Vec::new(), &mut edits);
        let data = serde_json::to_string(&edits)?;
        if data.len() > after.len() || data.len() > MAX_HISTORY_BYTES {
            return splice_frames(before, after);
        }
        let mut chunks = splice_frames("", &data)?;
        let base = digest(before);
        for chunk in &mut chunks {
            chunk.base = base.clone();
            chunk.end = before.len();
            chunk.patch = true;
        }
        return Ok(chunks);
    }
    splice_frames(before, after)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    path: Vec<String>,
    value: Option<serde_json::Value>,
    remove: bool,
}

fn diff(
    old: &serde_json::Value,
    new: &serde_json::Value,
    path: &mut Vec<String>,
    edits: &mut Vec<Edit>,
) {
    use serde_json::Value;
    if old == new {
        return;
    }
    match (old, new) {
        (Value::Object(a), Value::Object(b)) => {
            for (key, value) in b {
                path.push(key.clone());
                if let Some(previous) = a.get(key) {
                    diff(previous, value, path, edits);
                } else {
                    edits.push(Edit {
                        path: path.clone(),
                        value: Some(value.clone()),
                        remove: false,
                    });
                }
                path.pop();
            }
            for key in a.keys().filter(|key| !b.contains_key(*key)) {
                let mut path = path.clone();
                path.push(key.clone());
                edits.push(Edit {
                    path,
                    value: None,
                    remove: true,
                });
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for (index, value) in b.iter().enumerate() {
                path.push(index.to_string());
                if let Some(previous) = a.get(index) {
                    diff(previous, value, path, edits);
                } else {
                    edits.push(Edit {
                        path: path.clone(),
                        value: Some(value.clone()),
                        remove: false,
                    });
                }
                path.pop();
            }
            for index in (b.len()..a.len()).rev() {
                let mut path = path.clone();
                path.push(index.to_string());
                edits.push(Edit {
                    path,
                    value: None,
                    remove: true,
                });
            }
        }
        _ => edits.push(Edit {
            path: path.clone(),
            value: Some(new.clone()),
            remove: false,
        }),
    }
}

fn apply_edits(text: &str, data: &str) -> anyhow::Result<String> {
    use serde_json::Value;
    let mut root: Value = serde_json::from_str(text)?;
    let edits: Vec<Edit> = serde_json::from_str(data)?;
    for edit in edits {
        let Some((key, parents)) = edit.path.split_last() else {
            ensure!(!edit.remove, "Cannot remove history root");
            root = edit.value.unwrap_or(Value::Null);
            continue;
        };
        let mut parent = &mut root;
        for segment in parents {
            parent = match parent {
                Value::Array(values) => values.get_mut(segment.parse::<usize>()?),
                Value::Object(values) => values.get_mut(segment),
                _ => None,
            }
            .ok_or_else(|| anyhow::anyhow!("Invalid history patch path"))?;
        }
        match parent {
            Value::Object(values) => {
                if edit.remove {
                    ensure!(values.remove(key).is_some(), "Missing history field");
                } else {
                    values.insert(key.clone(), edit.value.unwrap_or(Value::Null));
                }
            }
            Value::Array(values) => {
                let index = key.parse::<usize>()?;
                if edit.remove {
                    ensure!(index < values.len(), "Invalid history removal");
                    values.remove(index);
                } else if index == values.len() {
                    values.push(edit.value.unwrap_or(Value::Null));
                } else {
                    ensure!(index < values.len(), "Invalid history index");
                    values[index] = edit.value.unwrap_or(Value::Null);
                }
            }
            _ => anyhow::bail!("Invalid history patch parent"),
        }
    }
    let text = serde_json::to_string(&root)?;
    ensure!(
        text.len() <= MAX_HISTORY_BYTES,
        "Remote history exceeds assembly limit"
    );
    Ok(text)
}

fn splice_frames(before: &str, after: &str) -> anyhow::Result<Vec<Frame>> {
    let mut start = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !before.is_char_boundary(start) || !after.is_char_boundary(start) {
        start -= 1;
    }
    let mut suffix = before[start..]
        .bytes()
        .rev()
        .zip(after[start..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !before.is_char_boundary(before.len() - suffix)
        || !after.is_char_boundary(after.len() - suffix)
    {
        suffix -= 1;
    }
    let end = before.len() - suffix;
    let replacement = &after[start..after.len() - suffix];
    let base = digest(before);
    let mut result = Vec::new();
    let mut offset = 0;
    loop {
        let mut next = (offset + CHUNK).min(replacement.len());
        while !replacement.is_char_boundary(next) {
            next -= 1;
        }
        result.push(Frame {
            base: base.clone(),
            start,
            end,
            offset,
            data: replacement[offset..next].into(),
            done: next == replacement.len(),
            patch: false,
            metadata: None,
        });
        offset = next;
        if offset == replacement.len() {
            break;
        }
    }
    Ok(result)
}

#[derive(Default)]
pub(crate) struct Assembly {
    text: String,
    pending: Option<(String, usize, usize, bool, String)>,
}
impl Assembly {
    pub(crate) fn text(&self) -> &str {
        &self.text
    }
    pub(crate) fn apply(&mut self, frame: Frame) -> anyhow::Result<bool> {
        if self.pending.is_none() {
            ensure!(
                frame.offset == 0 && frame.base == digest(&self.text),
                "Remote history base mismatch"
            );
            ensure!(
                frame.start <= frame.end
                    && self.text.is_char_boundary(frame.start)
                    && self.text.is_char_boundary(frame.end),
                "Invalid remote history splice"
            );
            self.pending = Some((
                frame.base.clone(),
                frame.start,
                frame.end,
                frame.patch,
                String::new(),
            ));
        }
        let (base, start, end, patch, data) = self.pending.as_mut().unwrap();
        ensure!(
            *base == frame.base
                && *start == frame.start
                && *end == frame.end
                && *patch == frame.patch
                && data.len() == frame.offset,
            "Out of order remote history chunk"
        );
        ensure!(
            self.text.len() - (*end - *start) + data.len() + frame.data.len() <= MAX_HISTORY_BYTES,
            "Remote history exceeds assembly limit"
        );
        data.push_str(&frame.data);
        if frame.done {
            let (_, start, end, patch, data) = self.pending.take().unwrap();
            if patch {
                self.text = apply_edits(&self.text, &data)?;
            } else {
                self.text.replace_range(start..end, &data);
            }
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_image_attachment_accepts_only_canonical_relative_image_routes() {
        let session = SessionId::new("chat:device_1");
        let good = format!(
            "{ATTACHMENT_PREFIX}{}/attachments/15/tool_images/1",
            session.as_str()
        );
        let image = ImageAttachment::parse(&session, &good, "image/webp").unwrap();
        assert_eq!((image.message, image.index, image.tool), (15, 1, true));
        for bad in [
            good.replace("./", "/"),
            good.replace("./", "https://elsewhere/"),
            good.replace("./", "//elsewhere/"),
            good.replace("chat:device_1", "other"),
            good.replace("chat:device_1", "chat:device_1other"),
            good.replace("chat:device_1", "chat%3Adevice_1"),
            good.replace("/15/", "/../"),
            good.replace("/15/", "/%31%35/"),
            good.replace("/15/", "/0015/"),
            good.replace("/15/", "/+15/"),
            good.replace("/15/", "//"),
            good.replace("tool_images", "tool_files"),
            good.replace("tool_images", "tool_images\\.."),
            format!("{good}/"),
            format!("{good}?query"),
            format!("{good}#fragment"),
            format!("{good}0{}", "0".repeat(32)),
        ] {
            assert!(
                ImageAttachment::parse(&session, &bad, "image/webp").is_none(),
                "accepted {bad}"
            );
        }
        assert!(ImageAttachment::parse(&session, &good, "image/svg+xml").is_none());
        assert!(
            ImageAttachment::parse(
                &SessionId::new("../bad"),
                &format!("{ATTACHMENT_PREFIX}../bad/attachments/15/images/0"),
                "image/png"
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn remote_image_fetch_authenticates_and_enforces_stream_and_media_limits() {
        use axum::{
            body::{Body, Bytes},
            http::{HeaderMap, StatusCode},
            response::IntoResponse,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}/kodrik/", listener.local_addr().unwrap());
        let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tally = requests.clone();
        let app = axum::Router::new().route(
            "/kodrik/api/remote/chat/sessions/chat/attachments/2/images/{index}",
            axum::routing::get(
                move |headers: HeaderMap,
                      axum::extract::Path(index): axum::extract::Path<usize>| {
                    let tally = tally.clone();
                    async move {
                        tally.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        assert_eq!(headers["authorization"], "Bearer fixture");
                        let png = crate::agent::image::tests::sample(image::ImageFormat::Png);
                        match index {
                            0 | 1 => ([("content-type", "image/png")], png).into_response(),
                            2 => (
                                [("content-type", "image/png")],
                                Body::from_stream(futures::stream::iter([
                                    Ok::<_, std::io::Error>(Bytes::from(vec![0; 31])),
                                    Ok(Bytes::from(png)),
                                ])),
                            )
                                .into_response(),
                            3 => ([("content-type", "image/jpeg")], png).into_response(),
                            4 => (
                                StatusCode::TEMPORARY_REDIRECT,
                                [(
                                    "location",
                                    "/kodrik/api/remote/chat/sessions/chat/attachments/2/images/0",
                                )],
                            )
                                .into_response(),
                            5 => ([("content-type", "image/png")], b"bad image".as_slice())
                                .into_response(),
                            _ => StatusCode::NOT_FOUND.into_response(),
                        }
                    }
                },
            ),
        );
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let config = RemoteConfig {
            server: server.parse().unwrap(),
            credential: Some(super::super::client::Credential {
                token: "fixture".into(),
                device_id: uuid::Uuid::new_v4(),
            }),
            credential_file: Default::default(),
            label: "test".into(),
            allow_shell: false,
            skills: vec![],
            config_file: None,
            mcp: Default::default(),
            optional_mcp: vec![],
        };
        let client = ImageClient::new(&config).unwrap();
        let session = SessionId::new("chat");
        let key = |index| {
            ImageAttachment::parse(
                &session,
                &format!("{ATTACHMENT_PREFIX}chat/attachments/2/images/{index}"),
                "image/png",
            )
            .unwrap()
        };
        let image = client.fetch(&session, key(0), 1024).await.unwrap();
        assert_eq!((image.width, image.height), (2, 3));
        for (index, budget) in [(1, 32), (2, 32), (3, 1024), (4, 1024), (5, 1024), (6, 1024)] {
            assert!(
                client.fetch(&session, key(index), budget).await.is_err(),
                "accepted attachment {index}"
            );
        }
        assert_eq!(requests.load(std::sync::atomic::Ordering::Relaxed), 7);
        task.abort();
    }

    #[test]
    fn incremental_history_retains_large_groups_and_sends_only_new_content() {
        let original = format!(
            "{{\"messages\":[\"{}\"],\"run\":0}}",
            "history 🌍".repeat(30000)
        );
        let updated = original.replace("],\"run\":0", ",\"new work\"],\"run\":1");
        let mut receiver = Assembly::default();
        for frame in frames("", &original).unwrap() {
            receiver.apply(frame).unwrap();
        }
        assert_eq!(receiver.text(), original);
        let changes = frames(&original, &updated).unwrap();
        assert!(serde_json::to_vec(&changes).unwrap().len() < 1024);
        for frame in changes {
            receiver.apply(frame).unwrap();
        }
        assert_eq!(receiver.text(), updated);
    }

    #[test]
    fn incremental_history_handles_utf8_replacement_deletion_and_empty_updates() {
        for (before, after) in [
            ("abc🌍end", "abc🌎end"),
            ("long history", "short"),
            ("same", "same"),
            ("text", ""),
        ] {
            let mut receiver = Assembly::default();
            for frame in frames("", before).unwrap() {
                receiver.apply(frame).unwrap();
            }
            for frame in frames(before, after).unwrap() {
                receiver.apply(frame).unwrap();
            }
            assert_eq!(receiver.text(), after);
        }
    }

    #[test]
    fn incremental_history_rejects_wrong_base_and_out_of_order_chunks() {
        let mut receiver = Assembly::default();
        let wrong = frames("unknown base", "changed").unwrap().remove(0);
        assert!(receiver.apply(wrong).is_err());
        let large = "🌍".repeat(40000);
        let chunks = frames("", &large).unwrap();
        assert!(chunks.len() > 1);
        assert!(receiver.apply(chunks[1].clone()).is_err());
        assert_eq!(receiver.text(), "");
    }

    #[test]
    fn separate_history_changes_do_not_resend_unchanged_middle() {
        let old = serde_json::json!([{"state":"pending"},{"text":"unchanged".repeat(200000)}]);
        let mut new = old.clone();
        new[0]["state"] = serde_json::json!("done");
        new.as_array_mut()
            .unwrap()
            .push(serde_json::json!({"text":"new"}));
        let before = old.to_string();
        let after = new.to_string();
        let mut receiver = Assembly::default();
        for frame in frames("", &before).unwrap() {
            receiver.apply(frame).unwrap();
        }
        let updates = frames(&before, &after).unwrap();
        assert!(serde_json::to_vec(&updates).unwrap().len() < 1024);
        for frame in updates {
            receiver.apply(frame).unwrap();
        }
        assert_eq!(receiver.text(), after);
        for frame in frames(&after, "[]").unwrap() {
            receiver.apply(frame).unwrap();
        }
        assert_eq!(receiver.text(), "[]");
    }

    #[test]
    fn incomplete_update_does_not_replace_visible_history() {
        let mut receiver = Assembly::default();
        for frame in frames("", "visible").unwrap() {
            receiver.apply(frame).unwrap();
        }
        let large = "updated 🌍".repeat(10000);
        let chunks = frames("visible", &large).unwrap();
        assert!(!receiver.apply(chunks[0].clone()).unwrap());
        assert_eq!(receiver.text(), "visible");
        let mut reconnected = Assembly::default();
        for frame in frames("", &large).unwrap() {
            reconnected.apply(frame).unwrap();
        }
        assert_eq!(reconnected.text(), large);
    }

    #[test]
    fn assembly_rejects_invalid_offsets_without_panicking() {
        for (start, end) in [(1, 100), (2, 1), (usize::MAX, usize::MAX)] {
            let mut receiver = Assembly::default();
            let mut frame = frames("", "data").unwrap().remove(0);
            frame.start = start;
            frame.end = end;
            assert!(receiver.apply(frame).is_err());
            assert_eq!(receiver.text(), "");
        }
    }
}
