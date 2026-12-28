// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Pure-Rust XDG Desktop Portal `ScreenCast` v6 client over `zbus`.
//!
//! Handles persistent `restore_token` storage (`persist_mode = 2`) and embedded cursor
//! capture (`cursor_mode = 2`) so the user approves the PIP source monitor once and
//! every subsequent launch reconnects silently.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::StreamExt;
use tracing::{debug, info};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, MatchRule, MessageStream, Proxy};

static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

/// Active PipeWire stream negotiated through `org.freedesktop.portal.ScreenCast`.
#[derive(Debug)]
pub struct ScreenCastStream {
    pub pipewire_fd: OwnedFd,
    pub node_id: u32,
    pub stream_size: Option<(u32, u32)>,
    pub restore_token: Option<String>,
    pub _session_handle: OwnedObjectPath,
}

fn next_token(prefix: &str) -> String {
    let n = TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("pip_xray_{prefix}_{}_{n}", std::process::id())
}

fn request_object_path(conn: &Connection, token: &str) -> Result<OwnedObjectPath, String> {
    let unique = conn
        .unique_name()
        .ok_or_else(|| "D-Bus connection has no unique name".to_string())?;
    let sender = unique.as_str().trim_start_matches(':').replace('.', "_");
    let path_str = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    ObjectPath::try_from(path_str)
        .map(OwnedObjectPath::from)
        .map_err(|e| format!("invalid portal request path: {e}"))
}

async fn await_portal_response(
    conn: &Connection,
    req_path: &OwnedObjectPath,
    trigger: impl std::future::Future<Output = Result<(), String>>,
) -> Result<HashMap<String, OwnedValue>, String> {
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.portal.Request")
        .map_err(|e| e.to_string())?
        .member("Response")
        .map_err(|e| e.to_string())?
        .path(req_path.as_ref())
        .map_err(|e| e.to_string())?
        .build();

    let mut stream = MessageStream::for_match_rule(rule, conn, Some(4))
        .await
        .map_err(|e| format!("failed to subscribe to portal Response: {e}"))?;

    trigger.await?;

    if let Some(msg) = stream.next().await {
        let msg = msg.map_err(|e| format!("D-Bus signal error: {e}"))?;
        let (code, results): (u32, HashMap<String, OwnedValue>) = msg
            .body()
            .deserialize()
            .map_err(|e| format!("failed to deserialize portal Response: {e}"))?;
        if code != 0 {
            return Err(format!(
                "portal request cancelled or failed (response code {code})"
            ));
        }
        return Ok(results);
    }
    Err("D-Bus signal stream closed before portal Response arrived".into())
}

/// Negotiates a monitor PipeWire stream via `org.freedesktop.portal.ScreenCast`.
#[allow(clippy::too_many_lines)]
pub async fn open_screencast(
    conn: &Connection,
    saved_restore_token: Option<&str>,
) -> Result<ScreenCastStream, String> {
    let proxy = Proxy::new(
        conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.ScreenCast",
    )
    .await
    .map_err(|e| format!("failed to create ScreenCast portal proxy: {e}"))?;

    // 1. CreateSession
    let create_tok = next_token("create");
    let session_tok = next_token("sess");
    let create_req_path = request_object_path(conn, &create_tok)?;
    let create_res = await_portal_response(conn, &create_req_path, async {
        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("handle_token", Value::from(create_tok.as_str()));
        opts.insert("session_handle_token", Value::from(session_tok.as_str()));
        let _handle: OwnedObjectPath = proxy
            .call("CreateSession", &(opts,))
            .await
            .map_err(|e| format!("ScreenCast.CreateSession failed: {e}"))?;
        Ok(())
    })
    .await?;

    let session_handle_str: String = create_res
        .get("session_handle")
        .and_then(|v| String::try_from(v.clone()).ok())
        .ok_or_else(|| "portal CreateSession response missing session_handle".to_string())?;
    let session_handle = OwnedObjectPath::from(
        ObjectPath::try_from(session_handle_str.as_str())
            .map_err(|e| format!("invalid session_handle path: {e}"))?,
    );
    debug!("portal ScreenCast session created: {session_handle}");

    // 2. SelectSources (Monitor=1, Embedded cursor=2, Persistent token=2)
    let select_tok = next_token("select");
    let select_req_path = request_object_path(conn, &select_tok)?;
    let _select_res = await_portal_response(conn, &select_req_path, async {
        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("handle_token", Value::from(select_tok.as_str()));
        opts.insert("types", Value::from(1u32)); // MONITOR
        opts.insert("multiple", Value::from(false));
        opts.insert("cursor_mode", Value::from(2u32)); // EMBEDDED
        opts.insert("persist_mode", Value::from(2u32)); // EXPLICITLY_REVOKED (persistent)
        if let Some(rt) = saved_restore_token {
            if !rt.is_empty() {
                opts.insert("restore_token", Value::from(rt));
            }
        }
        let _handle: OwnedObjectPath = proxy
            .call("SelectSources", &(&session_handle, opts))
            .await
            .map_err(|e| format!("ScreenCast.SelectSources failed: {e}"))?;
        Ok(())
    })
    .await?;

    // 3. Start
    let start_tok = next_token("start");
    let start_req_path = request_object_path(conn, &start_tok)?;
    let start_res = await_portal_response(conn, &start_req_path, async {
        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("handle_token", Value::from(start_tok.as_str()));
        let _handle: OwnedObjectPath = proxy
            .call("Start", &(&session_handle, "", opts))
            .await
            .map_err(|e| format!("ScreenCast.Start failed: {e}"))?;
        Ok(())
    })
    .await?;

    let new_token = start_res
        .get("restore_token")
        .and_then(|v| String::try_from(v.clone()).ok());

    // Extract PipeWire stream node_id + optional size from `streams: a(ua{sv})`
    let streams_val = start_res
        .get("streams")
        .ok_or_else(|| "portal Start response missing streams".to_string())?;
    let streams: Vec<(u32, HashMap<String, OwnedValue>)> =
        Vec::try_from(streams_val.clone())
            .map_err(|e| format!("failed to parse ScreenCast streams: {e}"))?;
    let (node_id, stream_props) = streams
        .into_iter()
        .next()
        .ok_or_else(|| "portal returned empty streams list".to_string())?;

    let stream_size = stream_props
        .get("size")
        .and_then(|v| <(i32, i32)>::try_from(v.clone()).ok())
        .and_then(|(w, h)| {
            if w > 0 && h > 0 {
                Some((w as u32, h as u32))
            } else {
                None
            }
        });

    // 4. OpenPipeWireRemote -> OwnedFd
    let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
    let zfd: zbus::zvariant::OwnedFd = proxy
        .call("OpenPipeWireRemote", &(&session_handle, empty_opts))
        .await
        .map_err(|e| format!("ScreenCast.OpenPipeWireRemote failed: {e}"))?;
    let pipewire_fd: OwnedFd = zfd.into();

    info!(
        node_id,
        stream_size = ?stream_size,
        has_restore_token = new_token.is_some(),
        "Portal ScreenCast PipeWire stream ready"
    );

    Ok(ScreenCastStream {
        pipewire_fd,
        node_id,
        stream_size,
        restore_token: new_token,
        _session_handle: session_handle,
    })
}
