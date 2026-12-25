use super::*;
use futures::SinkExt;
use tokio::net::TcpListener;

fn context(messages: &[Message]) -> LlmContext<'_> {
    LlmContext {
        instructions: "test".into(),
        messages: messages.into(),
        cache_scope: Some(("session", "generation")),
        turn_clocks: vec![],
    }
}

#[test]
fn official_defaults_respect_effort_and_compatible_servers() {
    let llm = OpenAiLlm::new("test", Some("gpt-5.4"), None::<String>);
    let mut body = json!({});
    llm.model_options(&mut body, true);
    assert_eq!(
        body,
        json!({"store":false,"include":["reasoning.encrypted_content"],"reasoning":{"effort":"medium","summary":"auto"}})
    );
    let mut body = json!({});
    llm.model_options(&mut body, false);
    assert_eq!(body, json!({}));
    llm.with_reasoning_effort(Some(ReasoningEffort::None))
        .model_options(&mut body, true);
    assert_eq!(body["reasoning"], json!({"effort":"none"}));
}

#[tokio::test]
async fn incomplete_is_terminal_even_with_partial_calls() {
    for reason in ["max_output_tokens", "content_filter"] {
        let body = json!({"status":"incomplete","incomplete_details":{"reason":reason},"output":[{"type":"function_call","call_id":"c","name":"test","arguments":"{"}]});
        let response: ResponseOutput = serde_json::from_value(body.clone()).unwrap();
        let event: StreamEvent =
            serde_json::from_value(json!({"type":"response.incomplete","response":body})).unwrap();
        for output in [response, event.accept(None).await.unwrap().unwrap()] {
            let error = output.validate().unwrap_err();
            assert!(error.to_string().contains(reason));
            assert!(!retryable(&error));
        }
    }
}

#[tokio::test]
async fn websocket_continues_after_persisted_tool_call_and_checks_prefix() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm = OpenAiLlm::new(
        "test",
        Some("test"),
        Some(format!("http://{}", listener.local_addr().unwrap())),
    )
    .with_protocol(OpenAiProtocol::Websocket)
    .without_retries();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
        let mut requests = vec![];
        for step in 0..3 {
            let request: Value =
                serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            requests.push(request);
            let output = if step == 0 {
                for e in [
                    json!({"type":"response.reasoning_summary_text.delta","delta":"Checking"}),
                    json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","name":"test"}}),
                    json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":"{}"}),
                ] {
                    ws.send(e.to_string().into()).await.unwrap();
                }
                json!([{"type":"reasoning","id":"r","encrypted_content":"opaque"},{"type":"function_call","call_id":"c","name":"test","arguments":"{}"}])
            } else {
                json!([{"type":"message","content":[{"type":"output_text","text":"done"}]}])
            };
            ws.send(json!({"type":"response.completed","response":{"id":format!("resp_{step}"),"output":output}}).to_string().into()).await.unwrap();
        }
        requests
    });
    let (tx, mut rx) = mpsc::channel(10);
    let mut messages: Vec<Message> =
        serde_json::from_value(json!([{"User":{"content":"hi"}}])).unwrap();
    let mut first = context(&messages);
    llm.append_developer_note(&mut first, "audit".into());
    let (reply, _) = llm.generate(&first, &[], Some(&tx)).await.unwrap();
    assert!(matches!(rx.try_recv(),Ok(AgentEvent::ReasoningDelta(s)) if s=="Checking"));
    assert!(matches!(
        rx.try_recv(),
        Ok(AgentEvent::ToolCallStarted { index: 1, .. })
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(AgentEvent::ToolArgumentsDelta { index: 1, .. })
    ));
    messages.extend(
        serde_json::from_value::<Vec<Message>>(serde_json::to_value(reply).unwrap()).unwrap(),
    );
    messages.push(Message::ToolResult(crate::agent::message::ToolResult {
        call_id: "c".into(),
        content: json!({"ok":true}).into(),
    }));
    let mut second = context(&messages);
    llm.append_developer_note(&mut second, "audit".into());
    let (reply, _) = llm.generate(&second, &[], None).await.unwrap();
    messages.extend(reply);
    let mut changed = context(&messages);
    llm.append_developer_note(&mut changed, "different".into());
    llm.generate(&changed, &[], None).await.unwrap();
    let requests = server.await.unwrap();
    assert_eq!(requests[0]["type"], "response.create");
    assert_eq!(requests[0]["instructions"], "test\n\naudit");
    assert_eq!(
        requests[1]["previous_response_id"], "resp_0",
        "{}",
        requests[1]
    );
    assert_eq!(requests[1]["input"].as_array().unwrap().len(), 1);
    assert_eq!(requests[1]["input"][0]["call_id"], "c");
    assert!(requests[2]["previous_response_id"].is_null());
    assert_eq!(requests[2]["input"][1]["encrypted_content"], "opaque");
}

#[tokio::test]
async fn chat_completions_assembles_tool_fragments_and_replays_results() {
    use axum::{Router, http::header, routing::post};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm = OpenAiLlm::new(
        "test",
        Some("test"),
        Some(format!("http://{}", listener.local_addr().unwrap())),
    )
    .with_protocol(OpenAiProtocol::ChatCompletions)
    .without_retries();
    let app = Router::new().route("/chat/completions", post(
        |axum::Json(body): axum::Json<Value>| async move {
            assert_eq!(body["messages"][0]["role"], "system");
            if body["stream"] == true {
                let mut s = String::new();
                for chunk in [
                    json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"test","arguments":"{"}}]}}]}),
                    json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"}"}}]},"finish_reason":"tool_calls"}]}),
                    json!({"choices":[],"usage":{"prompt_tokens":42,"completion_tokens":12,"prompt_tokens_details":{"cached_tokens":30}}})
                ] {
                    s.push_str(&format!("data: {chunk}\n\n"));
                }
                s.push_str("data: [DONE]\n\n");
                ([(header::CONTENT_TYPE, "text/event-stream")], s)
            } else {
                assert_eq!(body["messages"][1]["tool_calls"][0]["id"], "c");
                assert_eq!(body["messages"][2]["tool_call_id"], "c");
                let reply = json!({"choices":[{"message":{"content":"done"},"finish_reason":"stop"}]});
                ([(header::CONTENT_TYPE, "application/json")], reply.to_string())
            }
        },
    ));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (tx, _rx) = mpsc::channel(8);
    let (mut messages, usage) = llm
        .generate_with_usage(&context(&[]), &[], Some(&tx))
        .await
        .unwrap();
    assert_eq!(usage.cached_tokens, Some(30));
    assert!(matches!(&messages[0],Message::ToolCall(call) if call.arguments==json!({})));
    messages.push(Message::ToolResult(crate::agent::message::ToolResult {
        call_id: "c".into(),
        content: json!(true).into(),
    }));
    let (answer, _) = llm.generate(&context(&messages), &[], None).await.unwrap();
    assert!(matches!(&answer[0],Message::Assistant(msg) if msg.content=="done"));
    server.abort();
}

#[tokio::test]
async fn rejected_upgrade_falls_back_to_full_http_without_other_models_reasoning() {
    use axum::{Json, Router, routing::post};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm = OpenAiLlm::new(
        "test",
        Some("test"),
        Some(format!("http://{}", listener.local_addr().unwrap())),
    )
    .with_protocol(OpenAiProtocol::Websocket)
    .without_retries();
    let app = Router::new().route("/responses",post(|Json(body):Json<Value>| async move {
        assert_eq!(body["input"].as_array().unwrap().len(),1);
        assert_eq!(body["input"][0]["content"],"hi");
        assert!(body.get("previous_response_id").is_none());
        Json(json!({"output":[{"type":"message","content":[{"type":"output_text","text":"done"}]}]}))
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let messages: Vec<Message> = serde_json::from_value(json!([
        {"User":{"content":"hi"}},
        {"Reasoning":{"scope":"other","encrypted_content":"opaque"}}
    ]))
    .unwrap();
    let (answer, _) = llm.generate(&context(&messages), &[], None).await.unwrap();
    assert!(matches!(&answer[0],Message::Assistant(msg) if msg.content=="done"));
    server.abort();
}

#[tokio::test]
async fn http_stream_handles_split_utf8_comments_multiline_data_and_done() {
    use axum::{
        Router,
        body::{Body, Bytes},
        http::HeaderMap,
        routing::post,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm = OpenAiLlm::new(
        "fixture",
        Some("test"),
        Some(format!("http://{}/v1/", listener.local_addr().unwrap())),
    );
    let app = Router::new().route(
        "/v1/responses",
        post(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], "Bearer fixture");
            assert_eq!(headers["accept"], "text/event-stream");
            let text = concat!(
                ": heartbeat\r\n\r\nevent: response.output_text.delta\r\n",
                "data: {\"type\":\"response.output_text.delta\",\r\n",
                "data: \"delta\":\"Привет\"}\r\n\r\n",
                "data: [DONE]\n\ndata: invalid\n\n"
            );
            let chunks = text
                .as_bytes()
                .chunks(1)
                .map(|part| Ok::<_, std::io::Error>(Bytes::from_static(part)));
            (
                [("content-type", "text/event-stream")],
                Body::from_stream(futures::stream::iter(chunks)),
            )
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let body = json!({"stream":true});
    let mut stream = llm.stream::<StreamEvent>("responses", &body).await.unwrap();
    assert!(
        matches!(stream.next().await,Some(Ok(StreamEvent::TextDelta{delta})) if delta=="Привет")
    );
    assert!(stream.next().await.is_none());
    server.abort();
}

#[tokio::test]
async fn non_json_http_errors_preserve_status_and_do_not_echo_response_body() {
    use axum::{Router, http::StatusCode, routing::post};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm = OpenAiLlm::new(
        "fixture",
        Some("test"),
        Some(format!("http://{}", listener.local_addr().unwrap())),
    );
    let app = Router::new().route(
        "/responses",
        post(|| async { (StatusCode::FORBIDDEN, "private gateway details") }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let err = llm
        .generate_attempt(&context(&[]), &[], None)
        .await
        .unwrap_err();
    assert!(!retryable(&err));
    assert!(err.to_string().contains("403"));
    assert!(!format!("{err:#}").contains("private"));
    server.abort();
}

#[test]
fn compaction_classifies_invalid_outputs_without_using_provider_text() {
    let message = json!({"type":"message","content":[{"type":"output_text","text":"summary"}]});
    let refusal = json!({"type":"message","content":[{"type":"refusal","refusal":"temporary"}]});
    for (body, expected) in [
        (json!({"status":"failed","error":{"code":"server_error"}}), true),
        (json!({"status":"failed","error":{"code":"rate_limit_exceeded","type":"requests"}}), true),
        (json!({"status":"failed","error":{"message":"failure"}}), false),
        (json!({"status":"failed"}), false),
        (json!({"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}), true),
        (json!({"output":[{"type":"message","status":"incomplete","content":[]}]}), true),
        (json!({"output":[]}), true),
        (json!({"output":[message,message]}), true),
        (json!({"output":[{"type":"message","content":[{"type":"output_text","text":"  "}]}]}), true),
        (json!({"output":[message,{"type":"function_call","name":"test","call_id":"c","arguments":"{}"}]}), true),
        (json!({"status":"failed","output":[message,refusal]}), false),
        (json!({"incomplete_details":{"reason":"content_filter"}}), false),
        (json!({"status":"failed","error":{"code":"invalid_api_key"}}), false),
        (json!({"status":"failed","error":{"type":"invalid_request_error"}}), false),
        (json!({"status":"failed","error":{"code":"context_length_exceeded"}}), false),
        (json!({"status":"cancelled","error":{"code":"context_length_exceeded"}}), false),
    ] {
        let response: ResponseOutput = serde_json::from_value(body.clone()).unwrap();
        let error = response.validate_compaction().unwrap_err().context("compaction");
        assert_eq!(retryable_compaction(&error), expected, "{body}");
        if body["status"] == "cancelled" {
            assert!(!error.is::<super::super::ContextOverflow>());
        }
        if !error.is::<super::super::ContextOverflow>() {
            assert!(format!("{error:#}").contains("Incomplete or refused compaction response"));
        }
    }
}

#[test]
fn compaction_classifies_typed_http_errors() {
    for (status, code, expected) in [
        (408, "timeout", true),
        (429, "rate_limit_exceeded", true),
        (503, "server_error", true),
        (429, "insufficient_quota", false),
        (401, "invalid_api_key", false),
        (400, "context_length_exceeded", false),
    ] {
        let error = http::rejection(
            reqwest::StatusCode::from_u16(status).unwrap(),
            &json!({"error":{"code":code}}),
            None,
        );
        assert_eq!(retryable_compaction(&error.context("compaction")), expected);
    }
    assert!(!retryable_compaction(&anyhow::anyhow!("server_error")));
    let error = reqwest::Client::new().get("invalid URL").build().unwrap_err();
    assert!(!retryable_compaction(&error.into()));
}

#[tokio::test]
async fn compaction_retries_malformed_success_responses() {
    use axum::{Json, Router, routing::post};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/responses", post(|| async { Json(json!({"output":[{"type":"message"}]})) }))
        .route("/chat/completions", post(|| async { Json(json!({"choices":[]})) }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for protocol in [OpenAiProtocol::Responses, OpenAiProtocol::ChatCompletions] {
        let llm = OpenAiLlm::new("test", Some("summary"), Some(&base))
            .with_protocol(protocol).for_compaction();
        let error = llm.generate(&context(&[]), &[], None).await.unwrap_err();
        assert!(retryable_compaction(&error), "{error:#}");
    }
    server.abort();
}

#[tokio::test]
async fn compaction_retries_transport_errors_only_at_the_caller() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let llm = OpenAiLlm::new("test", Some("summary"), Some(base)).for_compaction();
    let server = tokio::spawn(async move { drop(listener.accept().await.unwrap()) });
    let error = llm.generate(&context(&[]), &[], None).await.unwrap_err();
    server.await.unwrap();
    assert!(retryable_compaction(&error));
}

#[test]
fn invalid_authorization_is_rejected_without_leaking_the_key() {
    let llm = OpenAiLlm::new("secret\r\nx-invalid: test", Some("test"), None::<String>);
    let err = llm.headers().unwrap_err();
    assert!(!retryable(&err));
    assert!(!retryable_compaction(&err));
    assert!(!format!("{err:#}").contains("secret"));
}

#[tokio::test]
async fn compaction_keeps_private_items_as_single_source_positions() {
    use axum::{Json, Router, routing::post};
    let messages: Vec<Message> = serde_json::from_value(json!([
        {"User":{"content":"question"}},
        {"Reasoning":{"scope":"private-scope","id":"private-id","encrypted_content":"private-ciphertext"}},
        {"ToolCall":{"call_id":"c","name":"search","arguments":{}}},
        {"ToolCall":{"call_id":"d","name":"read","arguments":{}}},
        {"ToolResult":{"call_id":"c","output":"evidence"}},
        {"ToolResult":{"call_id":"d","output":"other"}}
    ])).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/responses",
            post(|Json(body): Json<Value>| async move {
                assert!(!body.to_string().contains("private-"));
                let input = &body["input"];
                assert_eq!(input.as_array().unwrap().len(), 6);
                assert_eq!(input[1]["type"], "message");
                assert_eq!(input[2]["call_id"], "c");
                assert_eq!(input[3]["call_id"], "d");
                assert_eq!(input[4]["output"], r#""evidence""#);
                let summary = json!({"type":"output_text","text":"summary"});
                Json(json!({"output":[{"type":"message","content":[summary]}]}))
            }),
        )
        .route(
            "/chat/completions",
            post(|Json(body): Json<Value>| async move {
                assert!(!body.to_string().contains("private-"));
                let input = &body["messages"].as_array().unwrap()[1..];
                assert_eq!(input.len(), 6);
                assert!(input[2]["content"].as_str().unwrap().contains("search"));
                assert!(input[3]["content"].as_str().unwrap().contains("read"));
                assert!(
                    input[4]["content"][0]["text"]
                        .as_str()
                        .unwrap()
                        .contains("call_id=c")
                );
                Json(json!({"choices":[{"message":{"content":"summary"},"finish_reason":"stop"}]}))
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for protocol in [OpenAiProtocol::Responses, OpenAiProtocol::ChatCompletions] {
        OpenAiLlm::new("test", Some("summary"), Some(&base))
            .with_protocol(protocol)
            .for_compaction()
            .generate(&context(&messages), &[], None)
            .await
            .unwrap();
    }
    server.abort();
}

#[tokio::test]
async fn expired_continuation_replays_full_http_request_without_retry_budget() {
    use axum::{Json, Router, routing::post};
    for rejection in [
        json!({"type":"error","code":"previous_response_not_found"}),
        json!({"type":"error","error":{"code":"previous_response_not_found"}}),
        json!({"type":"response.failed","response":{"error":{"code":"previous_response_not_found"}}}),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let llm = OpenAiLlm::new(
            "test",
            Some("test"),
            Some(format!("http://{}", listener.local_addr().unwrap())),
        )
        .with_protocol(OpenAiProtocol::Websocket)
        .without_retries();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            let frame = ws.next().await.unwrap().unwrap();
            let first: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            assert!(first["prompt_cache_key"].is_string());
            let response = json!({"id":"first","output":[{"type":"message","content":[{"type":"output_text","text":"answer"}]}]});
            ws.send(
                json!({"type":"response.completed","response":response})
                    .to_string()
                    .into(),
            )
            .await
            .unwrap();
            let frame = ws.next().await.unwrap().unwrap();
            let delta: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            assert_eq!(delta["prompt_cache_key"], first["prompt_cache_key"]);
            assert_eq!(delta["previous_response_id"], "first");
            assert_eq!(delta["input"].as_array().unwrap().len(), 1);
            ws.send(rejection.to_string().into()).await.unwrap();
            let app = Router::new().route("/responses", post(move |Json(body): Json<Value>| {
                assert!(body.get("previous_response_id").is_none());
                for key in ["prompt_cache_key","instructions","tools","model"] {
                    assert_eq!(body[key], first[key]);
                }
                assert_eq!(body["input"][0], first["input"][0]);
                assert_eq!(body["input"].as_array().unwrap().len(), 3);
                assert_eq!(body["input"][1]["content"], "answer");
                assert_eq!(body["input"][2], delta["input"][0]);
                async {
                    Json(json!({"output":[{"type":"message","content":[{"type":"output_text","text":"recovered"}]}],
                        "usage":{"input_tokens":120,"input_tokens_details":{"cached_tokens":80}}}))
                }
            }));
            axum::serve(listener, app).await.unwrap();
        });
        let mut history: Vec<Message> =
            serde_json::from_value(json!([{"User":{"content":"question"}}])).unwrap();
        let (reply, _) = llm.generate(&context(&history), &[], None).await.unwrap();
        history.extend(reply);
        history.push(serde_json::from_value(json!({"User":{"content":"follow-up"}})).unwrap());
        let (reply, usage) = llm
            .generate_with_usage(&context(&history), &[], None)
            .await
            .unwrap();
        assert_eq!(usage.cached_tokens, Some(80));
        assert!(matches!(&reply[0],Message::Assistant(msg) if msg.content=="recovered"));
        server.abort();
    }
}
