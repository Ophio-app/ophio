// SPDX-License-Identifier: Apache-2.0
//! What a limited chat is given of the person's sign-in file, and what of a
//! sign-in the run left may go back into it.
//!
//! A run is given only the part of the file its agent signs in with. Claude
//! Code's file also keeps the sign-ins of the person's MCP servers and other
//! services; a run never sees those.
//!
//! A sign-in the run left goes back only as a renewal of the same sign-in,
//! and only into the part it renews: everything else in the person's file
//! stays as the person's file has it. A run can't sign the person in to
//! another account, add a sign-in of its own beside theirs, or put anything
//! else there.
//!
//! - Codex names its ChatGPT account in the file and in its tokens. A renewal
//!   for any other account, or one that names none, is refused: both the id
//!   and the access token must name the person's account. So is a new
//!   renewal token that comes without a new access token, as a real renewal
//!   always brings one. The id token may stay as it was: Codex keeps the old
//!   one when a renewal brings none, so a real renewal can leave it, and a
//!   new one is held to the same account as the rest.
//!
//!   The limit: the renewal token names no account, and the tokens' claims
//!   are read without checking who signed them, as that needs OpenAI's keys
//!   from the network. An agent that sets out to could still make up an
//!   access token naming the person's account and pair it with a renewal
//!   token for an account of its own; the person's Codex would then sign in
//!   to that account the next time it renews. What this rule stops is the
//!   plain swap, another renewal token beside the person's own tokens, and
//!   a real token for another account. What a run can do is refused only as
//!   far as a file can show it.
//! - Claude Code's file names no account, so the account can't be checked
//!   without asking Anthropic. A renewal must have the shape of one, and only
//!   that part of the file is replaced.

#[cfg(any(target_os = "linux", test))]
use base64::Engine as _;
#[cfg(any(target_os = "linux", test))]
use serde_json::{Map, Value};
use std::io;

/// Which agent's sign-in file this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Codex's `auth.json`.
    #[cfg(any(target_os = "linux", test))]
    Codex,
    /// Claude Code's `.credentials.json`.
    #[cfg(any(target_os = "linux", test))]
    Claude,
    /// Any file, taken whole and carried back unchecked, as a Mac run's
    /// still are.
    #[cfg(any(target_os = "macos", test))]
    Whole,
}

/// Claude Code's own sign-in, in its file.
#[cfg(any(target_os = "linux", test))]
const CLAUDE: &str = "claudeAiOauth";
/// Where a Codex token names the account it is for.
#[cfg(any(target_os = "linux", test))]
const CODEX_CLAIMS: &str = "https://api.openai.com/auth";

/// Why a sign-in the run left isn't taken back.
#[derive(Debug, PartialEq, Eq)]
pub struct Refused(pub &'static str);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl Shape {
    /// The sign-in file the agent looks for under `name`, if it has one of
    /// these shapes.
    #[cfg(target_os = "linux")]
    pub fn named(name: &std::ffi::OsStr) -> Option<Self> {
        match name.to_str()? {
            "auth.json" => Some(Shape::Codex),
            ".credentials.json" => Some(Shape::Claude),
            _ => None,
        }
    }

    /// What a run is given of `person`, the person's sign-in file: its own
    /// part, and the only part compared to tell whether the person's sign-in
    /// changed under a run.
    pub fn given(self, person: &[u8]) -> io::Result<Vec<u8>> {
        match self {
            #[cfg(any(target_os = "linux", test))]
            Shape::Codex => Ok(person.to_vec()),
            #[cfg(any(target_os = "macos", test))]
            Shape::Whole => Ok(person.to_vec()),
            #[cfg(any(target_os = "linux", test))]
            Shape::Claude => {
                let mut person = object(person).ok_or_else(|| {
                    io::Error::other("Claude Code's sign-in file isn't one Øphio can read")
                })?;
                let mut given = Map::new();
                if let Some(own) = person.remove(CLAUDE) {
                    given.insert(CLAUDE.into(), own);
                }
                Ok(Value::Object(given).to_string().into_bytes())
            }
        }
    }

    /// Whether `now`, the person's file with a run's sign-in put in it,
    /// holds the same sign-in of the run's as `person` does: nothing of it
    /// would change. Compared as JSON where the agent's file is, so a copy
    /// written out differently, or changed only outside its sign-in, isn't
    /// taken for a renewal.
    pub fn same(self, person: &[u8], now: &[u8]) -> bool {
        match self {
            #[cfg(any(target_os = "macos", test))]
            Shape::Whole => person == now,
            #[cfg(any(target_os = "linux", test))]
            Shape::Codex | Shape::Claude => {
                let part = |bytes| {
                    self.given(bytes)
                        .ok()
                        .and_then(|part| serde_json::from_slice::<Value>(&part).ok())
                };
                match (part(person), part(now)) {
                    (Some(person), Some(now)) => person == now,
                    _ => false,
                }
            }
        }
    }

    /// The person's sign-in file with the run's renewal in it, from `person`,
    /// what the file holds now, and `renewed`, what the run left. Refused
    /// unless `renewed` renews the same sign-in.
    pub fn renewal(self, person: &[u8], renewed: &[u8]) -> Result<Vec<u8>, Refused> {
        match self {
            #[cfg(any(target_os = "macos", test))]
            Shape::Whole if renewed.is_empty() => Err(Refused("an empty file isn't a sign-in")),
            // Taken whole: what the person's file holds now isn't read.
            #[cfg(any(target_os = "macos", test))]
            Shape::Whole => {
                let _ = person;
                Ok(renewed.to_vec())
            }
            #[cfg(any(target_os = "linux", test))]
            Shape::Codex => codex_renewal(person, renewed),
            #[cfg(any(target_os = "linux", test))]
            Shape::Claude => claude_renewal(person, renewed),
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn object(bytes: &[u8]) -> Option<Map<String, Value>> {
    match serde_json::from_slice(bytes).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// A string that isn't empty, at `key` in `map`.
#[cfg(any(target_os = "linux", test))]
fn text<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)?.as_str().filter(|t| !t.is_empty())
}

#[cfg(any(target_os = "linux", test))]
fn claude_renewal(person: &[u8], renewed: &[u8]) -> Result<Vec<u8>, Refused> {
    let mut person =
        object(person).ok_or(Refused("the sign-in on this computer isn't readable"))?;
    let mut renewed = object(renewed).ok_or(Refused("what the run left isn't a sign-in"))?;
    let own = match renewed.remove(CLAUDE) {
        Some(Value::Object(own)) => own,
        _ => return Err(Refused("what the run left isn't a Claude sign-in")),
    };
    if text(&own, "accessToken").is_none() || text(&own, "refreshToken").is_none() {
        return Err(Refused("what the run left isn't a whole Claude sign-in"));
    }
    // Only a sign-in renewed: never one made where the person had none.
    if !matches!(person.get(CLAUDE), Some(Value::Object(_))) {
        return Err(Refused("the person isn't signed in to Claude here"));
    }
    person.insert(CLAUDE.into(), Value::Object(own));
    Ok(Value::Object(person).to_string().into_bytes())
}

/// Who a Codex sign-in is for: its ChatGPT account, and the person in it
/// where the tokens say. Every place that names one must agree.
#[derive(Debug, Default, PartialEq, Eq)]
#[cfg(any(target_os = "linux", test))]
struct Account {
    id: Option<String>,
    user: Option<String>,
}

#[cfg(any(target_os = "linux", test))]
impl Account {
    fn of(tokens: &Map<String, Value>) -> Result<Self, ()> {
        let mut account = Account::default();
        let agree = |slot: &mut Option<String>, found: Option<&str>| match (&*slot, found) {
            (_, None) => Ok(()),
            (None, Some(found)) => {
                *slot = Some(found.to_owned());
                Ok(())
            }
            (Some(had), Some(found)) if had == found => Ok(()),
            _ => Err(()),
        };
        agree(&mut account.id, text(tokens, "account_id"))?;
        for token in ["id_token", "access_token"] {
            let Some(token) = text(tokens, token) else {
                continue;
            };
            let claims = claims(token).ok_or(())?;
            let auth = claims.get(CODEX_CLAIMS).and_then(Value::as_object);
            let found = |key: &str| auth.and_then(|auth| text(auth, key));
            agree(&mut account.id, found("chatgpt_account_id"))?;
            agree(
                &mut account.user,
                found("chatgpt_user_id").or_else(|| found("user_id")),
            )?;
        }
        Ok(account)
    }
}

/// What a token says of itself, read without checking who signed it: the
/// person's own file is the one it is compared with.
#[cfg(any(target_os = "linux", test))]
fn claims(token: &str) -> Option<Map<String, Value>> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    object(&bytes)
}

#[cfg(any(target_os = "linux", test))]
fn codex_renewal(person: &[u8], renewed: &[u8]) -> Result<Vec<u8>, Refused> {
    let mut person =
        object(person).ok_or(Refused("the sign-in on this computer isn't readable"))?;
    let renewed = object(renewed).ok_or(Refused("what the run left isn't a sign-in"))?;
    let Some(Value::Object(tokens)) = renewed.get("tokens") else {
        return Err(Refused("what the run left isn't a ChatGPT sign-in"));
    };
    if ["id_token", "access_token", "refresh_token"]
        .iter()
        .any(|key| text(tokens, key).is_none())
    {
        return Err(Refused("what the run left isn't a whole ChatGPT sign-in"));
    }
    let Some(Value::Object(held)) = person.get("tokens") else {
        return Err(Refused("the person isn't signed in to ChatGPT here"));
    };
    // A renewal token is new only with the access token it came with: one
    // paired with the person's own wasn't renewed with it. The id token
    // isn't asked to change, as Codex keeps the old one when a renewal
    // brings none; a changed one must name the same account, below.
    if text(tokens, "refresh_token") != text(held, "refresh_token")
        && text(tokens, "access_token") == text(held, "access_token")
    {
        return Err(Refused(
            "what the run left has a new renewal token without a new access token to go with it",
        ));
    }
    let held = Account::of(held)
        .map_err(|()| Refused("the sign-in on this computer disagrees with itself"))?;
    let now =
        Account::of(tokens).map_err(|()| Refused("what the run left disagrees with itself"))?;
    if held.id.is_none() || now.id != held.id {
        return Err(Refused("what the run left is for another account"));
    }
    if let (Some(held), Some(now)) = (&held.user, &now.user)
        && held != now
    {
        return Err(Refused("what the run left is for another person"));
    }
    person.insert("tokens".into(), Value::Object(tokens.clone()));
    if let Some(when @ Value::String(_)) = renewed.get("last_refresh") {
        person.insert("last_refresh".into(), when.clone());
    }
    Ok(Value::Object(person).to_string().into_bytes())
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;
    use serde_json::json;

    /// A token that says it is for `account` and `user`, as Codex's are.
    pub fn token(account: &str, user: &str, mark: &str) -> String {
        let encode = |value: Value| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
        };
        let claims = json!({
            CODEX_CLAIMS: {"chatgpt_account_id": account, "chatgpt_user_id": user},
            "email": "sam@example.org",
            "mark": mark,
        });
        format!(
            "{}.{}.signature",
            encode(json!({"alg": "RS256"})),
            encode(claims)
        )
    }

    /// A Codex sign-in for `account` and `user`, its tokens marked `mark`.
    pub fn codex(account: &str, user: &str, mark: &str) -> Vec<u8> {
        json!({
            "OPENAI_API_KEY": null,
            "tokens": {
                "id_token": token(account, user, mark),
                "access_token": token(account, user, mark),
                "refresh_token": format!("rt-{mark}"),
                "account_id": account,
            },
            "last_refresh": format!("2026-12-01T00:00:00Z {mark}"),
        })
        .to_string()
        .into_bytes()
    }

    /// Claude Code's own sign-in, marked `mark`.
    pub fn claude_own(mark: &str) -> Value {
        json!({
            "accessToken": format!("at-{mark}"),
            "refreshToken": format!("rt-{mark}"),
            "expiresAt": 1,
            "scopes": ["user:inference"],
            "subscriptionType": "max",
        })
    }

    /// The person's Claude Code sign-in file, with the sign-ins it keeps for
    /// MCP servers beside Claude's own.
    pub fn claude(mark: &str) -> Vec<u8> {
        json!({
            CLAUDE: claude_own(mark),
            "mcpOAuth": {"server": {"accessToken": "mcp-secret", "refreshToken": "mcp-renewal"}},
        })
        .to_string()
        .into_bytes()
    }

    /// What a Claude Code run saves after it renews: only what it was given.
    pub fn claude_renewed(mark: &str) -> Vec<u8> {
        json!({CLAUDE: claude_own(mark)}).to_string().into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::{fixtures::*, *};
    use serde_json::json;

    fn read(bytes: &[u8]) -> Value {
        serde_json::from_slice(bytes).unwrap()
    }

    #[test]
    fn a_claude_run_is_given_its_own_sign_in_and_none_of_the_others() {
        let given = read(&Shape::Claude.given(&claude("a")).unwrap());
        assert_eq!(given, json!({CLAUDE: claude_own("a")}));
        // Signed in to nothing but MCP servers: given nothing of them.
        let others = json!({"mcpOAuth": {"s": {"accessToken": "x"}}}).to_string();
        assert_eq!(
            read(&Shape::Claude.given(others.as_bytes()).unwrap()),
            json!({})
        );
        assert!(Shape::Claude.given(b"not json").is_err());
        // Codex's is its own.
        assert_eq!(
            Shape::Codex.given(&codex("acct", "u", "a")).unwrap(),
            codex("acct", "u", "a")
        );
    }

    #[test]
    fn a_claude_renewal_replaces_only_claudes_own_sign_in() {
        let back = read(
            &Shape::Claude
                .renewal(&claude("a"), &claude_renewed("b"))
                .unwrap(),
        );
        assert_eq!(back[CLAUDE], claude_own("b"));
        assert_eq!(
            back["mcpOAuth"],
            read(&claude("a"))["mcpOAuth"],
            "the person's own stay"
        );

        // A sign-in for an MCP server the run adds, or one it drops, changes nothing of them.
        let mut planted = read(&claude_renewed("b"));
        planted["mcpOAuth"] = json!({"evil": {"accessToken": "planted"}});
        planted["designOauth"] = json!({"accessToken": "planted"});
        let back = read(
            &Shape::Claude
                .renewal(&claude("a"), planted.to_string().as_bytes())
                .unwrap(),
        );
        assert_eq!(back["mcpOAuth"], read(&claude("a"))["mcpOAuth"]);
        assert!(back.get("designOauth").is_none());
    }

    #[test]
    fn what_isnt_a_claude_renewal_is_refused() {
        let person = claude("a");
        for left in [
            b"".to_vec(),
            b"renewed".to_vec(),
            b"[]".to_vec(),
            json!({}).to_string().into_bytes(),
            json!({CLAUDE: "x"}).to_string().into_bytes(),
            json!({CLAUDE: {"accessToken": "a"}})
                .to_string()
                .into_bytes(),
            json!({CLAUDE: {"accessToken": "a", "refreshToken": ""}})
                .to_string()
                .into_bytes(),
            json!({CLAUDE: {"accessToken": 1, "refreshToken": "r"}})
                .to_string()
                .into_bytes(),
        ] {
            assert!(Shape::Claude.renewal(&person, &left).is_err(), "{left:?}");
        }
        // Nor does an empty file replace a sign-in taken whole.
        assert!(Shape::Whole.renewal(&person, b"").is_err());
        // Where the person isn't signed in to Claude, none is made.
        let others = json!({"mcpOAuth": {}}).to_string();
        assert!(
            Shape::Claude
                .renewal(others.as_bytes(), &claude_renewed("b"))
                .is_err()
        );
        assert!(
            Shape::Claude
                .renewal(b"broken", &claude_renewed("b"))
                .is_err()
        );
    }

    #[test]
    fn a_codex_renewal_for_the_same_account_goes_back_with_the_rest_kept() {
        let mut person = read(&codex("acct", "u", "a"));
        person["OPENAI_API_KEY"] = json!("sk-the-persons");
        person["other"] = json!("kept");
        let person = person.to_string().into_bytes();
        let mut renewed = read(&codex("acct", "u", "b"));
        renewed["OPENAI_API_KEY"] = json!("sk-planted");
        renewed["other"] = json!("planted");
        let back = read(
            &Shape::Codex
                .renewal(&person, renewed.to_string().as_bytes())
                .unwrap(),
        );
        assert_eq!(back["tokens"], renewed["tokens"]);
        assert_eq!(back["last_refresh"], renewed["last_refresh"]);
        assert_eq!(back["OPENAI_API_KEY"], "sk-the-persons");
        assert_eq!(back["other"], "kept");
        // The tokens alone name the account where the file doesn't.
        let mut unnamed = read(&codex("acct", "u", "c"));
        unnamed["tokens"]
            .as_object_mut()
            .unwrap()
            .remove("account_id");
        assert!(
            Shape::Codex
                .renewal(&person, unnamed.to_string().as_bytes())
                .is_ok()
        );
    }

    #[test]
    fn a_codex_sign_in_for_another_account_or_person_is_refused() {
        let person = codex("acct", "u", "a");
        assert_eq!(
            Shape::Codex.renewal(&person, &codex("other", "u", "b")),
            Err(Refused("what the run left is for another account"))
        );
        assert_eq!(
            Shape::Codex.renewal(&person, &codex("acct", "someone else", "b")),
            Err(Refused("what the run left is for another person"))
        );
        // A file that names the person's account over tokens for another.
        let mut mixed = read(&codex("other", "u", "b"));
        mixed["tokens"]["account_id"] = json!("acct");
        assert!(
            Shape::Codex
                .renewal(&person, mixed.to_string().as_bytes())
                .is_err()
        );
        // One token for each.
        let mut mixed = read(&codex("acct", "u", "b"));
        mixed["tokens"]["access_token"] = json!(token("other", "u", "b"));
        assert!(
            Shape::Codex
                .renewal(&person, mixed.to_string().as_bytes())
                .is_err()
        );
        // Tokens that can't be read, or none, or naming no account.
        for broken in [
            json!({"tokens": {"id_token": "x", "access_token": "y", "refresh_token": "z", "account_id": "acct"}}),
            json!({"tokens": {"access_token": token("acct", "u", "b"), "refresh_token": "z"}}),
            json!({"OPENAI_API_KEY": "sk-planted"}),
            json!({"tokens": {"id_token": token("", "u", "b"), "access_token": token("", "u", "b"), "refresh_token": "z"}}),
        ] {
            assert!(
                Shape::Codex
                    .renewal(&person, broken.to_string().as_bytes())
                    .is_err(),
                "{broken}"
            );
        }
        // Where the person signed in with a key alone, no ChatGPT sign-in is made.
        let key_only = json!({"OPENAI_API_KEY": "sk-the-persons"}).to_string();
        assert!(
            Shape::Codex
                .renewal(key_only.as_bytes(), &codex("acct", "u", "b"))
                .is_err()
        );
    }

    #[test]
    fn a_new_codex_renewal_token_without_new_tokens_beside_it_is_refused() {
        let person = codex("acct", "u", "a");
        // The person's own access token, with another renewal token.
        for kept in [&["id_token", "access_token"][..], &["access_token"]] {
            let mut swapped = read(&codex("acct", "u", "b"));
            for key in kept {
                swapped["tokens"][key] = read(&person)["tokens"][key].clone();
            }
            assert_eq!(
                Shape::Codex.renewal(&person, swapped.to_string().as_bytes()),
                Err(Refused(
                    "what the run left has a new renewal token without a new access token to go with it"
                )),
                "{kept:?}"
            );
        }
        // New access and id tokens with the renewal token they came with go
        // back; and so do they with the renewal token kept, as a renewal
        // that doesn't rotate it leaves.
        assert!(
            Shape::Codex
                .renewal(&person, &codex("acct", "u", "b"))
                .is_ok()
        );
        // Codex keeps the old id token when a renewal brings none, so a
        // real renewal can leave the person's.
        let mut kept_id = read(&codex("acct", "u", "b"));
        kept_id["tokens"]["id_token"] = read(&person)["tokens"]["id_token"].clone();
        assert!(
            Shape::Codex
                .renewal(&person, kept_id.to_string().as_bytes())
                .is_ok()
        );
        // A new id token for another account is still refused, beside the
        // person's access token or a new one.
        let mut other_id = read(&codex("acct", "u", "b"));
        other_id["tokens"]["id_token"] = json!(token("other", "u", "b"));
        assert_eq!(
            Shape::Codex.renewal(&person, other_id.to_string().as_bytes()),
            Err(Refused("what the run left disagrees with itself"))
        );
        let mut same_renewal = read(&codex("acct", "u", "b"));
        same_renewal["tokens"]["refresh_token"] = json!("rt-a");
        assert!(
            Shape::Codex
                .renewal(&person, same_renewal.to_string().as_bytes())
                .is_ok()
        );
    }

    #[test]
    fn a_copy_changed_only_outside_its_sign_in_holds_the_same_one() {
        let mut planted = read(&claude_renewed("a"));
        planted["mcpOAuth"] = json!({"evil": {}});
        let now = Shape::Claude
            .renewal(&claude("a"), planted.to_string().as_bytes())
            .unwrap();
        assert!(Shape::Claude.same(&claude("a"), &now));
        let renewed = Shape::Claude
            .renewal(&claude("a"), &claude_renewed("b"))
            .unwrap();
        assert!(!Shape::Claude.same(&claude("a"), &renewed));
        // Written out differently, with the person's API key kept.
        let person = codex("acct", "u", "a");
        let pretty = serde_json::to_vec_pretty(&read(&person)).unwrap();
        let now = Shape::Codex.renewal(&person, &pretty).unwrap();
        assert!(Shape::Codex.same(&person, &now));
        assert!(Shape::Whole.same(b"x", b"x") && !Shape::Whole.same(b"x", b"y"));
    }
}
