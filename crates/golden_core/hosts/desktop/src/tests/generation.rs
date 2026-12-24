use super::*;
use serde_json::json;

fn request(id: Uuid) -> AiGenerationRequest {
    serde_json::from_value(json!({
        "id":id.to_string(),"project":"3","generation":"1",
        "selection":{"package":"studio.sample","digest":"a".repeat(64)},
        "service":"studio.sample.create@1","input":"x","images":[]
    }))
    .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn ai_cancellation_is_exclusive_and_releases_admission() {
    let host = GenerationHost {
        accounts: Default::default(),
        run: Box::new(|_, _, _, _| Box::pin(std::future::pending())),
        active: Mutex::new(None),
    };
    let id = Uuid::new_v4();
    let another = Uuid::new_v4();
    let mut first = Box::pin(host.start(
        String::new(),
        request(id),
        None,
        Some(ReviewRequest {
            history: 7,
            previous_routes: None,
        }),
    ));
    assert!(
        std::future::poll_fn(|cx| std::task::Poll::Ready(first.as_mut().poll(cx)))
            .await
            .is_pending()
    );
    assert!(!host.cancel(another));
    assert_eq!(
        host.start(String::new(), request(another), None, None)
            .await
            .err()
            .unwrap(),
        "A generation is already running."
    );
    assert!(host.cancel(id));
    assert!(!host.cancel(id));
    assert_eq!(first.await.err().unwrap(), "Generation cancelled.");
    assert!(host.active.lock().unwrap().is_none());
    let mut second = Box::pin(host.start(String::new(), request(another), None, None));
    assert!(
        std::future::poll_fn(|cx| std::task::Poll::Ready(second.as_mut().poll(cx)))
            .await
            .is_pending()
    );
    drop(second);
    assert!(host.active.lock().unwrap().is_none());
}

#[test]
fn ai_only_accepts_bounded_inline_review_frames() {
    fn sample(width: u32) -> String {
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut bytes)
            .encode(&vec![128; width as usize * 3], width, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        STANDARD.encode(bytes)
    }
    assert!(images(vec![]).unwrap().is_empty());
    assert_eq!(images(vec![sample(1024); 8]).unwrap().len(), 8);
    assert!(images(vec![sample(1025)]).is_err());
    assert!(images(vec![sample(32); 9]).is_err());
    assert!(images(vec![STANDARD.encode(vec![0; 512 * 1024 + 1])]).is_err());
    assert!(images(vec!["https://example.com/image.jpg".into()]).is_err());
    assert!(images(vec![STANDARD.encode([255, 216, 255, 1])]).is_err());
}
