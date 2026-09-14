use mimir_plugin_sdk::CallContext;
use std::io::Write as _;
use url::{Position, Url};
use wasip3::http::{client, types as http};

pub(super) async fn download(
    context: &CallContext,
    url: &str,
    path: &str,
    mut progress: impl FnMut(u64, u64) -> Result<(), String>,
) -> Result<u64, String> {
    let url = Url::parse(url).map_err(|error| error.to_string())?;
    let scheme = match url.scheme() {
        "http" => http::Scheme::Http,
        "https" => http::Scheme::Https,
        _ => return Err("Use an HTTP or HTTPS download URL.".into()),
    };
    let headers =
        http::Fields::from_list(&[("user-agent".into(), b"Mimir-Catalog-Example".to_vec())])
            .map_err(|error| format!("HTTP headers: {error:?}"))?;
    let (trailers, trailers_result) = wasip3::wit_future::new(|| Ok(None));
    drop(trailers);
    let (request, sent) = http::Request::new(headers, None, trailers_result, None);
    request
        .set_scheme(Some(&scheme))
        .map_err(|()| "Invalid scheme")?;
    request
        .set_authority(Some(&url[Position::BeforeHost..Position::AfterPort]))
        .map_err(|()| "Invalid host")?;
    request
        .set_path_with_query(Some(&url[Position::BeforePath..Position::AfterQuery]))
        .map_err(|()| "Invalid path")?;
    let response = client::send(request)
        .await
        .map_err(|error| format!("HTTP request: {error:?}"))?;
    if !(200..300).contains(&response.get_status_code()) {
        return Err(format!(
            "HTTP {}. Choose a direct download URL in Settings.",
            response.get_status_code()
        ));
    }
    let total = response
        .get_headers()
        .get("content-length")
        .first()
        .and_then(|value| std::str::from_utf8(value).ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let (received, result) = wasip3::wit_future::new(|| Ok(()));
    drop(received);
    let (mut stream, completion) = http::Response::consume_body(response, result);
    let mut file = std::fs::File::create(path).map_err(|error| format!("{path}: {error}"))?;
    let mut bytes = 0;
    let mut last_refresh = wasip3::clocks::monotonic_clock::now();
    progress(0, total)?;
    loop {
        if context.is_cancelled() {
            return Err("Cancelled".into());
        }
        let (status, chunk) = stream.read(Vec::with_capacity(16 * 1024)).await;
        file.write_all(&chunk).map_err(|error| error.to_string())?;
        bytes += chunk.len() as u64;
        let now = wasip3::clocks::monotonic_clock::now();
        if now.saturating_sub(last_refresh) >= 100_000_000 {
            progress(bytes, total)?;
            last_refresh = now;
        }
        match status {
            mimir_plugin_sdk::wit_bindgen::StreamResult::Complete(_) => {}
            mimir_plugin_sdk::wit_bindgen::StreamResult::Dropped => break,
            mimir_plugin_sdk::wit_bindgen::StreamResult::Cancelled => {
                return Err("HTTP body cancelled".into());
            }
        }
    }
    completion
        .await
        .map_err(|error| format!("HTTP body: {error:?}"))?;
    drop(stream);
    sent.await
        .map_err(|error| format!("HTTP send: {error:?}"))?;
    progress(bytes, total)?;
    Ok(bytes)
}
