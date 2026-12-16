// SPDX-License-Identifier: Apache-2.0
//! Alerts a computer pushes to a paired phone while the phone can't reach it.
//!
//! The computer posts each alert straight to a push server the person chose
//! (Web Push, RFC 8030), which hands it to the push app on the phone (a
//! UnifiedPush distributor, such as ntfy), which hands it to Øphio. None of
//! them may read it, and the phone must not believe one the computer didn't
//! send. So each alert is:
//!
//! 1. written as a [`Message`]: an increasing sequence number and the same
//!    [`AlertServerFrame`] the alerts connection would have carried;
//! 2. signed with the computer's push key ([`Signer`]), over the phone's
//!    device id and its push key as well, so it can't be passed to another
//!    phone or another pairing;
//! 3. padded to one fixed size, so its length says nothing about it;
//! 4. locked for the phone's push key for this computer ([`Recipient`]) with
//!    RFC 8291 Web Push encryption (`aes128gcm`: P-256 key agreement, HKDF,
//!    AES-128-GCM), which every Web Push server carries.
//!
//! The phone's push library unlocks it; the phone then checks the signature
//! against the key the computer gave it over their pinned connection
//! ([`verify`]), and refuses one it has seen before ([`Window`]).
//!
//! Each request also carries the computer's [`Vapid`] identification (RFC
//! 8292), which some push servers require.
//!
//! Every sealed alert is exactly [`SEALED_LEN`] bytes, which fits the
//! 4,096 bytes every Web Push and UnifiedPush server carries.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use p256::elliptic_curve::sec1::ToSec1Point;
use protocol::{
    DeviceId,
    alerts::{Alert, AlertServerFrame},
};
use ring::{
    aead, hkdf,
    rand::SecureRandom,
    signature::{self, KeyPair},
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// The size of every sealed alert, in bytes.
pub const SEALED_LEN: usize = 2800;
/// How long a pushed alert stays believable, by the phone's clock, after
/// the computer numbered it: two days, longer than any push service keeps
/// one waiting.
pub const MAX_AGE_MS: i64 = 2 * 24 * 60 * 60 * 1000;
/// How many recent sequence numbers the phone remembers for each computer.
pub const WINDOW: usize = 512;

const SALT: usize = 16;
/// An uncompressed P-256 public key.
const PUBLIC: usize = 65;
const HEADER: usize = SALT + 4 + 1 + PUBLIC;
const TAG: usize = 16;
/// The record's plaintext: the signed body, the final-record delimiter and
/// zero padding.
const PLAIN: usize = SEALED_LEN - HEADER - TAG;
const SIGNATURE: usize = 64;
const LENGTH: usize = 2;
/// The largest message, as JSON, that fits.
pub const MAX_BODY: usize = PLAIN - 1 - LENGTH - SIGNATURE;
/// The record size the header names: any single record up to this fits.
const RECORD_SIZE: u32 = 4096;
const CONTEXT: &[u8] = b"ophio push v1\0";
/// The shortest a question is cut to before it is left off.
const SHORTEST_QUESTION: usize = 80;

/// What went wrong sealing or opening a pushed alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the alert is too large to push")]
    TooLarge,
    #[error("only raised, resolved and handled alerts are pushed")]
    NotPushable,
    #[error("the push key is not a valid P-256 key")]
    BadKey,
    #[error("the alert is not sealed for this phone")]
    NotForMe,
    #[error("the alert's signature does not check")]
    BadSignature,
    #[error("the pushed alert is malformed")]
    Malformed,
    #[error("no secure random numbers")]
    Random,
}
pub type Result<T> = std::result::Result<T, Error>;

/// One pushed alert, as it is signed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    /// Larger for each push to the phone: the computer's clock in
    /// milliseconds, or one past the last if that isn't larger.
    pub seq: u64,
    /// What the alerts connection would have said: [`AlertServerFrame::Raised`],
    /// [`AlertServerFrame::Resolved`] or [`AlertServerFrame::Handled`].
    pub frame: AlertServerFrame,
}

fn pushable(frame: &AlertServerFrame) -> bool {
    matches!(
        frame,
        AlertServerFrame::Raised { .. }
            | AlertServerFrame::Resolved { .. }
            | AlertServerFrame::Handled { .. }
    )
}

/// The computer's push signing key.
pub struct Signer(signature::Ed25519KeyPair);
impl Signer {
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self> {
        signature::Ed25519KeyPair::from_seed_unchecked(seed)
            .map(Self)
            .map_err(|_| Error::BadKey)
    }
    /// The public key the phone checks pushed alerts with.
    pub fn public(&self) -> [u8; 32] {
        let mut out = [0; 32];
        out.copy_from_slice(self.0.public_key().as_ref());
        out
    }
}
impl std::fmt::Debug for Signer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Signer(..)")
    }
}

/// The phone's push key for one computer, as the computer holds it.
#[derive(Clone, PartialEq, Eq)]
pub struct Recipient {
    public: [u8; PUBLIC],
    auth: [u8; 16],
}
impl Recipient {
    /// From the base64url key and authentication secret the phone sent.
    pub fn from_base64(key: &str, auth: &str) -> Result<Self> {
        let key = B64.decode(key).map_err(|_| Error::BadKey)?;
        let auth = B64.decode(auth).map_err(|_| Error::BadKey)?;
        let public: [u8; PUBLIC] = key.try_into().map_err(|_| Error::BadKey)?;
        let auth: [u8; 16] = auth.try_into().map_err(|_| Error::BadKey)?;
        point(&public)?;
        Ok(Self { public, auth })
    }
}
impl std::fmt::Debug for Recipient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Recipient(..)")
    }
}

/// The phone's push key for one computer, private half included.
pub struct Receiver {
    secret: p256::SecretKey,
    public: [u8; PUBLIC],
    auth: [u8; 16],
}
impl Receiver {
    /// A new key. Returns the private half's bytes too, for the phone to
    /// lock away.
    pub fn generate(random: &dyn SecureRandom) -> Result<(Self, Zeroizing<[u8; 32]>)> {
        let (secret, _) = key_pair(random)?;
        let mut auth = [0; 16];
        random.fill(&mut auth).map_err(|_| Error::Random)?;
        let private = Zeroizing::new(<[u8; 32]>::from(secret.to_bytes()));
        Ok((Self::from_parts(&private, auth)?, private))
    }
    /// From the private half's bytes and the authentication secret.
    pub fn from_parts(private: &[u8; 32], auth: [u8; 16]) -> Result<Self> {
        let secret = p256::SecretKey::from_slice(private).map_err(|_| Error::BadKey)?;
        let public = encoded(&secret.public_key());
        Ok(Self {
            secret,
            public,
            auth,
        })
    }
    /// The public key, uncompressed, in base64url.
    pub fn public_base64(&self) -> String {
        B64.encode(self.public)
    }
    /// The authentication secret, in base64url.
    pub fn auth_base64(&self) -> String {
        B64.encode(self.auth)
    }
    /// What the computer seals for.
    pub fn recipient(&self) -> Recipient {
        Recipient {
            public: self.public,
            auth: self.auth,
        }
    }
}
impl std::fmt::Debug for Receiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Receiver(..)")
    }
}

fn point(bytes: &[u8; PUBLIC]) -> Result<p256::PublicKey> {
    if bytes[0] != 4 {
        return Err(Error::BadKey);
    }
    p256::PublicKey::from_sec1_bytes(bytes).map_err(|_| Error::BadKey)
}

fn encoded(public: &p256::PublicKey) -> [u8; PUBLIC] {
    let point = public.to_sec1_point(false);
    let mut out = [0; PUBLIC];
    out.copy_from_slice(point.as_bytes());
    out
}

/// A fresh key pair from secure random bytes.
fn key_pair(random: &dyn SecureRandom) -> Result<(p256::SecretKey, [u8; PUBLIC])> {
    // A random 32 bytes is a valid scalar but for about one in 2^32 tries.
    for _ in 0..8 {
        let mut bytes = Zeroizing::new([0u8; 32]);
        random.fill(bytes.as_mut()).map_err(|_| Error::Random)?;
        if let Ok(secret) = p256::SecretKey::from_slice(bytes.as_ref()) {
            let public = encoded(&secret.public_key());
            return Ok((secret, public));
        }
    }
    Err(Error::Random)
}

/// An HKDF output length.
struct Len(usize);
impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}
fn expand(prk: &hkdf::Prk, info: &[&[u8]], out: &mut [u8]) {
    prk.expand(info, Len(out.len()))
        .and_then(|okm| okm.fill(out))
        .expect("HKDF output lengths are fixed and small");
}

/// RFC 8291 section 3.4 and RFC 8188 section 2.2: the content key and nonce.
fn content_keys(
    shared: &[u8],
    auth: &[u8; 16],
    receiver: &[u8; PUBLIC],
    sender: &[u8; PUBLIC],
    salt: &[u8],
) -> (Zeroizing<[u8; 16]>, [u8; 12]) {
    let prk_key = hkdf::Salt::new(hkdf::HKDF_SHA256, auth).extract(shared);
    let mut ikm = Zeroizing::new([0u8; 32]);
    expand(
        &prk_key,
        &[b"WebPush: info\0", receiver, sender],
        ikm.as_mut(),
    );
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm.as_ref());
    let mut cek = Zeroizing::new([0u8; 16]);
    expand(&prk, &[b"Content-Encoding: aes128gcm\0"], cek.as_mut());
    let mut nonce = [0u8; 12];
    expand(&prk, &[b"Content-Encoding: nonce\0"], &mut nonce);
    (cek, nonce)
}

fn signed(device: &DeviceId, receiver: &[u8; PUBLIC], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(CONTEXT.len() + 16 + PUBLIC + body.len());
    out.extend_from_slice(CONTEXT);
    out.extend_from_slice(device.as_uuid().as_bytes());
    out.extend_from_slice(receiver);
    out.extend_from_slice(body);
    out
}

/// Seals `message` for the phone `device` holding `to`'s private half.
/// A raised alert too large to fit loses its question's original wording,
/// then is cut shorter, then loses the question, then other optional words,
/// in that order; one still too large is refused.
pub fn seal(
    message: &Message,
    device: &DeviceId,
    to: &Recipient,
    signer: &Signer,
    random: &dyn SecureRandom,
) -> Result<Vec<u8>> {
    if !pushable(&message.frame) {
        return Err(Error::NotPushable);
    }
    let body = fitted(message)?;
    let signature = signer.0.sign(&signed(device, &to.public, &body));
    let mut record = Zeroizing::new(Vec::with_capacity(PLAIN + TAG));
    let length = u16::try_from(body.len()).map_err(|_| Error::TooLarge)?;
    record.extend_from_slice(&length.to_be_bytes());
    record.extend_from_slice(&body);
    record.extend_from_slice(signature.as_ref());
    record.push(2);
    record.resize(PLAIN, 0);

    let receiver = point(&to.public)?;
    let (ephemeral, sender) = key_pair(random)?;
    let shared = p256::ecdh::diffie_hellman(ephemeral.to_nonzero_scalar(), receiver.as_affine());
    let mut salt = [0u8; SALT];
    random.fill(&mut salt).map_err(|_| Error::Random)?;
    let (cek, nonce) = content_keys(
        shared.raw_secret_bytes(),
        &to.auth,
        &to.public,
        &sender,
        &salt,
    );
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_128_GCM, cek.as_ref()).map_err(|_| Error::BadKey)?,
    );
    let mut out = Vec::with_capacity(SEALED_LEN);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    out.push(PUBLIC as u8);
    out.extend_from_slice(&sender);
    let mut sealed = record.to_vec();
    key.seal_in_place_append_tag(
        aead::Nonce::assume_unique_for_key(nonce),
        aead::Aad::empty(),
        &mut sealed,
    )
    .map_err(|_| Error::Malformed)?;
    out.extend_from_slice(&sealed);
    debug_assert_eq!(out.len(), SEALED_LEN);
    Ok(out)
}

/// The message as JSON, made to fit.
fn fitted(message: &Message) -> Result<Vec<u8>> {
    let json = |frame: AlertServerFrame| {
        serde_json::to_vec(&Message {
            seq: message.seq,
            frame,
        })
        .map_err(|_| Error::Malformed)
    };
    let body = json(message.frame.clone())?;
    if body.len() <= MAX_BODY {
        return Ok(body);
    }
    let AlertServerFrame::Raised { alert } = &message.frame else {
        return Err(Error::TooLarge);
    };
    let mut alert: Alert = (**alert).clone();
    let raised = |alert: &Alert| {
        json(AlertServerFrame::Raised {
            alert: Box::new(alert.clone()),
        })
    };
    if let Some(question) = &mut alert.question {
        question.asked = None;
        loop {
            let body = raised(&alert)?;
            if body.len() <= MAX_BODY {
                return Ok(body);
            }
            let question = alert.question.as_mut().expect("still asked");
            let chars = question.text.chars().count();
            if chars <= SHORTEST_QUESTION {
                break;
            }
            let keep = (chars / 2).max(SHORTEST_QUESTION) - 1;
            question.text = question.text.chars().take(keep).collect::<String>() + "…";
        }
        alert.question = None;
        let body = raised(&alert)?;
        if body.len() <= MAX_BODY {
            return Ok(body);
        }
    }
    alert.headline = None;
    for text in [&mut alert.task, &mut alert.project] {
        if text.chars().count() > 60 {
            *text = text.chars().take(59).collect::<String>() + "…";
        }
    }
    let body = raised(&alert)?;
    if body.len() <= MAX_BODY {
        return Ok(body);
    }
    Err(Error::TooLarge)
}

/// Unlocks an `aes128gcm` message of one record with `me`'s key, and
/// returns its content without the delimiter and padding.
pub fn decrypt(sealed: &[u8], me: &Receiver) -> Result<Zeroizing<Vec<u8>>> {
    if sealed.len() < HEADER + TAG + 1 {
        return Err(Error::Malformed);
    }
    let (header, body) = sealed.split_at(HEADER);
    let salt = &header[..SALT];
    let size = u32::from_be_bytes(header[SALT..SALT + 4].try_into().expect("four bytes"));
    if header[SALT + 4] as usize != PUBLIC || (size as usize) < body.len() {
        return Err(Error::Malformed);
    }
    let sender: [u8; PUBLIC] = header[SALT + 5..].try_into().expect("a public key");
    let sender_point = point(&sender).map_err(|_| Error::Malformed)?;
    let shared =
        p256::ecdh::diffie_hellman(me.secret.to_nonzero_scalar(), sender_point.as_affine());
    let (cek, nonce) = content_keys(
        shared.raw_secret_bytes(),
        &me.auth,
        &me.public,
        &sender,
        salt,
    );
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_128_GCM, cek.as_ref()).map_err(|_| Error::BadKey)?,
    );
    let mut record = Zeroizing::new(body.to_vec());
    let plain = key
        .open_in_place(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::empty(),
            &mut record,
        )
        .map_err(|_| Error::NotForMe)?;
    // RFC 8188: the content, then 2 for the last record, then zeros.
    let end = plain
        .iter()
        .rposition(|b| *b != 0)
        .ok_or(Error::Malformed)?;
    if plain[end] != 2 {
        return Err(Error::Malformed);
    }
    Ok(Zeroizing::new(plain[..end].to_vec()))
}

/// Opens an alert pushed to the phone `device` with `me`'s key, and checks
/// it was signed with `signer`, the computer's push key.
pub fn open(sealed: &[u8], device: &DeviceId, me: &Receiver, signer: &[u8; 32]) -> Result<Message> {
    // One size, one record, as sealed here: the record size isn't covered
    // by the tag, so it is checked exactly.
    if sealed.len() != SEALED_LEN || sealed[SALT..SALT + 4] != RECORD_SIZE.to_be_bytes() {
        return Err(Error::Malformed);
    }
    let content = decrypt(sealed, me)?;
    verify(&content, device, &me.public, signer)
}

/// Checks an alert pushed to the phone `device`, already unlocked by the
/// phone's push library with its key `receiver` (the uncompressed public
/// key, as given to the computer), and signed with `signer`, the computer's
/// push key. `content` is the record without its delimiter and padding.
pub fn verify(
    content: &[u8],
    device: &DeviceId,
    receiver: &[u8],
    signer: &[u8; 32],
) -> Result<Message> {
    let receiver: &[u8; PUBLIC] = receiver.try_into().map_err(|_| Error::BadKey)?;
    if content.len() < LENGTH + SIGNATURE {
        return Err(Error::Malformed);
    }
    let length = u16::from_be_bytes([content[0], content[1]]) as usize;
    if content.len() != LENGTH + length + SIGNATURE {
        return Err(Error::Malformed);
    }
    let body = &content[LENGTH..LENGTH + length];
    let signature = &content[LENGTH + length..];
    signature::UnparsedPublicKey::new(&signature::ED25519, signer)
        .verify(&signed(device, receiver, body), signature)
        .map_err(|_| Error::BadSignature)?;
    let message: Message = serde_json::from_slice(body).map_err(|_| Error::Malformed)?;
    if !pushable(&message.frame) {
        return Err(Error::NotPushable);
    }
    Ok(message)
}

/// The recent pushes the phone has taken from one computer, so none is
/// taken twice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Window(Vec<u64>);
impl Window {
    /// Takes `seq` if it is new, recent by `now` (the phone's clock in
    /// milliseconds) and not older than every one remembered once the window
    /// is full. Returns whether it was taken.
    pub fn accept(&mut self, seq: u64, now: i64) -> bool {
        let oldest = now.saturating_sub(MAX_AGE_MS);
        if i64::try_from(seq).map_or(true, |seq| seq < oldest) {
            return false;
        }
        // Kept sorted, oldest first, and bounded however it was saved.
        self.0.sort_unstable();
        self.0.dedup();
        match self.0.binary_search(&seq) {
            Ok(_) => false,
            Err(0) if self.0.len() >= WINDOW => false,
            Err(at) => {
                self.0.insert(at, seq);
                let over = self.0.len().saturating_sub(WINDOW);
                self.0.drain(..over);
                true
            }
        }
    }
}

/// How long a VAPID token stays good: RFC 8292 allows at most a day.
pub const VAPID_LIFE_SECS: u64 = 12 * 60 * 60;
/// Who sends, as VAPID's `sub` claim: Øphio's site, never the person's own
/// details.
const VAPID_SUBJECT: &str = "https://ophio.app";

/// The computer's VAPID key (RFC 8292): an ECDSA P-256 key push servers may
/// require each request to be signed with, so only the computer the phone
/// registered for can push to its address.
pub struct Vapid(signature::EcdsaKeyPair);
impl Vapid {
    /// A new key, as PKCS #8 bytes to save.
    pub fn generate(random: &dyn SecureRandom) -> Result<Zeroizing<Vec<u8>>> {
        signature::EcdsaKeyPair::generate_pkcs8(&signature::ECDSA_P256_SHA256_FIXED_SIGNING, random)
            .map(|doc| Zeroizing::new(doc.as_ref().to_vec()))
            .map_err(|_| Error::Random)
    }
    /// From the saved PKCS #8 bytes.
    pub fn from_pkcs8(pkcs8: &[u8], random: &dyn SecureRandom) -> Result<Self> {
        signature::EcdsaKeyPair::from_pkcs8(
            &signature::ECDSA_P256_SHA256_FIXED_SIGNING,
            pkcs8,
            random,
        )
        .map(Self)
        .map_err(|_| Error::BadKey)
    }
    /// The public key, uncompressed, in base64url: what the phone gives its
    /// push app when it asks for an address for this computer.
    pub fn public_base64(&self) -> String {
        B64.encode(self.0.public_key().as_ref())
    }
    /// The `Authorization` header for a push to `origin` (the push
    /// address's scheme, host and port, as `https://host`), good until
    /// `now` (unix seconds) plus [`VAPID_LIFE_SECS`].
    pub fn authorization(
        &self,
        origin: &str,
        now: u64,
        random: &dyn SecureRandom,
    ) -> Result<String> {
        let header = B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = serde_json::json!({
            "aud": origin,
            "exp": now + VAPID_LIFE_SECS,
            "sub": VAPID_SUBJECT,
        });
        let claims = B64.encode(serde_json::to_vec(&claims).map_err(|_| Error::Malformed)?);
        let unsigned = format!("{header}.{claims}");
        let signature = (self.0)
            .sign(random, unsigned.as_bytes())
            .map_err(|_| Error::Random)?;
        Ok(format!(
            "vapid t={unsigned}.{}, k={}",
            B64.encode(signature.as_ref()),
            self.public_base64()
        ))
    }
}
impl std::fmt::Debug for Vapid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Vapid(..)")
    }
}

/// base64url without padding, as pushed alerts travel.
pub fn encode(bytes: &[u8]) -> String {
    B64.encode(bytes)
}
/// The reverse of [`encode`].
pub fn decode(text: &str) -> Result<Vec<u8>> {
    B64.decode(text).map_err(|_| Error::Malformed)
}

#[cfg(test)]
mod tests;
