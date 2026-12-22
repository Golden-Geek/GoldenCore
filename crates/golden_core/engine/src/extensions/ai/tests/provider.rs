use super::*;

#[test]
fn ai_chatgpt_reasoning_is_host_selected_and_optional() {
    let account = || Connection::chatgpt("chosen-model", "fake-access", 8192).unwrap();
    for effort in ["default", "low", "medium", "high"] {
        let connection = account().with_chatgpt_reasoning(effort).unwrap();
        let request = connection
            .build(
                Request {
                    prompt: Prompt {
                        instructions: "Return JSON".into(),
                        input: "Use another effort".into(),
                    },
                    schema: json!({"type":"object"}),
                },
                &[],
            )
            .unwrap()
            .build()
            .unwrap();
        let body: Value = serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
        if effort == "default" {
            assert!(body.get("reasoning").is_none());
        } else {
            assert_eq!(body["reasoning"], json!({"effort":effort}));
        }
        assert_eq!(body["model"], "chosen-model");
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert_eq!(body["max_output_tokens"], 8192);
    }
    assert!(account().with_chatgpt_reasoning("arbitrary").is_err());
    for provider in [Provider::OpenAI, Provider::Anthropic] {
        let connection = Connection::new(provider, "model", "fake-access", 8192).unwrap();
        assert!(connection.with_chatgpt_reasoning("high").is_err());
    }
}

#[test]
fn ai_chatgpt_stream_requires_a_complete_terminal_event() {
    let connection = Connection::chatgpt("chosen-model", "fake-access", 2048).unwrap();
    let request = connection
        .build(
            Request {
                prompt: Prompt {
                    instructions: "Describe the image".into(),
                    input: "Describe".into(),
                },
                schema: json!({"type":"object"}),
            },
            &[],
        )
        .unwrap()
        .build()
        .unwrap();
    let body: Value = serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
    assert_eq!(body["stream"], true);
    assert_eq!(body["store"], false);
    assert!(body.get("reasoning").is_none());
    assert_eq!(
        body["input"],
        json!([{"role":"user","content":[{"type":"input_text","text":"Describe"}]}])
    );
    assert_eq!(request.url().as_str(), "https://api.openai.com/v1/responses");
    assert!(!format!("{request:?}").contains("fake-access"));
    let event = json!({"type":"response.completed","response":{"status":"completed",
        "output":[{"type":"message","content":[{"type":"output_text","text":"café"}]}],
        "usage":{"input_tokens":11,"output_tokens":3}}});
    let wire = format!(
        ": keepalive\r\n\r\ndata: {{\"type\":\"response.output_text.delta\",\"delta\":\"wrong\"}}\n\nevent: response.completed\r\ndata: {event}\r\n\r\n"
    );
    for size in [1, 5, 64, wire.len()] {
        let mut events = stream::Events::default();
        let mut answers = wire
            .as_bytes()
            .chunks(size)
            .filter_map(|chunk| events.push(chunk).unwrap());
        assert_eq!(
            answers.next().unwrap(),
            (
                "café".to_owned(),
                Usage {
                    input_tokens: 11,
                    output_tokens: 3
                }
            )
        );
        assert!(answers.next().is_none());
    }
    for terminal in [
        "[DONE]",
        r#"{"type":"response.incomplete"}"#,
        r#"{"type":"error"}"#,
        r#"{"type":"response.completed","response":{"status":"failed"}}"#,
    ] {
        assert!(
            stream::Events::default()
                .push(format!("data: {terminal}\n\n").as_bytes())
                .is_err()
        );
    }
    let mut limit = stream::Events::default();
    let issue=limit.push(b"data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\"}}}\n\n").unwrap_err();
    assert_eq!(issue.code, DiagnosticCode::Busy);
    assert!(stream::Events::default().push(&vec![b'x'; LIMIT + 1]).is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn ai_provider_builds_fixed_routes_without_leaking_keys() {
    for provider in [Provider::OpenAI, Provider::Anthropic] {
        let connection = Connection::new(provider, "model-1", "private-secret", 1800).unwrap();
        let request = connection
            .build(
                Request {
                    prompt: Prompt {
                        instructions: "Return a hex color".into(),
                        input: "snow".into(),
                    },
                    schema: json!({"type":"object"}),
                },
                &[],
            )
            .unwrap()
            .build()
            .unwrap();
        let bytes = request.body().unwrap().as_bytes().unwrap();
        let body: Value = serde_json::from_slice(bytes).unwrap();
        assert!(!body.to_string().contains("private-secret"));
        assert!(!format!("{request:?}").contains("private-secret"));
        assert_eq!(body["model"], "model-1");
        match provider {
            Provider::OpenAI => {
                assert_eq!(request.url().as_str(), "https://api.openai.com/v1/responses");
                assert_eq!(request.headers()["authorization"], "Bearer private-secret");
                assert_eq!(body["max_output_tokens"], 1800);
                assert_eq!(body["store"], false);
                assert_eq!(body["text"]["format"]["strict"], true);
                assert_eq!(body["input"], "snow");
            }
            Provider::Anthropic => {
                assert_eq!(request.url().as_str(), "https://api.anthropic.com/v1/messages");
                assert_eq!(request.headers()["x-api-key"], "private-secret");
                assert_eq!(body["max_tokens"], 1800);
                assert_eq!(body["output_config"]["format"]["schema"]["type"], "object");
                assert_eq!(body["messages"][0]["content"], "snow");
            }
        }
        assert!(Connection::new(provider, "../other", "secret", 100).is_err());
        assert!(Connection::new(provider, "model", "bad\nkey", 100).is_err());
        assert!(Connection::new(provider, "model", "secret", 0).is_err());
    }
}

#[test]
fn ai_image_inputs_are_inline_and_bounded() {
    let samples = [vec![255, 216, 255, 1]];
    let open = image_prompt(Provider::OpenAI, "frame 42", &samples).unwrap();
    assert_eq!(open[0]["content"][0]["image_url"], "data:image/jpeg;base64,/9j/AQ==");
    assert_eq!(open[0]["content"][1]["text"], "frame 42");
    let claude = image_prompt(Provider::Anthropic, "frame 42", &samples).unwrap();
    assert_eq!(claude[0]["source"]["data"], "/9j/AQ==");
    assert_eq!(claude[1]["text"], "frame 42");
    assert!(image_prompt(Provider::OpenAI, "frame 42", &[vec![0; 4]]).is_err());
    assert!(image_prompt(Provider::Anthropic, "frame 42", &vec![samples[0].clone(); 9]).is_err());
}

#[test]
fn ai_provider_parses_usage_and_refuses_partial_results() {
    let mut open = json!({"status":"completed","output":[{"type":"reasoning"},{"type":"message",
        "content":[{"type":"output_text","text":"{}"}]}],"usage":{"input_tokens":5,"output_tokens":2}});
    let mut anthropic = json!({"stop_reason":"end_turn","content":[{"type":"text","text":"{}"}],
        "usage":{"input_tokens":1,"cache_read_input_tokens":3,"cache_creation_input_tokens":1,"output_tokens":2}});
    for (provider, response) in [(Provider::OpenAI, &open), (Provider::Anthropic, &anthropic)] {
        assert_eq!(
            parse(provider, response).unwrap(),
            (
                "{}".to_owned(),
                Usage {
                    input_tokens: 5,
                    output_tokens: 2
                }
            )
        );
    }
    open["status"] = json!("incomplete");
    anthropic["stop_reason"] = json!("max_tokens");
    assert!(parse(Provider::OpenAI, &open).is_err());
    assert!(parse(Provider::Anthropic, &anthropic).is_err());
    open["status"] = json!("completed");
    open["output"][1]["content"][0] = json!({"type":"refusal","refusal":"sensitive"});
    anthropic["stop_reason"] = json!("refusal");
    for (provider, response) in [(Provider::OpenAI, &open), (Provider::Anthropic, &anthropic)] {
        let issue = parse(provider, response).unwrap_err();
        assert_eq!(issue.code, DiagnosticCode::Rejected);
        assert!(!issue.message.contains("sensitive"));
    }
    assert_eq!(status(401).unwrap_err().code, DiagnosticCode::PermissionDenied);
    assert_eq!(status(429).unwrap_err().code, DiagnosticCode::Busy);
    assert!(status(302).is_err());
}
