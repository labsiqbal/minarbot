//! Moving files between the browser and Minarbot: attachment uploads that
//! resume after a lost reply, copies of panel files into a conversation,
//! workspace downloads, and requests that outlive the page.

use std::time::Duration;

use leptos::leptos_dom::helpers::set_timeout;
use serde::Serialize;
use serde_json::Value;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, Headers, RequestInit};

use crate::api::{answer_json, Failure};
use crate::net;

const MAX_FILE_SIZE: f64 = 10.0 * 1024.0 * 1024.0;
const RETRY_ORIGINAL: &str = "Select original file to retry pending upload.";
const UPLOAD_FAILED: &str = "Upload failed.";
const COPY_FAILED: &str = "File could not load. Try again.";
const DOWNLOAD_FAILED: &str = "Download failed. Try again.";
const DELETE_FAILED: &str = "File could not be deleted. Try again.";
const DOWNLOAD_INTERRUPTED: &str = "Download interrupted. Check the connection and try again.";

/// Why files of these `sizes` cannot join `attached` ones on a message.
pub(super) fn upload_limit_error(sizes: &[f64], attached: usize) -> Option<&'static str> {
    if sizes.len() + attached > 4 {
        return Some("Up to four attachments per message.");
    }
    if sizes.iter().any(|size| *size > MAX_FILE_SIZE) {
        return Some("Maximum file size is 10 MiB.");
    }
    None
}

/// An upload kept in local storage until the server confirms it. Picking
/// the same file again after a lost reply sends it under the same ID, so the
/// server stores it once.
#[derive(Serialize)]
struct Pending<'a> {
    id: &'a str,
    name: &'a str,
    size: u64,
    digest: &'a str,
}

fn pending_id(id: &str) -> bool {
    id.len() == 36
        && id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

/// The ID of the pending upload in `raw` that this file resumes, or `None`
/// when nothing is pending. While one file is pending, no other file can
/// upload to the same conversation. `Err(None)`: the record is not JSON.
fn resume(
    raw: Option<&str>,
    name: &str,
    size: f64,
    digest: &str,
) -> Result<Option<String>, Option<&'static str>> {
    let Some(raw) = raw else { return Ok(None) };
    let pending = serde_json::from_str::<Value>(raw).map_err(|_| None)?;
    let same = pending["name"].as_str() == Some(name)
        && pending["size"].as_f64() == Some(size)
        && pending["digest"].as_str() == Some(digest);
    match pending["id"].as_str() {
        Some(id) if same && pending_id(id) => Ok(Some(id.to_owned())),
        _ => Err(Some(RETRY_ORIGINAL)),
    }
}

/// Whether a failed upload drops its pending record: only a refusal that
/// retrying cannot change does. A lost connection, a server error and a
/// conflict (409) keep it, so the same file can be picked again.
fn clears_pending(failure: &Failure) -> bool {
    failure
        .status()
        .is_some_and(|status| status < 500 && status != 409)
}

/// What a rejected browser call says: an `Error`'s message, or the value.
fn js_message(error: &JsValue, fallback: &str) -> String {
    match error.dyn_ref::<js_sys::Error>() {
        Some(error) => error.message().into(),
        None => error.as_string().unwrap_or_else(|| fallback.to_owned()),
    }
}

fn fetch(path: &str, init: Option<&RequestInit>) -> Option<js_sys::Promise> {
    let window = web_sys::window()?;
    Some(match init {
        Some(init) => window.fetch_with_str_and_init(path, init),
        None => window.fetch_with_str(path),
    })
}

async fn sha256_hex(file: &Blob) -> Option<String> {
    let bytes = JsFuture::from(file.array_buffer()).await.ok()?;
    let crypto = web_sys::window()?.crypto().ok()?;
    let digest = crypto
        .subtle()
        .digest_with_str_and_buffer_source("SHA-256", bytes.unchecked_ref())
        .ok()?;
    let digest = JsFuture::from(digest).await.ok()?;
    Some(
        js_sys::Uint8Array::new(&digest)
            .to_vec()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

/// Uploads `file` as `name` to a conversation's files endpoint `path` and
/// returns its ID. `Err(None)`: the browser could not read the file or keep
/// the pending record, and the caller says what failed.
pub(super) async fn upload(path: &str, name: &str, file: &Blob) -> Result<String, Option<String>> {
    if let Some(problem) = upload_limit_error(&[file.size()], 0) {
        return Err(Some(problem.to_owned()));
    }
    let key = format!("minarbot:upload:{path}");
    let digest = sha256_hex(file).await.ok_or(None)?;
    let window = web_sys::window().ok_or(None)?;
    // Kept until the server confirms, across a closed tab too.
    let storage = window.local_storage().ok().flatten().ok_or(None)?;
    let raw = storage.get_item(&key).map_err(|_| None)?;
    let resumed = resume(raw.as_deref(), name, file.size(), &digest)
        .map_err(|problem| problem.map(str::to_owned))?;
    let (id, record) = match (resumed, raw) {
        (Some(id), Some(raw)) => (id, raw),
        _ => {
            let id = window.crypto().map_err(|_| None)?.random_uuid();
            let pending = Pending {
                id: &id,
                name,
                size: file.size() as u64,
                digest: &digest,
            };
            let record = serde_json::to_string(&pending).map_err(|_| None)?;
            (id, record)
        }
    };
    storage.set_item(&key, &record).map_err(|_| None)?;
    super::leftovers::noted(&key);
    match send(path, &id, name, file).await {
        Ok(()) => {
            let _ = storage.remove_item(&key);
            Ok(id)
        }
        Err(failure) => {
            if clears_pending(&failure) {
                let _ = storage.remove_item(&key);
            }
            Err(Some(failure.message()))
        }
    }
}

async fn send(path: &str, id: &str, name: &str, file: &Blob) -> Result<(), Failure> {
    let failed = |error: JsValue| Failure::Other(js_message(&error, UPLOAD_FAILED));
    let headers = Headers::new().map_err(failed)?;
    headers
        .append("Content-Type", "application/octet-stream")
        .map_err(failed)?;
    let encoded = String::from(js_sys::encode_uri_component(name));
    headers.append("X-File-Name", &encoded).map_err(failed)?;
    let init = RequestInit::new();
    init.set_method("POST");
    init.set_headers(&headers);
    init.set_body(file);
    let request =
        web_sys::Request::new_with_str_and_init(&format!("{path}/{id}"), &init).map_err(failed)?;
    let answer = net::send(request, net::upload(file.size()), None).await;
    let receipt = answer_json(answer, UPLOAD_FAILED)?;
    if receipt["id"].as_str() != Some(id) {
        return Err(Failure::Other(
            "Upload receipt does not match pending file.".to_owned(),
        ));
    }
    Ok(())
}

/// Copies the panel file at `source` into the conversation files at `base`
/// as `name`, and returns the copy's ID.
pub(super) async fn copy_panel_file(
    base: &str,
    source: &str,
    name: &str,
) -> Result<String, String> {
    let request = web_sys::Request::new_with_str(source).map_err(|_| COPY_FAILED)?;
    let answer = net::send(request, net::READ, None)
        .await
        .map_err(|lost| net::message(lost).to_owned())?;
    if !answer.ok() {
        return Err(COPY_FAILED.into());
    }
    let blob = blob(&answer.body).map_err(|_| COPY_FAILED)?;
    upload(base, name, &blob)
        .await
        .map_err(|problem| problem.unwrap_or_else(|| COPY_FAILED.into()))
}

/// Deletes the conversation file at `path`.
pub(super) async fn delete_file(path: &str) -> Result<(), String> {
    let init = RequestInit::new();
    init.set_method("DELETE");
    let request = web_sys::Request::new_with_str_and_init(path, &init)
        .map_err(|_| DELETE_FAILED.to_owned())?;
    let answer = net::send(request, net::WRITE, None)
        .await
        .map_err(|lost| net::message(lost).to_owned())?;
    if answer.ok() {
        return Ok(());
    }
    let failure = answer_json(Ok(answer), DELETE_FAILED).err();
    Err(failure.map_or_else(|| DELETE_FAILED.into(), Failure::message))
}

/// A blob of `bytes`.
fn blob(bytes: &[u8]) -> Result<Blob, JsValue> {
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    Blob::new_with_u8_array_sequence(&parts)
}

/// What a failed workspace download says.
fn download_error(error: &JsValue) -> String {
    error
        .dyn_ref::<js_sys::Error>()
        .map_or_else(|| DOWNLOAD_FAILED.into(), |error| error.message().into())
}

/// Downloads the workspace file at `path` and saves it as `name`. A large
/// file may take long on a slow link; only silence ends it.
pub(super) async fn download_workspace(path: &str, name: &str) -> Result<(), String> {
    let request = web_sys::Request::new_with_str(path).map_err(|error| download_error(&error))?;
    let answer = net::send(request, net::READ, None)
        .await
        .map_err(|lost| match lost {
            net::Lost::Connection => DOWNLOAD_INTERRUPTED.to_owned(),
            net::Lost::Late => net::message(lost).to_owned(),
        })?;
    if !answer.ok() {
        let failure = answer_json(Ok(answer), DOWNLOAD_FAILED).err();
        return Err(failure.map_or_else(|| DOWNLOAD_FAILED.into(), Failure::message));
    }
    let blob = blob(&answer.body).map_err(|error| download_error(&error))?;
    download_blob(&blob, name).map_err(|error| download_error(&error))
}

/// Saves `blob` as the file `name` through a temporary download link. The
/// object URL lives one more second so the browser can start the download.
pub(crate) fn download_blob(blob: &Blob, name: &str) -> Result<(), JsValue> {
    let url = web_sys::Url::create_object_url_with_blob(blob)?;
    let document = leptos::prelude::document();
    let link = document
        .create_element("a")?
        .dyn_into::<web_sys::HtmlAnchorElement>()?;
    link.set_href(&url);
    link.set_download(name);
    let saved = match document.body() {
        Some(body) => body.append_with_node_1(&link).map(|()| link.click()),
        None => Err(js_sys::TypeError::new("document.body is null").into()),
    };
    link.remove();
    set_timeout(
        move || {
            let _ = web_sys::Url::revoke_object_url(&url);
        },
        Duration::from_secs(1),
    );
    saved
}

/// Posts JSON `body` to `path` in a request the browser finishes even while
/// the page unloads. Start the request synchronously, before navigation.
pub(super) fn post_keepalive(path: &str, body: &str, complete: impl FnOnce(bool) + 'static) {
    let init = RequestInit::new();
    init.set_method("POST");
    if let Ok(headers) = Headers::new() {
        let _ = headers.append("Content-Type", "application/json");
        init.set_headers(&headers);
    }
    init.set_body(&JsValue::from_str(body));
    let _ = js_sys::Reflect::set(&init, &"keepalive".into(), &JsValue::TRUE);
    if let Some(request) = fetch(path, Some(&init)) {
        leptos::task::spawn_local(async move {
            let saved = JsFuture::from(request)
                .await
                .ok()
                .and_then(|value| value.dyn_into::<web_sys::Response>().ok())
                .is_some_and(|response| response.ok() && !response.redirected());
            complete(saved);
        });
    } else {
        complete(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
    const DIGEST: &str = "2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae";

    /// Each case is what the script adapter's `uploadLimitError` returned.
    #[test]
    fn upload_limit_matches_the_script_adapter() -> Result<(), String> {
        let mib = 1024.0 * 1024.0;
        let cases: [(&[f64], usize, Option<&str>); 7] = [
            (&[1.0], 0, None),
            (&[10.0 * mib], 3, None),
            (&[10.0 * mib + 1.0], 0, Some("Maximum file size is 10 MiB.")),
            (&[1.0; 4], 0, None),
            (&[1.0; 2], 3, Some("Up to four attachments per message.")),
            (
                &[20.0 * mib; 5],
                0,
                Some("Up to four attachments per message."),
            ),
            (&[], 5, Some("Up to four attachments per message.")),
        ];
        for (sizes, attached, expected) in cases {
            let actual = upload_limit_error(sizes, attached);
            if actual != expected {
                return Err(format!("{sizes:?} + {attached}: {actual:?}"));
            }
        }
        Ok(())
    }

    #[test]
    fn pending_record_has_the_script_adapter_shape() -> Result<(), String> {
        let pending = Pending {
            id: ID,
            name: "a \"quoted\" name.txt",
            size: 3,
            digest: DIGEST,
        };
        let raw = serde_json::to_string(&pending).map_err(|error| error.to_string())?;
        let expected = format!(
            r#"{{"id":"{ID}","name":"a \"quoted\" name.txt","size":3,"digest":"{DIGEST}"}}"#
        );
        if raw != expected {
            return Err(raw);
        }
        let resumed = resume(Some(&raw), "a \"quoted\" name.txt", 3.0, DIGEST);
        if resumed != Ok(Some(ID.to_owned())) {
            return Err(format!("{resumed:?}"));
        }
        Ok(())
    }

    /// Each case is whether the script adapter's `upload` resumed, started
    /// afresh, or refused for the stored record and the picked file.
    #[test]
    fn pending_record_validation_matches_the_script_adapter() -> Result<(), String> {
        let record = |id: &str, name: &str, size: &str, digest: &str| {
            format!(r#"{{"id":{id},"name":{name},"size":{size},"digest":{digest}}}"#)
        };
        let quoted = |text: &str| format!("\"{text}\"");
        let (id, name, digest) = (quoted(ID), quoted("a.txt"), quoted(DIGEST));
        let upper = quoted(&ID.to_uppercase());
        let resumed = |id: &str| Ok(Some(id.to_owned()));
        let refused = || Err(Some(RETRY_ORIGINAL));
        let cases = [
            (None, Ok(None)),
            (Some(record(&id, &name, "3", &digest)), resumed(ID)),
            (Some(record(&id, &name, "3.0", &digest)), resumed(ID)),
            (
                Some(record(&upper, &name, "3", &digest)),
                resumed(&ID.to_uppercase()),
            ),
            (
                Some(record(
                    r#""------------------------------------""#,
                    &name,
                    "3",
                    &digest,
                )),
                resumed("------------------------------------"),
            ),
            (Some(record(&id, &quoted("b.txt"), "3", &digest)), refused()),
            (Some(record(&id, &name, "4", &digest)), refused()),
            (Some(record(&id, &name, "\"3\"", &digest)), refused()),
            (Some(record(&id, &name, "3", &quoted("ab"))), refused()),
            (
                Some(record(&quoted("not-an-id"), &name, "3", &digest)),
                refused(),
            ),
            (
                Some(record(&quoted(&format!("{ID}0")), &name, "3", &digest)),
                refused(),
            ),
            (Some(record("7", &name, "3", &digest)), refused()),
            (
                Some(format!(r#"{{"name":{name},"size":3,"digest":{digest}}}"#)),
                refused(),
            ),
            (Some("null".into()), refused()),
            (Some("0".into()), refused()),
            (Some("[]".into()), refused()),
            (Some(quoted(ID)), refused()),
            (Some("{".into()), Err(None)),
            (Some(String::new()), Err(None)),
        ];
        for (raw, expected) in cases {
            let actual = resume(raw.as_deref(), "a.txt", 3.0, DIGEST);
            if actual != expected {
                return Err(format!("{raw:?}: {actual:?}"));
            }
        }
        Ok(())
    }

    /// The script adapter cleared the record on an `HttpError` below 500
    /// other than 409, and kept it on any other failure.
    #[test]
    fn only_final_refusals_clear_the_pending_record() -> Result<(), String> {
        let http = |status| {
            Failure::Http(crate::api::HttpError {
                status,
                message: String::new(),
            })
        };
        let cases = [
            (http(400), true),
            (http(403), true),
            (http(413), true),
            (http(404), true),
            (http(409), false),
            (http(500), false),
            (http(503), false),
            (Failure::Other("Failed to fetch".into()), false),
            (Failure::Other(RETRY_ORIGINAL.into()), false),
        ];
        for (failure, expected) in cases {
            if clears_pending(&failure) != expected {
                return Err(format!("{failure:?}"));
            }
        }
        Ok(())
    }
}
