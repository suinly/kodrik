use super::*;
use crate::agent::session::picker::Scope;
use crate::remote::protocol::ChatCommand;
use axum::{extract::Query, http::header};

pub(super) fn routes(state: WebState) -> Router<WebState> {
    // Bearer authority exists only on these concrete routes, never on the browser API.
    Router::new()
        .route(
            "/api/remote/chat/lxmf/{id}",
            get(horizon::lxmf_result)
                .post(horizon::lxmf_send)
                .layer(DefaultBodyLimit::max(32768)),
        )
        .route("/api/remote/chat/sessions", get(sessions))
        .route("/api/remote/chat/sessions/{id}", get(snapshot))
        .route(
            "/api/remote/chat/sessions/{id}/background-jobs",
            get(background_jobs).post(stop_background_job),
        )
        .route(
            "/api/remote/chat/sessions/{id}/next-wakeup",
            get(next_wakeup),
        )
        .route("/api/remote/chat/sessions/{id}/commands", post(command))
        .route("/api/remote/chat/sessions/{id}/events", get(events))
        .route(
            "/api/remote/chat/sessions/{id}/history/{index}",
            get(full_group),
        )
        .route(
            "/api/remote/chat/sessions/{id}/attachments/{message}/{kind}/{index}",
            get(native_attachment),
        )
        .layer(DefaultBodyLimit::max(
            crate::remote::protocol::MAX_IMAGE_COMMAND_BYTES,
        ))
        .route_layer(middleware::from_fn_with_state(state, authorize))
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    if headers.get_all(header::AUTHORIZATION).iter().count() != 1 {
        return None;
    }
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::to_owned)
}

async fn device_identity(
    auth: AuthStore,
    token: String,
) -> Option<super::super::auth::devices::DeviceIdentity> {
    tokio::task::spawn_blocking(move || {
        auth.device_identity(&token, chrono::Utc::now().timestamp())
    })
    .await
    .ok()?
    .ok()?
}

async fn authorize(
    State(mut state): State<WebState>,
    headers: HeaderMap,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(token) = bearer(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(device) = device_identity(state.auth.clone(), token).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if headers.contains_key(header::ORIGIN) && !valid_origin(&state.settings, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Err(response) = state.scope_account(device.account).await {
        return response;
    }
    request.extensions_mut().insert(state);
    request.extensions_mut().insert(device);
    next.run(request).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionsQuery {
    #[serde(default = "sessions_page_size")]
    limit: usize,
    #[serde(default)]
    offset: usize,
    directory: Option<String>,
    worktrees: Option<String>,
    #[serde(default)]
    q: String,
}

fn sessions_page_size() -> usize {
    30
}

async fn sessions(
    Extension(state): Extension<WebState>,
    Extension(device): Extension<crate::web::auth::devices::DeviceIdentity>,
    Query(query): Query<SessionsQuery>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let scope = if let Some(raw) = query.worktrees {
        let invalid = || error(StatusCode::BAD_REQUEST, "Invalid worktree directories");
        if raw.len() > 4096 || query.directory.is_some() {
            return Err(invalid());
        }
        let directories: Vec<String> = serde_json::from_str(&raw).map_err(|_| invalid())?;
        if directories.is_empty()
            || directories.len() > 32
            || directories.iter().any(|d| d.is_empty())
        {
            return Err(invalid());
        }
        Scope::RemoteWorktrees {
            device: device.device_id,
            directories,
        }
    } else {
        match query.directory {
            Some(directory) if !directory.is_empty() && directory.len() <= 4096 => Scope::Remote {
                device: device.device_id,
                directory,
            },
            Some(_) => return Err(error(StatusCode::BAD_REQUEST, "Invalid directory")),
            None => Scope::Unfiltered,
        }
    };
    Ok(Json(
        chat.remote_sessions(query.limit, query.offset, scope, query.q)
            .await?,
    ))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryQuery {
    cursor: Option<String>,
}

async fn snapshot(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Result<Response, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let id = SessionId::new(id);
    let snapshot = match query.cursor {
        Some(cursor) => chat.remote_history(&id, &cursor).await?,
        None => chat.remote_snapshot(&id).await?,
    };
    Ok(Json(snapshot).into_response())
}

async fn next_wakeup(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
) -> Result<Json<Option<chrono::DateTime<chrono::Utc>>>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let session = chat.session(&id).await?;
    if session.webhook_instruction.is_some() {
        return Err(error(StatusCode::NOT_FOUND, "Conversation not found"));
    }
    Ok(Json(chat.wakeups.next_wakeup(id).await.map_err(internal)?))
}

async fn background_jobs(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
) -> Result<Json<crate::agent::tools::exec_jobs::JobSnapshot>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let session = chat.session(&id).await?;
    if session.webhook_instruction.is_some() {
        return Err(error(StatusCode::NOT_FOUND, "Conversation not found"));
    }
    Ok(Json(crate::agent::tools::exec_jobs::HOST_JOBS.snapshot(
        session.id().as_str(),
        Some(session.generation()),
    )))
}

async fn stop_background_job(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
    Json(job_id): Json<uuid::Uuid>,
) -> Result<Json<bool>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let session = chat.session(&id).await?;
    if session.webhook_instruction.is_some() {
        return Err(error(StatusCode::NOT_FOUND, "Conversation not found"));
    }
    Ok(Json(
        crate::agent::tools::exec_jobs::HOST_JOBS.request_stop(
            session.id().as_str(),
            Some(session.generation()),
            job_id,
        ),
    ))
}

async fn command(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
    Json(command): Json<ChatCommand>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    Ok(Json(
        chat.remote_command(&SessionId::new(id), command).await?,
    ))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChunkQuery {
    #[serde(default)]
    offset: usize,
}

async fn full_group(
    Extension(state): Extension<WebState>,
    Path((id, index)): Path<(String, usize)>,
    Query(query): Query<ChunkQuery>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let session = chat.session(&id).await?;
    if session.webhook_instruction.is_some() {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    let starts = service::group_starts(&session);
    let position = starts
        .iter()
        .position(|start| *start == index)
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "Message not found"))?;
    let end = starts
        .get(position + 1)
        .copied()
        .unwrap_or(session.messages().len());
    let row = service::history_group(&session, index, end);
    // A full group may be huge; stream its JSON as explicit UTF-8-safe bounded chunks.
    let text = serde_json::to_string(&row).map_err(|e| internal(e.into()))?;
    if query.offset > text.len() || !text.is_char_boundary(query.offset) {
        return Err(error(StatusCode::BAD_REQUEST, "Invalid chunk offset"));
    }
    let mut end = text.len().min(query.offset.saturating_add(64 * 1024));
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok(Json(
        json!({"data":&text[query.offset..end],"next_offset":(end<text.len()).then_some(end),"total_bytes":text.len()}),
    ))
}

async fn native_attachment(
    Extension(state): Extension<WebState>,
    Path((id, message, kind, index)): Path<(String, usize, String, usize)>,
) -> Result<Response, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    if chat.session(&id).await?.webhook_instruction.is_some() {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    attachment(Extension(state), Path((id, message, kind, index))).await
}

async fn events(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
) -> Result<Response, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?.clone();
    chat.remote_snapshot(&SessionId::new(&id)).await?;
    let token = bearer(&headers).ok_or_else(|| StatusCode::UNAUTHORIZED.into_response())?;
    let user_permit = chat
        .streams
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS.into_response())?;
    let global_permit = state
        .streams
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())?;
    let mut shutdown = chat.runner.shutdown_receiver();
    let stream = futures::stream::unfold(
        (chat, state.auth, token, id, None, String::new()),
        move |(chat, auth, token, id, mut revision, mut previous)| async move {
            loop {
                if device_identity(auth.clone(), token.clone()).await.is_none() {
                    return None;
                }
                let current = chat.sessions.view_revision().await.ok()?;
                let current = (current, chat.environment_revision());
                if revision != Some(current) {
                    let snapshot = if query.incremental {
                        chat.remote_complete_snapshot(&SessionId::new(&id))
                            .await
                            .ok()?
                    } else {
                        chat.remote_snapshot(&SessionId::new(&id)).await.ok()?
                    };
                    revision = Some((snapshot.revision, snapshot.environment_revision));
                    let events = if query.incremental {
                        let mut metadata = serde_json::to_value(&snapshot).ok()?;
                        let messages = metadata.as_object_mut()?.remove("messages")?;
                        let mut text = serde_json::to_string(&messages).ok()?;
                        if text.len() > crate::remote::chat_sync::MAX_HISTORY_BYTES {
                            metadata["run"]["history_error"] = json!("History exceeds the 64 MiB terminal limit; existing messages are retained. Full history is available in Web Chat.");
                            text = if previous.is_empty() { "[]".into() } else { previous.clone() };
                        }
                        let mut frames = crate::remote::chat_sync::frames(&previous, &text).ok()?;
                        frames.last_mut()?.metadata = Some(metadata);
                        previous = text;
                        frames
                            .into_iter()
                            .map(|frame| {
                                serde_json::to_string(&frame)
                                    .map(|data| Event::default().data(data))
                            })
                            .collect::<Result<Vec<_>, _>>()
                            .ok()?
                    } else {
                        vec![Event::default().data(serde_json::to_string(&snapshot).ok()?)]
                    };
                    return Some((
                        futures::stream::iter(events.into_iter().map(Ok::<_, Infallible>)),
                        (chat, auth, token, id, revision, previous),
                    ));
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        },
    )
    .flatten()
    .take_until(async move {
        let _ = shutdown.wait_for(|stopped| *stopped).await;
    });
    let stream = stream.map(move |event| {
        let _ = (&user_permit, &global_permit);
        event
    });
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)))
        .into_response();
    response
        .extensions_mut()
        .insert(super::super::server::EventStream);
    response
        .headers_mut()
        .insert("x-accel-buffering", "no".parse().unwrap());
    Ok(response)
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct EventsQuery {
    #[serde(default)]
    incremental: bool,
}
