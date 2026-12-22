use super::*;
use golden_engine::extensions::ai::{Prompt, Request};
use serde_json::json;

fn sample() -> Request {
    Request {
        prompt: Prompt {
            instructions: "Return an object.".into(),
            input: "Choose the number 7.".into(),
        },
        schema: json!({"type":"object","properties":{"answer":{"type":"integer"}},"required":["answer"],"additionalProperties":false}),
    }
}

#[test]
fn ai_local_completion_rejects_truncation_and_unsupported_vision() {
    let mut model = lm_studio::Model {
        key: "studio/text".into(),
        name: "Text".into(),
        vision: false,
        loaded: true,
        can_skip_reasoning: false,
    };
    let text = lm_studio::completion(&model, 128, true, sample(), &[]).unwrap();
    assert_eq!(text["model"], "studio/text");
    assert_eq!(text["response_format"]["json_schema"]["schema"], sample().schema);
    assert_eq!(text["messages"][1]["content"], "Choose the number 7.");
    assert_eq!(text["max_tokens"], 128);
    assert!(text.get("reasoning_effort").is_none());
    model.can_skip_reasoning = true;
    let default_effort = lm_studio::completion(&model, 128, false, sample(), &[]).unwrap();
    assert_eq!(text, default_effort);
    let fast = lm_studio::completion(&model, 128, true, sample(), &[]).unwrap();
    assert_eq!(fast["reasoning_effort"], "none");
    let images = [vec![255, 216, 255, 1]];
    assert!(lm_studio::completion(&model, 128, true, sample(), &images).is_err());
    model.vision = true;
    let image = lm_studio::completion(&model, 128, true, sample(), &images).unwrap();
    assert_eq!(image["reasoning_effort"], "none");
    assert_eq!(
        image["messages"][1]["content"][0]["image_url"]["url"],
        "data:image/jpeg;base64,/9j/AQ=="
    );
    let mut response = json!({"choices":[{"finish_reason":"stop","message":{"content":"{}"}}],
        "usage":{"prompt_tokens":12,"completion_tokens":2}});
    let (answer, usage) = lm_studio::result(&serde_json::to_vec(&response).unwrap()).unwrap();
    assert_eq!(answer, "{}");
    assert_eq!((usage.input_tokens, usage.output_tokens), (12, 2));
    response["choices"][0]["finish_reason"] = json!("length");
    assert!(lm_studio::result(&serde_json::to_vec(&response).unwrap()).is_err());
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires an installed local language model selected by GOLDEN_TEST_LM_MODEL"]
async fn ai_generate_local_answer() {
    let key = std::env::var("GOLDEN_TEST_LM_MODEL").expect("Select an installed model before running this test");
    let (output, usage) = lm_studio::LocalServer::new(1234)
        .unwrap()
        .generate(&key, 1024, false, sample(), &[])
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&output).unwrap(),
        json!({"answer":7})
    );
    assert!(usage.input_tokens > 0 && usage.output_tokens > 0);
    println!("{key}: {usage:?}");
}

#[cfg(windows)]
#[test]
fn ai_credential_lifecycle_on_a_disposable_target() {
    let name = target(&format!("test-{}", uuid::Uuid::new_v4()), Provider::OpenAI);
    struct Cleanup<'a>(&'a str);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = credentials::forget(self.0);
        }
    }
    assert!(credentials::read(&name).unwrap().is_none());
    let _cleanup = Cleanup(&name);
    credentials::write(&name, "test-one").unwrap();
    assert_eq!(credentials::read(&name).unwrap().as_deref(), Some("test-one"));
    credentials::write(&name, "test-two").unwrap();
    assert!(credentials::write(&name, "bad\nvalue").is_err());
    assert_eq!(credentials::read(&name).unwrap().as_deref(), Some("test-two"));
    credentials::forget(&name).unwrap();
    credentials::forget(&name).unwrap();
    assert!(credentials::read(&name).unwrap().is_none());
}

#[test]
fn ai_lm_studio_distinguishes_loaded_vision_and_embedding_models() {
    let list=lm_studio::parse(br#"{"models":[
        {"type":"embedding","key":"embed"},
        {"type":"llm","key":"publisher/text","loaded_instances":[]},
        {"type":"llm","key":"publisher/vision","display_name":"Vision","capabilities":{"vision":true,"reasoning":{"allowed_options":["off","on"]}},"loaded_instances":[{"id":"vl"}]}
    ]}"#).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].name, "Vision");
    assert!(list[0].loaded && list[0].vision);
    assert!(list[0].can_skip_reasoning);
    assert!(!list[1].can_skip_reasoning);
    assert_eq!(list[1].key, "publisher/text");
    assert!(!list[1].loaded && !list[1].vision);
    assert!(
        lm_studio::parse(br#"{"models":[{"type":"embedding","key":"embed"}]}"#)
            .unwrap()
            .is_empty()
    );
    assert!(lm_studio::parse(br#"{"data":[]}"#).is_err());
    assert!(lm_studio::LocalServer::new(0).is_err());
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires an LM Studio server on loopback"]
async fn ai_discover_local_models() {
    let models = lm_studio::LocalServer::new(1234).unwrap().list().await.unwrap();
    println!("Available language models: {models:?}");
}
