use super::{error, Result};

pub(crate) fn http() -> crate::db::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}
pub(crate) fn encode(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}
pub(crate) async fn bytes(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let mut result = vec![];
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| error(502, "Connector request outcome is uncertain."))?
    {
        if result.len() + chunk.len() > limit {
            return Err(error(413, "Connector response exceeds limit"));
        }
        result.extend_from_slice(&chunk);
    }
    Ok(result)
}
