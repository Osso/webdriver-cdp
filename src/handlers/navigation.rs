use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::cdp::CdpSession;
use crate::error::WebDriverError;
use crate::session_store::SessionStore;

const COMMIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Loader of a `Page.navigate` result that will commit a new document.
/// Errors, downloads and same-document navigations commit nothing.
fn committing_loader_id(result: &Value) -> Option<&str> {
    if result.get("errorText").is_some() {
        return None;
    }
    result.get("loaderId").and_then(|v| v.as_str())
}

fn is_main_frame_commit(event: &Value, loader_id: &str) -> bool {
    if event.get("method").and_then(|m| m.as_str()) != Some("Page.frameNavigated") {
        return false;
    }
    let frame = &event["params"]["frame"];
    frame.get("parentId").is_none() && frame["loaderId"].as_str() == Some(loader_id)
}

async fn main_frame_loader_id(cdp: &CdpSession) -> Result<String, WebDriverError> {
    let tree = cdp.send_command("Page.getFrameTree", json!({})).await?;
    Ok(tree["frameTree"]["frame"]["loaderId"]
        .as_str()
        .unwrap_or("")
        .to_string())
}

/// Waits until the main frame commits `loader_id`.
async fn wait_for_commit(
    cdp: &CdpSession,
    events: &mut broadcast::Receiver<Value>,
    loader_id: &str,
) -> Result<(), WebDriverError> {
    let wait = async {
        loop {
            match events.recv().await {
                Ok(event) if is_main_frame_commit(&event, loader_id) => return Ok(()),
                Ok(_) => {}
                // Missed events may include the commit; read the committed loader instead.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if main_frame_loader_id(cdp).await? == loader_id {
                        return Ok(());
                    }
                }
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(WebDriverError::UnknownError("CDP connection closed".into()));
                }
            }
        }
    };
    tokio::time::timeout(COMMIT_TIMEOUT, wait)
        .await
        .map_err(|_| WebDriverError::Timeout)?
}

fn extract_string_result(result: &Value) -> &str {
    result
        .get("result")
        .and_then(|r| r.get("value"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

/// POST /session/:id/url — Navigate to URL
pub async fn navigate(
    State(store): State<SessionStore>,
    Path(session_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, WebDriverError> {
    let session = store
        .sessions
        .get(&session_id)
        .ok_or(WebDriverError::InvalidSessionId)?;

    let url = body
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| WebDriverError::InvalidArgument("Missing 'url' parameter".into()))?;

    // pageLoadStrategy none skips the load wait, but not the commit: Chrome can leave a
    // Page.navigate unanswered when it starts while the previous navigation is committing.
    let mut events = session.cdp.subscribe_events();
    let result = session
        .cdp
        .send_command("Page.navigate", json!({ "url": url }))
        .await?;
    if let Some(loader_id) = committing_loader_id(&result) {
        wait_for_commit(&session.cdp, &mut events, loader_id).await?;
    }

    Ok(Json(json!({ "value": null })))
}

/// GET /session/:id/url
pub async fn get_url(
    State(store): State<SessionStore>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, WebDriverError> {
    let session = store
        .sessions
        .get(&session_id)
        .ok_or(WebDriverError::InvalidSessionId)?;

    let result = session
        .cdp
        .send_command(
            "Runtime.evaluate",
            json!({
                "expression": "window.location.href",
                "returnByValue": true,
            }),
        )
        .await?;

    Ok(Json(json!({ "value": extract_string_result(&result) })))
}

/// GET /session/:id/title
pub async fn get_title(
    State(store): State<SessionStore>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, WebDriverError> {
    let session = store
        .sessions
        .get(&session_id)
        .ok_or(WebDriverError::InvalidSessionId)?;

    let result = session
        .cdp
        .send_command(
            "Runtime.evaluate",
            json!({
                "expression": "document.title",
                "returnByValue": true,
            }),
        )
        .await?;

    Ok(Json(json!({ "value": extract_string_result(&result) })))
}

/// POST /session/:id/back
pub async fn back(
    State(store): State<SessionStore>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, WebDriverError> {
    let session = store
        .sessions
        .get(&session_id)
        .ok_or(WebDriverError::InvalidSessionId)?;

    session
        .cdp
        .send_command(
            "Runtime.evaluate",
            json!({
                "expression": "history.back()",
                "returnByValue": true,
            }),
        )
        .await?;

    Ok(Json(json!({ "value": null })))
}

/// POST /session/:id/forward
pub async fn forward(
    State(store): State<SessionStore>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, WebDriverError> {
    let session = store
        .sessions
        .get(&session_id)
        .ok_or(WebDriverError::InvalidSessionId)?;

    session
        .cdp
        .send_command(
            "Runtime.evaluate",
            json!({
                "expression": "history.forward()",
                "returnByValue": true,
            }),
        )
        .await?;

    Ok(Json(json!({ "value": null })))
}

/// POST /session/:id/refresh
pub async fn refresh(
    State(store): State<SessionStore>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, WebDriverError> {
    let session = store
        .sessions
        .get(&session_id)
        .ok_or(WebDriverError::InvalidSessionId)?;

    session.cdp.send_command("Page.reload", json!({})).await?;

    Ok(Json(json!({ "value": null })))
}

/// GET /session/:id/source
pub async fn get_source(
    State(store): State<SessionStore>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, WebDriverError> {
    let session = store
        .sessions
        .get(&session_id)
        .ok_or(WebDriverError::InvalidSessionId)?;

    let result = session
        .cdp
        .send_command(
            "Runtime.evaluate",
            json!({
                "expression": "document.documentElement.outerHTML",
                "returnByValue": true,
            }),
        )
        .await?;

    Ok(Json(json!({ "value": extract_string_result(&result) })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_navigation_commits_its_loader() {
        let result = json!({ "frameId": "F", "loaderId": "L1", "isDownload": false });
        assert_eq!(committing_loader_id(&result), Some("L1"));
    }

    #[test]
    fn failed_download_and_same_document_navigations_commit_nothing() {
        let no_content =
            json!({ "frameId": "F", "loaderId": "L1", "errorText": "net::ERR_ABORTED" });
        let download =
            json!({ "loaderId": "L2", "errorText": "net::ERR_ABORTED", "isDownload": true });
        let hash_change = json!({ "frameId": "F", "isDownload": false });
        assert_eq!(committing_loader_id(&no_content), None);
        assert_eq!(committing_loader_id(&download), None);
        assert_eq!(committing_loader_id(&hash_change), None);
    }

    #[test]
    fn only_the_main_frame_commit_of_the_loader_matches() {
        let commit = |loader: &str, parent: Option<&str>| {
            let mut frame = json!({ "id": "F", "loaderId": loader, "url": "https://x/" });
            if let Some(parent) = parent {
                frame["parentId"] = json!(parent);
            }
            json!({ "method": "Page.frameNavigated", "params": { "frame": frame, "type": "Navigation" } })
        };
        assert!(is_main_frame_commit(&commit("L1", None), "L1"));
        assert!(!is_main_frame_commit(&commit("L0", None), "L1"));
        assert!(!is_main_frame_commit(&commit("L1", Some("P")), "L1"));
        let started =
            json!({ "method": "Page.frameStartedNavigating", "params": { "loaderId": "L1" } });
        assert!(!is_main_frame_commit(&started, "L1"));
    }
}
