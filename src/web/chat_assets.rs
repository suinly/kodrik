use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use std::path::Path;

include!(concat!(env!("OUT_DIR"), "/chat-assets.rs"));

fn asset(path: &str) -> Option<&'static [u8]> {
    ASSETS
        .iter()
        .find_map(|&(name, bytes)| (Path::new(name) == Path::new(path)).then_some(bytes))
}

pub(crate) fn available() -> bool {
    asset("index.html").is_some()
}

pub(super) fn index(prefix: &str) -> Response {
    let mut response = page(prefix, "");
    if let Some(policy) = response
        .headers_mut()
        .get_mut(header::CONTENT_SECURITY_POLICY)
    {
        let value = policy.to_str().unwrap().replace(
            "frame-ancestors 'none'",
            "frame-ancestors chrome-extension://iiajbdommloibgimhfmoojnhknbaklih",
        );
        *policy = value.parse().unwrap();
    }
    response
}

pub(super) fn home(prefix: &str, logged_in: bool) -> Response {
    let data = serde_json::json!({"prefix":prefix,"loggedIn":logged_in})
        .to_string()
        .replace('<', "\\u003c");
    page(
        prefix,
        &format!("<script id=\"kodrik-home\" type=\"application/json\">{data}</script>"),
    )
}

pub(super) fn login(prefix: &str, return_to: &str, error: &str) -> Response {
    let data = serde_json::json!({"returnTo":return_to,"error":error})
        .to_string()
        .replace('<', "\\u003c");
    page(
        prefix,
        &format!("<script id=\"kodrik-login\" type=\"application/json\">{data}</script>"),
    )
}

pub(super) fn document(settings: &super::Settings, slug: &str) -> anyhow::Result<Response> {
    let url = settings.url(&format!("pages/{slug}/document.json"))?;
    let data=serde_json::json!({"url":url,"chatUrl":settings.url("app/chat")?,
        "loginUrl":settings.url(&format!("auth/login?return_to={}pages/{slug}/",settings.prefix()))?})
        .to_string().replace('<',"\\u003c");
    Ok(page(
        settings.prefix(),
        &format!("<script id=\"kodrik-document\" type=\"application/json\">{data}</script>"),
    ))
}

fn page(prefix: &str, bootstrap: &str) -> Response {
    let Some(bytes) = asset("index.html") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let config = serde_json::json!({"prefix":prefix})
        .to_string()
        .replace('<', "\\u003c");
    // Client head configuration is compiled once; these URLs need the runtime prefix.
    let links = format!(
        "<link rel=\"manifest\" href=\"{prefix}chat/manifest.webmanifest\">\
         <link rel=\"apple-touch-icon\" sizes=\"180x180\" href=\"{prefix}chat/apple-touch-icon.png\">\
         <link rel=\"icon\" type=\"image/svg+xml\" href=\"{prefix}chat/icon.svg\">"
    );
    let html = String::from_utf8_lossy(bytes)
        .replace("/__kodrik_chat__/", prefix)
        .replace("<head>", &format!("<head>{links}<script id=\"kodrik-config\" type=\"application/json\">{config}</script>{bootstrap}"))
        .replace("<script", &format!("<script nonce=\"{nonce}\""));
    ([
        (header::CONTENT_TYPE, "text/html; charset=utf-8".to_owned()),
        (header::CONTENT_SECURITY_POLICY, format!("default-src 'self'; script-src 'self' 'nonce-{nonce}'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'")),
    ], html).into_response()
}

pub(super) fn response(path: &str) -> Response {
    let Some(bytes) = asset(path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [(header::CONTENT_TYPE, mime_guess::from_path(path).first_or_octet_stream().to_string()),
         (header::CONTENT_SECURITY_POLICY, "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'".into())],
        bytes,
    ).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_embedded_asset_with_mime_and_security_headers() {
        let icon = response("chat/icon.svg");
        assert_eq!(icon.status(), StatusCode::OK);
        assert_eq!(icon.headers()[header::CONTENT_TYPE], "image/svg+xml");
        let csp = icon.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        assert!(csp.contains("frame-ancestors 'none'"));
        assert!(csp.contains("script-src 'self'"));
        for path in ["chat/missing.svg", "chat", "chat/../index.html"] {
            assert_eq!(response(path).status(), StatusCode::NOT_FOUND);
        }
    }

    #[test]
    fn only_chat_html_allows_extension_framing() {
        for (response, allowed) in [
            (super::index("/"), true),
            (super::login("/", "/app/chat", ""), false),
            (super::home("/", true), false),
        ] {
            if response.status() == axum::http::StatusCode::NOT_FOUND {
                panic!("Build frontend assets before testing framing policy");
            }
            let csp = response.headers()[axum::http::header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap();
            assert_eq!(
                csp.contains("frame-ancestors chrome-extension://iiajbdommloibgimhfmoojnhknbaklih"),
                allowed
            );
            assert!(csp.contains("object-src 'none'"));
        }
    }
}
