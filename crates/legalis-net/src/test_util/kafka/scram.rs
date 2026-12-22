//! The server side of SASL PLAIN and SCRAM (RFC 5802) for the mock broker.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;

use crate::kafka::SaslMechanism;
use crate::kafka::sasl::{ScramHash, attributes, constant_time_eq};

/// A user the mock accepts.
#[derive(Clone)]
pub(super) struct MockUser {
    pub(super) name: String,
    pub(super) password: zeroize::Zeroizing<String>,
}

/// Check a PLAIN message (`authzid NUL authcid NUL password`).
pub(super) fn check_plain(users: &[MockUser], message: &[u8]) -> Result<String, String> {
    let mut parts = message.split(|b| *b == 0);
    let (Some(authzid), Some(user), Some(password), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("a malformed PLAIN message".to_string());
    };
    let user = std::str::from_utf8(user).map_err(|_| "a non-UTF-8 user".to_string())?;
    if !authzid.is_empty() && authzid != user.as_bytes() {
        return Err("an authorization id other than the user".to_string());
    }
    let ok = users
        .iter()
        .any(|u| u.name == user && constant_time_eq(u.password.as_bytes(), password));
    if ok {
        Ok(user.to_string())
    } else {
        Err("Authentication failed: Invalid username or password".to_string())
    }
}

/// A SCRAM exchange in progress.
pub(super) struct ScramServer {
    hash: ScramHash,
    user: MockUser,
    salt: Vec<u8>,
    iterations: u32,
    client_first_bare: String,
    server_first: String,
    nonce: String,
}

impl ScramServer {
    /// Handle the client-first message; returns the server-first message.
    pub(super) fn start(
        mechanism: SaslMechanism,
        users: &[MockUser],
        iterations: u32,
        server_nonce: &str,
        client_first: &[u8],
    ) -> Result<(Self, Vec<u8>), String> {
        let hash = ScramHash::of(mechanism).ok_or("not a SCRAM mechanism")?;
        let text =
            std::str::from_utf8(client_first).map_err(|_| "a non-UTF-8 client-first message")?;
        let bare = text
            .strip_prefix("n,,")
            .ok_or("the mock supports only the GS2 header \"n,,\"")?;
        let attrs = attributes(bare)?;
        let name = attrs
            .iter()
            .find(|(k, _)| *k == 'n')
            .map(|(_, v)| v.replace("=2C", ",").replace("=3D", "="))
            .ok_or("no user name")?;
        let client_nonce = attrs
            .iter()
            .find(|(k, _)| *k == 'r')
            .map(|(_, v)| (*v).to_string())
            .ok_or("no nonce")?;
        let user = users
            .iter()
            .find(|u| u.name == name)
            .cloned()
            .ok_or_else(|| "Authentication failed: Invalid user credentials".to_string())?;
        let salt = format!("legalis-mock-salt-{name}").into_bytes();
        let nonce = format!("{client_nonce}{server_nonce}");
        let server_first = format!("r={nonce},s={},i={iterations}", B64.encode(&salt));
        let message = server_first.clone().into_bytes();
        Ok((
            Self {
                hash,
                user,
                salt,
                iterations,
                client_first_bare: bare.to_string(),
                server_first,
                nonce,
            },
            message,
        ))
    }

    /// Verify the client-final message; returns the server-final message
    /// and the authenticated user.
    pub(super) fn finish(&self, client_final: &[u8]) -> Result<(Vec<u8>, String), String> {
        let text =
            std::str::from_utf8(client_final).map_err(|_| "a non-UTF-8 client-final message")?;
        let (without_proof, proof) = text
            .rsplit_once(",p=")
            .ok_or("no proof in the client-final message")?;
        let attrs = attributes(without_proof)?;
        if !attrs.iter().any(|(k, v)| *k == 'c' && *v == "biws") {
            return Err("unexpected channel binding".to_string());
        }
        if !attrs.iter().any(|(k, v)| *k == 'r' && *v == self.nonce) {
            return Err("the nonce does not match".to_string());
        }
        let proof = B64.decode(proof).map_err(|_| "the proof is not base64")?;
        let salted = self.hash.salted_password(
            self.user.password.as_bytes(),
            &self.salt,
            self.iterations,
        )?;
        let client_key = self.hash.hmac(&salted, b"Client Key")?;
        let stored_key = self.hash.hash(&client_key)?;
        let auth_message = format!(
            "{},{},{without_proof}",
            self.client_first_bare, self.server_first
        );
        let client_signature = self.hash.hmac(&stored_key, auth_message.as_bytes())?;
        if proof.len() != client_signature.len() {
            return Err("Authentication failed during authentication due to invalid credentials with SASL mechanism".to_string());
        }
        let recovered: Vec<u8> = proof
            .iter()
            .zip(client_signature.iter())
            .map(|(a, b)| a ^ b)
            .collect();
        if !constant_time_eq(&self.hash.hash(&recovered)?, &stored_key) {
            return Err("Authentication failed during authentication due to invalid credentials with SASL mechanism".to_string());
        }
        let server_key = self.hash.hmac(&salted, b"Server Key")?;
        let signature = self.hash.hmac(&server_key, auth_message.as_bytes())?;
        Ok((
            format!("v={}", B64.encode(signature.as_slice())).into_bytes(),
            self.user.name.clone(),
        ))
    }
}
