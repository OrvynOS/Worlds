//! World sessions are opened with a token Orvyn's API signs (HMAC-SHA256 with the key both share):
//! which game, which player, which model and world, and for how long. The server trusts nothing
//! else from the client.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine as _};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Claims {
    /// Session id (Orvyn's record of it).
    pub sid: String,
    pub game: String,
    pub account: String,
    /// A model on this server ("dream" is built in).
    pub model: String,
    pub prompt: String,
    /// The world's starting image (https URL), for models that start from one.
    #[serde(default)]
    pub image: Option<String>,
    /// Longest the session may run.
    pub seconds: u32,
    pub width: u32,
    pub height: u32,
    /// Expiry of the token itself (unix seconds): connect before then.
    pub exp: u64,
}

fn mac(key: &str, what: &str) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("any key length");
    m.update(what.as_bytes());
    m.finalize().into_bytes().to_vec()
}

pub fn sign(key: &str, claims: &Claims) -> String {
    let body = B64.encode(serde_json::to_vec(claims).expect("claims"));
    let sig = B64.encode(mac(key, &format!("world:{body}")));
    format!("{body}.{sig}")
}

pub fn verify(key: &str, token: &str, now: u64) -> Result<Claims, &'static str> {
    let (body, sig) = token.split_once('.').ok_or("malformed token")?;
    let want = mac(key, &format!("world:{body}"));
    let got = B64.decode(sig).map_err(|_| "malformed token")?;
    // Constant-time compare.
    if got.len() != want.len() || got.iter().zip(&want).fold(0u8, |a, (x, y)| a | (x ^ y)) != 0 {
        return Err("invalid token");
    }
    let claims: Claims = serde_json::from_slice(&B64.decode(body).map_err(|_| "malformed token")?).map_err(|_| "malformed token")?;
    if claims.exp < now {
        return Err("this session link has expired; start again");
    }
    if claims.seconds == 0 || claims.seconds > 3600 || !(64..=1920).contains(&claims.width) || !(64..=1080).contains(&claims.height) {
        return Err("invalid session");
    }
    Ok(claims)
}

/// Sign a usage report to Orvyn's API.
pub fn sign_report(key: &str, body: &str) -> String {
    hex::encode(mac(key, &format!("usage:{body}")))
}
