use super::*;
use std::collections::BTreeMap;

fn request(body: Value, stream: bool) -> anyhow::Result<Value> {
    let mut messages = vec![json!({"role":"system","content":body["instructions"]})];
    let mut images = Vec::new();
    for item in body["input"].as_array().context("Missing input")? {
        if item["type"] != "function_call_output" && !images.is_empty() {
            messages.push(json!({"role":"user","content":std::mem::take(&mut images)}));
        }
        match item["type"].as_str() {
            Some("function_call") => {
                if messages.last().unwrap()["role"] != "assistant" {
                    messages.push(json!({"role":"assistant","content":null}));
                }
                let last = messages.last_mut().unwrap();
                if last["tool_calls"].is_null() {
                    last["tool_calls"] = json!([]);
                }
                last["tool_calls"].as_array_mut().unwrap().push(json!({"type":"function","id":item["call_id"],"function":{"name":item["name"],"arguments":item["arguments"]}}));
            }
            Some("function_call_output") => {
                let mut text = item["output"].as_str().unwrap_or_default().to_owned();
                if let Some(parts) = item["output"].as_array() {
                    for part in parts {
                        if let Some(url) = part["image_url"].as_str() {
                            images.push(json!({"type":"image_url","image_url":{"url":url}}));
                        } else {
                            text.push_str(part["text"].as_str().context("Invalid tool result")?);
                        }
                    }
                }
                messages.push(json!({"role":"tool","tool_call_id":item["call_id"],"content":text}));
            }
            _ => {
                let mut content = item["content"].clone();
                if let Some(parts) = content.as_array_mut() {
                    for part in parts {
                        *part = match part["type"].as_str() {
                            Some("input_text") => json!({"type":"text","text":part["text"]}),
                            Some("input_image") => {
                                json!({"type":"image_url","image_url":{"url":part["image_url"],"detail":part["detail"]}})
                            }
                            Some("input_file") => {
                                json!({"type":"file","file":{"filename":part["filename"],"file_data":part["file_data"]}})
                            }
                            _ => anyhow::bail!("Unsupported Chat Completions input"),
                        };
                    }
                }
                let role = if item["role"] == "developer" {
                    "system"
                } else {
                    item["role"].as_str().context("Missing role")?
                };
                messages.push(json!({"role":role,"content":content}));
            }
        }
    }
    if !images.is_empty() {
        messages.push(json!({"role":"user","content":images}));
    }
    let mut out = json!({"model":body["model"],"messages":messages,"stream":stream});
    if stream {
        out["stream_options"] = json!({"include_usage":true});
    }
    if let Some(tools) = body["tools"].as_array().filter(|v| !v.is_empty()) {
        out["tools"] = Value::Array(
            tools
                .iter()
                .map(|tool| {
                    let mut function = tool.clone();
                    function.as_object_mut().unwrap().remove("type");
                    json!({"type":"function","function":function})
                })
                .collect(),
        );
    }
    if !body["reasoning"]["effort"].is_null() {
        out["reasoning_effort"] = body["reasoning"]["effort"].clone();
    }
    if !body["max_output_tokens"].is_null() {
        let key = if body["store"] == false {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        out[key] = body["max_output_tokens"].clone();
    }
    if body["store"] == false {
        out["store"] = json!(false);
        if !body["prompt_cache_key"].is_null() {
            out["prompt_cache_key"] = body["prompt_cache_key"].clone();
        }
    }
    Ok(out)
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
}
#[derive(Default)]
struct Completion {
    text: String,
    refusal: String,
    calls: BTreeMap<u64, Call>,
    finish: Option<String>,
    usage: Option<ResponseUsage>,
}
impl Completion {
    async fn push(
        &mut self,
        chunk: Value,
        tx: Option<&mpsc::Sender<AgentEvent>>,
    ) -> anyhow::Result<()> {
        if !chunk["error"].is_null() {
            let code = chunk["error"]["code"].as_str();
            if is_overflow_code(code) {
                return Err(super::super::ContextOverflow.into());
            }
            return Err(provider_error(
                code,
                chunk["error"]["message"]
                    .as_str()
                    .unwrap_or("chat completion failed"),
            ));
        }
        let usage = &chunk["usage"];
        if let Some(input_tokens) = usage["prompt_tokens"].as_u64() {
            self.usage = Some(ResponseUsage {
                input_tokens,
                output_tokens: usage["completion_tokens"].as_u64(),
                total_tokens: usage["total_tokens"].as_u64(),
                input_tokens_details: Some(CacheUsage {
                    cached_tokens: usage["prompt_tokens_details"]["cached_tokens"].as_u64(),
                }),
            });
        }
        let choice = &chunk["choices"][0];
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.finish = Some(reason.into());
        }
        let msg = choice.get("delta").unwrap_or(&choice["message"]);
        for (key, target) in [("content", &mut self.text), ("refusal", &mut self.refusal)] {
            if let Some(delta) = msg[key].as_str() {
                target.push_str(delta);
                StreamEvent::TextDelta {
                    delta: delta.into(),
                }
                .accept(tx)
                .await?;
            }
        }
        if let Some(calls) = msg["tool_calls"].as_array() {
            for (position, part) in calls.iter().enumerate() {
                let index = part["index"].as_u64().unwrap_or(position as u64);
                let call = self.calls.entry(index).or_default();
                if let Some(id) = part["id"].as_str() {
                    call.id = id.into();
                }
                if let Some(name) = part["function"]["name"].as_str() {
                    call.name.push_str(name);
                    if let Some(tx) = tx {
                        let _ = tx
                            .send(AgentEvent::ToolCallStarted {
                                index,
                                name: call.name.clone(),
                            })
                            .await;
                    }
                }
                if let Some(delta) = part["function"]["arguments"].as_str() {
                    call.arguments.push_str(delta);
                    StreamEvent::Arguments {
                        output_index: Some(index),
                        delta: delta.into(),
                    }
                    .accept(tx)
                    .await?;
                }
            }
        }
        Ok(())
    }

    fn finish(self) -> anyhow::Result<ResponseOutput> {
        let reason = self.finish.context("Chat stream ended before completion")?;
        let incomplete_details = match reason.as_str() {
            "stop" | "tool_calls" => None,
            "length" => Some(json!({"reason":"max_output_tokens"})),
            _ => Some(json!({"reason":reason})),
        };
        let mut output = Vec::new();
        if !self.text.is_empty() || !self.refusal.is_empty() {
            let content = if self.refusal.is_empty() {
                ResponseContent::OutputText { text: self.text }
            } else {
                ResponseContent::Refusal {
                    refusal: self.refusal,
                }
            };
            output.push(ResponseItem::Message {
                phase: None,
                status: None,
                content: vec![content],
            });
        }
        for Call {
            id,
            name,
            arguments,
        } in self.calls.into_values()
        {
            if incomplete_details.is_none() {
                anyhow::ensure!(
                    !id.is_empty() && !name.is_empty(),
                    "Missing chat tool identity"
                );
            }
            output.push(ResponseItem::FunctionCall {
                call_id: id,
                name,
                arguments,
                namespace: None,
            });
        }
        Ok(ResponseOutput {
            id: None,
            status: None,
            incomplete_details,
            error: None,
            usage: self.usage,
            output,
        })
    }
}

impl OpenAiLlm {
    pub(super) async fn chat(
        &self,
        body: Value,
        tx: Option<&mpsc::Sender<AgentEvent>>,
    ) -> anyhow::Result<ResponseOutput> {
        let body = request(body, tx.is_some())?;
        let mut result = Completion::default();
        if tx.is_some() {
            let mut stream = self.stream::<Value>("chat/completions", &body).await?;
            while let Some(chunk) = stream.next().await {
                result.push(chunk?, tx).await?;
            }
        } else {
            result
                .push(
                    self.send("chat/completions", Some(&body))
                        .await?
                        .json()
                        .await?,
                    None,
                )
                .await?;
        }
        if self.compaction && result.finish.is_none() {
            return Err(if result.refusal.is_empty() {
                CompactionFailure::Temporary
            } else {
                CompactionFailure::Permanent
            }.into());
        }
        result.finish()
    }
}
