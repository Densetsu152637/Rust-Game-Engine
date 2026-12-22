//! Scopes, claims and the canonical binary encoding.
use super::{
    CertFingerprint, DOMAIN, MAX_CUSTOM_SCOPE_BYTES, MAX_KEY_ID_BYTES, MAX_NAME_BYTES, MAX_SCOPES,
    MAX_TOKEN_BYTES, NONCE_BYTES, SIGNATURE_BYTES, TOKEN_VERSION, TokenError,
};
use crate::text::{valid_ident, valid_text};

/// A permission a token grants. Verifiers require an exact match.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Scope {
    /// Connect to the online (lobby/matchmaking) service.
    Connect,
    /// Join `session` while its host epoch is `epoch`; game servers reject other epochs, which
    /// fences a deposed host after migration.
    JoinSession {
        /// The session being joined.
        session: u64,
        /// Host epoch the token is valid for.
        epoch: u64,
    },
    /// Take one party slot of one relay channel (consumed by the relay service through
    /// [`crate::relay::relay_authorizer`]). A credential names a *pair*, not a session: the
    /// channel is derived from the session and the two members' subjects, and the party is fixed
    /// by subject order, so a holder can occupy exactly one slot of exactly one channel.
    Relay {
        /// Session both members of the pair belong to.
        session: u64,
        /// Relay channel of the pair.
        channel: [u8; 16],
        /// Slot of the channel the holder may take.
        party: RelayParty,
    },
    /// Application-defined scope identifier.
    Custom(String),
}
/// Which of a relay channel's two slots a relay credential may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayParty {
    /// The first slot.
    A,
    /// The second slot.
    B,
}
impl RelayParty {
    fn code(self) -> u8 {
        match self {
            Self::A => 0,
            Self::B => 1,
        }
    }
    fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::A),
            1 => Some(Self::B),
            _ => None,
        }
    }
}

impl Scope {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), TokenError> {
        match self {
            Self::Connect => out.push(1),
            Self::JoinSession { session, epoch } => {
                out.push(2);
                out.extend_from_slice(&session.to_be_bytes());
                out.extend_from_slice(&epoch.to_be_bytes());
            }
            Self::Relay {
                session,
                channel,
                party,
            } => {
                out.push(3);
                out.extend_from_slice(&session.to_be_bytes());
                out.extend_from_slice(channel);
                out.push(party.code());
            }
            Self::Custom(name) => {
                if !valid_ident(name, MAX_CUSTOM_SCOPE_BYTES) {
                    return Err(TokenError::InvalidRequest("invalid custom scope"));
                }
                out.push(4);
                out.push(name.len() as u8);
                out.extend_from_slice(name.as_bytes());
            }
        }
        Ok(())
    }
    pub(super) fn decode(r: &mut Reader<'_>) -> Result<Self, TokenError> {
        Ok(match r.u8()? {
            1 => Self::Connect,
            2 => Self::JoinSession {
                session: r.u64()?,
                epoch: r.u64()?,
            },
            3 => Self::Relay {
                session: r.u64()?,
                channel: r.array()?,
                party: RelayParty::from_code(r.u8()?)
                    .ok_or(TokenError::Malformed("relay party"))?,
            },
            4 => Self::Custom(r.ident(MAX_CUSTOM_SCOPE_BYTES)?),
            _ => return Err(TokenError::Malformed("unknown scope")),
        })
    }
}

/// The authenticated statements in a token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claims {
    /// Identifier of the signing key.
    pub key_id: String,
    /// Who signed the token.
    pub issuer: String,
    /// The service the token is for.
    pub audience: String,
    /// The player the token speaks for.
    pub subject: String,
    /// Session the token was minted for, if any.
    pub session: Option<u64>,
    /// Fingerprint of the certificate the holder must present.
    pub cert_sha256: CertFingerprint,
    /// Unix seconds of issue.
    pub issued_at: u64,
    /// Unix seconds of expiry.
    pub expires_at: u64,
    /// Random value that identifies the token for replay checks.
    pub nonce: [u8; NONCE_BYTES],
    /// What the token permits.
    pub scopes: Vec<Scope>,
}

pub(super) struct Reader<'a>(pub(super) &'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], TokenError> {
        if self.0.len() < n {
            return Err(TokenError::Malformed("truncated"));
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }
    fn u8(&mut self) -> Result<u8, TokenError> {
        Ok(self.take(1)?[0])
    }
    fn u64(&mut self) -> Result<u64, TokenError> {
        let mut a = [0; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_be_bytes(a))
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], TokenError> {
        let mut a = [0; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }
    fn string(&mut self, max: usize) -> Result<&'a str, TokenError> {
        let len = usize::from(self.u8()?);
        if len == 0 || len > max {
            return Err(TokenError::Malformed("string length"));
        }
        std::str::from_utf8(self.take(len)?).map_err(|_| TokenError::Malformed("string encoding"))
    }
    fn ident(&mut self, max: usize) -> Result<String, TokenError> {
        let text = self.string(max)?;
        if !valid_ident(text, max) {
            return Err(TokenError::Malformed("identifier characters"));
        }
        Ok(text.to_owned())
    }
    fn text(&mut self, max: usize) -> Result<String, TokenError> {
        let text = self.string(max)?;
        if !valid_text(text, max) {
            return Err(TokenError::Malformed("text characters"));
        }
        Ok(text.to_owned())
    }
}

fn put_str(out: &mut Vec<u8>, text: &str) {
    // Callers validate `text.len() <= 64` first.
    out.push(text.len() as u8);
    out.extend_from_slice(text.as_bytes());
}

impl Claims {
    fn validate(&self) -> Result<(), TokenError> {
        let bad = |why| Err(TokenError::InvalidRequest(why));
        if !valid_ident(&self.key_id, MAX_KEY_ID_BYTES) {
            return bad("key id");
        }
        if !valid_ident(&self.issuer, MAX_NAME_BYTES) {
            return bad("issuer");
        }
        if !valid_ident(&self.audience, MAX_NAME_BYTES) {
            return bad("audience");
        }
        if !valid_text(&self.subject, MAX_NAME_BYTES) {
            return bad("subject");
        }
        if self.scopes.is_empty() || self.scopes.len() > MAX_SCOPES {
            return bad("scope count");
        }
        for (i, scope) in self.scopes.iter().enumerate() {
            if self.scopes[..i].contains(scope) {
                return bad("duplicate scope");
            }
        }
        if self.expires_at <= self.issued_at {
            return bad("expiry before issue");
        }
        Ok(())
    }

    pub(super) fn encode_payload(&self) -> Result<Vec<u8>, TokenError> {
        self.validate()?;
        let mut out = Vec::with_capacity(256);
        out.push(TOKEN_VERSION);
        put_str(&mut out, &self.key_id);
        put_str(&mut out, &self.issuer);
        put_str(&mut out, &self.audience);
        put_str(&mut out, &self.subject);
        match self.session {
            None => out.push(0),
            Some(session) => {
                out.push(1);
                out.extend_from_slice(&session.to_be_bytes());
            }
        }
        out.extend_from_slice(&self.cert_sha256);
        out.extend_from_slice(&self.issued_at.to_be_bytes());
        out.extend_from_slice(&self.expires_at.to_be_bytes());
        out.extend_from_slice(&self.nonce);
        out.push(self.scopes.len() as u8);
        for scope in &self.scopes {
            scope.encode(&mut out)?;
        }
        Ok(out)
    }

    fn decode_payload(payload: &[u8]) -> Result<Self, TokenError> {
        let mut r = Reader(payload);
        if r.u8()? != TOKEN_VERSION {
            return Err(TokenError::UnsupportedVersion);
        }
        let key_id = r.ident(MAX_KEY_ID_BYTES)?;
        let issuer = r.ident(MAX_NAME_BYTES)?;
        let audience = r.ident(MAX_NAME_BYTES)?;
        let subject = r.text(MAX_NAME_BYTES)?;
        let session = match r.u8()? {
            0 => None,
            1 => Some(r.u64()?),
            _ => return Err(TokenError::Malformed("session flag")),
        };
        let cert_sha256 = r.array()?;
        let issued_at = r.u64()?;
        let expires_at = r.u64()?;
        let nonce = r.array()?;
        let count = usize::from(r.u8()?);
        if count == 0 || count > MAX_SCOPES {
            return Err(TokenError::Malformed("scope count"));
        }
        let mut scopes = Vec::with_capacity(count);
        for _ in 0..count {
            scopes.push(Scope::decode(&mut r)?);
        }
        if !r.0.is_empty() {
            return Err(TokenError::Malformed("trailing bytes"));
        }
        let claims = Self {
            key_id,
            issuer,
            audience,
            subject,
            session,
            cert_sha256,
            issued_at,
            expires_at,
            nonce,
            scopes,
        };
        claims
            .validate()
            .map_err(|_| TokenError::Malformed("claims"))?;
        Ok(claims)
    }
}

/// Splits a token into validated claims, the signed payload and the signature.
pub(super) fn parse(token: &[u8]) -> Result<(Claims, &[u8], &[u8]), TokenError> {
    if token.len() > MAX_TOKEN_BYTES {
        return Err(TokenError::Malformed("too long"));
    }
    if token.len() <= SIGNATURE_BYTES {
        return Err(TokenError::Malformed("too short"));
    }
    let (payload, signature) = token.split_at(token.len() - SIGNATURE_BYTES);
    Ok((Claims::decode_payload(payload)?, payload, signature))
}

pub(super) fn signing_input(payload: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(DOMAIN.len() + payload.len());
    message.extend_from_slice(DOMAIN);
    message.extend_from_slice(payload);
    message
}
