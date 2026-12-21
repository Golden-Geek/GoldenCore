//! OpenAI publishes RS256 signing keys at its fixed OIDC issuer. Never follow token-supplied key URLs.
use super::*;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};

#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: String,
    crit: Option<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    aud: Audience,
    azp: Option<String>,
    exp: u64,
    iat: u64,
    nbf: Option<u64>,
    nonce: Option<String>,
    email: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Keys {
    keys: Vec<Key>,
}

#[derive(Deserialize)]
struct Key {
    kty: String,
    kid: Option<String>,
    alg: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
    n: Option<String>,
    e: Option<String>,
}

pub(super) struct Identity {
    pub subject: String,
    pub email: Option<String>,
}

const INVALID: &str = "Could not verify the ChatGPT account. Sign in again.";

pub(super) fn verify(token: &str, keys: Keys, client: &str, nonce: Option<&str>, now: u64) -> Result<Identity, String> {
    let decode = |value: &str| B64.decode(value).map_err(|_| INVALID);
    let (signed, signature) = token.rsplit_once('.').ok_or(INVALID)?;
    let (header, payload) = signed.split_once('.').ok_or(INVALID)?;
    let header: Header = serde_json::from_slice(&decode(header)?).map_err(|_| INVALID)?;
    if header.alg != "RS256" || header.kid.is_empty() || header.crit.is_some() {
        return Err(INVALID.into());
    }
    let mut matching = keys
        .keys
        .into_iter()
        .filter(|key| key.kid.as_ref() == Some(&header.kid));
    let key = matching.next().ok_or(INVALID)?;
    if matching.next().is_some()
        || key.kty != "RSA"
        || key.alg.is_some_and(|alg| alg != "RS256")
        || key.usage.is_some_and(|usage| usage != "sig")
    {
        return Err(INVALID.into());
    }
    let public = RsaPublicKeyComponents {
        n: decode(&key.n.ok_or(INVALID)?)?,
        e: decode(&key.e.ok_or(INVALID)?)?,
    };
    public
        .verify(&RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &decode(signature)?)
        .map_err(|_| INVALID)?;
    let claims: Claims = serde_json::from_slice(&decode(payload)?).map_err(|_| INVALID)?;
    let audience = match claims.aud {
        Audience::One(id) => id == client,
        Audience::Many(ids) => {
            ids.iter().any(|id| id == client) && (ids.len() == 1 || claims.azp.as_deref() == Some(client))
        }
    };
    if claims.iss != ISSUER
        || claims.sub.is_empty()
        || !audience
        || claims.azp.is_some_and(|id| id != client)
        || claims.exp <= now
        || claims.iat > now.saturating_add(60)
        || claims.nbf.is_some_and(|nbf| nbf > now)
        || nonce.is_some_and(|expected| claims.nonce.as_deref() != Some(expected))
    {
        return Err(INVALID.into());
    }
    Ok(Identity {
        subject: claims.sub,
        email: claims
            .email
            .filter(|s| !s.is_empty() && s.len() <= 320 && !s.chars().any(char::is_control)),
    })
}
