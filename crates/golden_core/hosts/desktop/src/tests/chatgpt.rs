use super::*;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

#[tokio::test(flavor = "current_thread")]
async fn ai_callback_checks_state_issued_client_and_loopback_before_exchange() {
    let attempt = oauth::Attempt::new(None).await.unwrap();
    let url = attempt.url("urn:uuid:test", "Desktop Product", None);
    let params = url.query_pairs().collect::<std::collections::HashMap<_, _>>();
    assert_eq!(params["client_id"], "dynamic_agent_client");
    assert_eq!(params["agent_name_hint"], "Desktop Product");
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(params["code_challenge"].len(), 43);
    assert_eq!(params["resource"], RESOURCE);
    assert_ne!(params["state"], params["nonce"]);
    assert!(!params.contains_key("code_verifier"));
    let redirect = reqwest::Url::parse(&params["redirect_uri"]).unwrap();
    assert_eq!(redirect.host_str(), Some("127.0.0.1"));
    assert_eq!(redirect.path(), "/auth/callback");
    let send = async {
        for query in [
            "state=wrong&code=not-used".to_string(),
            format!("state={}&code=ok&client_id=issued", attempt.state),
        ] {
            let mut socket = TcpStream::connect(("127.0.0.1", redirect.port().unwrap()))
                .await
                .unwrap();
            socket
                .write_all(
                    format!(
                        "GET /auth/callback?{query} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                        redirect.port().unwrap()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut response = String::new();
            socket.read_to_string(&mut response).await.unwrap();
            assert!(!response.contains(&attempt.state));
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(attempt.callback(), send) })
        .await
        .unwrap();
    let grant = result.unwrap();
    assert_eq!(grant.client, "issued");
    assert_eq!(grant.code, "ok");
    let repeat = oauth::Attempt::new(Some(grant.client)).await.unwrap();
    let url = repeat.url("urn:uuid:test", "Desktop Product", Some("retained"));
    assert!(!url.as_str().contains("agent_name_hint"));
    assert_ne!(attempt.state, repeat.state);
    assert!(url.as_str().contains("id_token_hint=retained"));
    let redirect = url.query_pairs().find(|(k, _)| k == "redirect_uri").unwrap().1;
    let port = reqwest::Url::parse(&redirect).unwrap().port().unwrap();
    let wrong = async {
        let mut socket = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        socket.write_all(format!("GET /auth/callback?state={}&code=ok&client_id=different HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",repeat.state).as_bytes()).await.unwrap();
    };
    let (reply, ()) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(repeat.callback(), wrong) })
        .await
        .unwrap();
    assert!(reply.is_err());
}

#[test]
fn ai_signed_identity_requires_matching_audience_nonce_and_lifetime() {
    // Test-only signed JWT and public JWK. No private key or user data.
    let fixture: serde_json::Value = serde_json::from_str(include_str!("chatgpt-token.json")).unwrap();
    let token = fixture["token"].as_str().unwrap();
    let keys = || serde_json::from_value(fixture.clone()).unwrap();
    let now = 1800000010;
    let verify = |token: &str, client: &str, nonce: &str, at| identity::verify(token, keys(), client, Some(nonce), at);
    assert_eq!(
        verify(token, "test-client", "test-nonce", now).unwrap().subject,
        "test-subject"
    );
    assert!(verify(token, "different", "test-nonce", now).is_err());
    assert!(verify(token, "test-client", "wrong", now).is_err());
    assert!(verify(token, "test-client", "test-nonce", 1800003600).is_err());
    assert!(verify(&format!("{token}a"), "test-client", "test-nonce", now).is_err());
}

fn tokens() -> oauth::Tokens {
    oauth::Tokens {
        access_token: "test-access".into(),
        refresh_token: Some("test-refresh".into()),
        id_token: Some("test-id".into()),
        token_type: "Bearer".into(),
        expires_in: 3600,
        scope: Some("resource.invoke chatgpt.tokens.use.direct".into()),
    }
}

#[test]
fn ai_account_rotation_and_catalog_require_plan_access() {
    let first = Session::from_response(tokens(), None).unwrap();
    let mut next = tokens();
    next.refresh_token = Some("replacement".into());
    next.id_token = None;
    next.scope = None;
    let second = Session::from_response(next, Some(&first)).unwrap();
    assert_eq!(second.refresh, "replacement");
    assert_eq!(second.id_token, "test-id");
    let mut denied = tokens();
    denied.scope = Some("openid profile offline_access".into());
    assert!(Session::from_response(denied, Some(&first)).is_err());
    let models = catalog(&json!({"models":[
        {"slug":"hidden","visibility":"hide"},
        {"slug":"second","display_name":"Preferred","visibility":"list"},
        {"slug":"first","visibility":"list"}]}))
    .unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].name, "Preferred");
    assert_eq!(models[1].slug, "first");
}

#[cfg(windows)]
#[test]
fn ai_protected_account_records_keep_registrations_separate() {
    let temp = tempfile::tempdir().unwrap();
    let open = || Store::at(temp.path().to_owned());
    let mut store = open().unwrap();
    let host = store.vault.host.clone();
    let identity = |id: &str| identity::Identity {
        subject: id.into(),
        email: Some("demo@example.invalid".into()),
    };
    let session = || Session::from_response(tokens(), None).unwrap();
    for client in ["issued-a", "issued-b"] {
        store
            .vault
            .register(None, client.into(), identity("same"), session())
            .unwrap();
    }
    let status = store.vault.status();
    assert_ne!(status.accounts[0].label, status.accounts[1].label);
    let public = serde_json::to_string(&status).unwrap();
    for secret in ["test-refresh", "test-access", "test-id", "issued-a", "issued-b"] {
        assert!(!public.contains(secret));
    }
    let id = status.accounts[0].id.clone();
    assert!(
        store
            .vault
            .register(Some(&id), "issued-b".into(), identity("same"), session())
            .is_err()
    );
    assert!(
        store
            .vault
            .register(Some(&id), "issued-a".into(), identity("different"), session())
            .is_err()
    );
    store.save().unwrap();
    assert!(open().is_err());
    drop(store);
    let encrypted = std::fs::read(temp.path().join("chatgpt.bin")).unwrap();
    assert!(!String::from_utf8_lossy(&encrypted).contains("test-refresh"));
    let mut restored = open().unwrap();
    assert_eq!(restored.vault.host, host);
    assert_eq!(
        restored.vault.account(&id).unwrap().session.as_ref().unwrap().refresh,
        "test-refresh"
    );
    restored.vault.account(&id).unwrap().session = None;
    restored.save().unwrap();
    drop(restored);
    let status = open().unwrap().vault.status();
    assert!(!status.accounts[0].connected && status.accounts[1].connected);
}
