//! Pages of one workspace. `/w/<id>/…` is the same app as `/…` with that
//! workspace current; the plain paths show the default workspace. The
//! prefix is taken off before the app sees the request, and put back on
//! the app's redirects to its own pages, so a change made on a workspace's
//! page comes back to that workspace's page.

use axum::{
    Router,
    extract::Request,
    http::{HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::any,
};
use tower::ServiceExt;

/// The workspace the address names (`/w/<id>/…`); absent on plain paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope(pub String);

/// The pages that belong to a workspace's address. Redirects to these from
/// a workspace's page stay in that workspace.
const PAGES: &[&str] = &[
    "", "activity", "history", "devices", "agents", "sounds", "settings",
];

/// `app`, also served under `/w/<id>`.
pub fn scoped(app: Router) -> Router {
    let inner = app.clone();
    let handler = move |request: Request| dispatch(inner.clone(), request);
    app.route("/w/{slug}", any(handler.clone()))
        .route("/w/{slug}/", any(handler.clone()))
        .route("/w/{slug}/{*rest}", any(handler))
}

async fn dispatch(inner: Router, mut request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let after = &path["/w/".len()..];
    let (slug, rest) = match after.split_once('/') {
        Some((slug, rest)) => (slug.to_owned(), format!("/{rest}")),
        None => (after.to_owned(), "/".to_owned()),
    };
    if rest.starts_with("/w/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let target = match request.uri().query() {
        Some(query) => format!("{rest}?{query}"),
        None => rest,
    };
    let Ok(uri) = target.parse() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    *request.uri_mut() = uri;
    request.extensions_mut().insert(Scope(slug.clone()));
    let mut response = match inner.oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    };
    for name in [
        header::LOCATION,
        HeaderName::from_static("hx-location"),
        HeaderName::from_static("hx-redirect"),
    ] {
        let Some(location) = response.headers().get(&name).and_then(|v| v.to_str().ok()) else {
            continue;
        };
        if let Some(moved) = prefixed(&slug, location)
            && let Ok(value) = HeaderValue::from_str(&moved)
        {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

/// `location` within workspace `slug`, when it is one of the workspace's
/// pages; other addresses (sign-in, static files) are left alone.
pub fn prefixed(slug: &str, location: &str) -> Option<String> {
    let rest = location.strip_prefix('/')?;
    if rest.starts_with('/') {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if !PAGES.contains(&&rest[..end]) {
        return None;
    }
    Some(if end == 0 {
        format!("/w/{slug}{rest}")
    } else {
        format!("/w/{slug}/{rest}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A change on a workspace's page comes back to that workspace's page;
    /// addresses outside the workspace's pages stay as they are.
    #[test]
    fn redirects_to_the_pages_stay_in_the_workspace() {
        assert_eq!(prefixed("lab", "/").as_deref(), Some("/w/lab"));
        assert_eq!(
            prefixed("lab", "/?connect=1").as_deref(),
            Some("/w/lab?connect=1")
        );
        assert_eq!(
            prefixed("lab", "/devices?open=dlg-iphone").as_deref(),
            Some("/w/lab/devices?open=dlg-iphone")
        );
        assert_eq!(
            prefixed("lab", "/settings#engines").as_deref(),
            Some("/w/lab/settings#engines")
        );
        assert_eq!(prefixed("lab", "/login?next=/devices"), None);
        assert_eq!(prefixed("lab", "/static/app.css"), None);
        assert_eq!(prefixed("lab", "//example.com/devices"), None);
        assert_eq!(prefixed("lab", "https://example.com/"), None);
    }
}
