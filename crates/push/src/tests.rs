// SPDX-License-Identifier: Apache-2.0
use super::*;
use protocol::{AttentionId, alerts::AlertQuestion};
use ring::rand::SystemRandom;

fn alert(question: Option<&str>) -> Alert {
    let mut alert: Alert = serde_json::from_value(serde_json::json!({
        "attention_id": AttentionId::new(),
        "kind": "question",
        "project_id": protocol::ProjectId::new(),
        "project": "Site",
        "task_id": protocol::TaskId::new(),
        "task": "Fix the login page",
        "harness": "codex",
        "created_at": 1,
    }))
    .unwrap();
    alert.question = question.map(|text| AlertQuestion {
        approval_id: protocol::ApprovalId::new(),
        revision: 1,
        text: text.into(),
        asked: Some(text.into()),
        choices: vec!["Yes".into(), "No".into()],
    });
    alert
}

fn raised(alert: Alert) -> Message {
    Message {
        seq: 1_765_000_000_000,
        frame: AlertServerFrame::Raised {
            alert: Box::new(alert),
        },
    }
}

struct Pair {
    device: DeviceId,
    receiver: Receiver,
    signer: Signer,
}
fn pair() -> Pair {
    let random = SystemRandom::new();
    let mut seed = [0u8; 32];
    random.fill(&mut seed).unwrap();
    Pair {
        device: DeviceId::new(),
        receiver: Receiver::generate(&random).unwrap().0,
        signer: Signer::from_seed(&seed).unwrap(),
    }
}

fn sealed(pair: &Pair, message: &Message) -> Vec<u8> {
    seal(
        message,
        &pair.device,
        &pair.receiver.recipient(),
        &pair.signer,
        &SystemRandom::new(),
    )
    .unwrap()
}

#[test]
fn a_sealed_alert_opens_for_its_phone() {
    let pair = pair();
    let message = raised(alert(Some("Merge it?")));
    let bytes = sealed(&pair, &message);
    assert_eq!(bytes.len(), SEALED_LEN);
    let opened = open(&bytes, &pair.device, &pair.receiver, &pair.signer.public()).unwrap();
    assert_eq!(opened, message);
    // A clear opens too, and is the same size.
    let clear = Message {
        seq: 2,
        frame: AlertServerFrame::Resolved {
            attention_id: AttentionId::new(),
        },
    };
    let bytes = sealed(&pair, &clear);
    assert_eq!(bytes.len(), SEALED_LEN);
    assert_eq!(
        open(&bytes, &pair.device, &pair.receiver, &pair.signer.public()).unwrap(),
        clear
    );
}

#[test]
fn the_phone_key_survives_being_stored() {
    let (receiver, private) = Receiver::generate(&SystemRandom::new()).unwrap();
    let auth: [u8; 16] = decode(&receiver.auth_base64()).unwrap().try_into().unwrap();
    let again = Receiver::from_parts(&private, auth).unwrap();
    assert_eq!(again.public_base64(), receiver.public_base64());
    let recipient =
        Recipient::from_base64(&receiver.public_base64(), &receiver.auth_base64()).unwrap();
    assert!(recipient == receiver.recipient());
    // Not a point on the curve, or the wrong size: refused.
    let mut bad = decode(&receiver.public_base64()).unwrap();
    bad[64] ^= 1;
    assert_eq!(
        Recipient::from_base64(&encode(&bad), &receiver.auth_base64()),
        Err(Error::BadKey)
    );
    assert_eq!(
        Recipient::from_base64(&receiver.public_base64(), "AAAA"),
        Err(Error::BadKey)
    );
}

#[test]
fn a_tampered_alert_is_refused() {
    let pair = pair();
    let bytes = sealed(&pair, &raised(alert(None)));
    let signer = pair.signer.public();
    // Every part: the salt, the record size, the sender's key, the
    // ciphertext and the tag.
    for at in [0, 15, 17, 21, 40, HEADER, HEADER + 100, SEALED_LEN - 1] {
        let mut tampered = bytes.clone();
        tampered[at] ^= 0x40;
        let opened = open(&tampered, &pair.device, &pair.receiver, &signer);
        assert!(opened.is_err(), "byte {at} changed and it still opened");
    }
    // Cut short or made longer.
    assert_eq!(
        open(
            &bytes[..SEALED_LEN - 1],
            &pair.device,
            &pair.receiver,
            &signer
        ),
        Err(Error::Malformed)
    );
}

#[test]
fn an_alert_sealed_for_another_phone_is_refused() {
    let ours = pair();
    let theirs = pair();
    let bytes = sealed(&theirs, &raised(alert(None)));
    // Locked for another key: it doesn't open here.
    assert_eq!(
        open(
            &bytes,
            &ours.device,
            &ours.receiver,
            &theirs.signer.public()
        ),
        Err(Error::NotForMe)
    );
    // The same key named for another device (as if a computer passed one
    // phone's alert to another pairing): the signature doesn't check.
    assert_eq!(
        open(
            &bytes,
            &ours.device,
            &theirs.receiver,
            &theirs.signer.public()
        ),
        Err(Error::BadSignature)
    );
}

#[test]
fn an_alert_not_signed_by_the_computer_is_refused() {
    let pair = pair();
    // Anyone who learns the phone's public key can lock something for it;
    // only the computer can sign it.
    let forger = Signer::from_seed(&[7; 32]).unwrap();
    let bytes = seal(
        &raised(alert(None)),
        &pair.device,
        &pair.receiver.recipient(),
        &forger,
        &SystemRandom::new(),
    )
    .unwrap();
    assert_eq!(
        open(&bytes, &pair.device, &pair.receiver, &pair.signer.public()),
        Err(Error::BadSignature)
    );
}

#[test]
fn only_alert_changes_are_pushed() {
    let pair = pair();
    let open_list = Message {
        seq: 1,
        frame: AlertServerFrame::Open {
            alerts: vec![],
            now: protocol::time::Timestamp(1),
            gone: vec![],
            handled: true,
            features: vec![],
            push_key: None,
        },
    };
    assert_eq!(
        seal(
            &open_list,
            &pair.device,
            &pair.receiver.recipient(),
            &pair.signer,
            &SystemRandom::new()
        ),
        Err(Error::NotPushable)
    );
}

#[test]
fn a_long_question_is_cut_to_fit() {
    let pair = pair();
    // A thousand three-byte characters is far over the limit.
    let long = "語".repeat(protocol::alerts::MAX_ALERT_QUESTION);
    let message = raised(alert(Some(&long)));
    let bytes = sealed(&pair, &message);
    assert_eq!(bytes.len(), SEALED_LEN);
    let opened = open(&bytes, &pair.device, &pair.receiver, &pair.signer.public()).unwrap();
    let AlertServerFrame::Raised { alert: cut } = opened.frame else {
        panic!("a raised alert")
    };
    let question = cut.question.expect("the question still comes, cut");
    assert_eq!(question.asked, None);
    assert!(question.text.ends_with('…'));
    assert!(question.text.chars().count() < long.chars().count());
    assert_eq!(question.choices, vec!["Yes", "No"]);
    // A short question keeps its exact wording.
    let message = raised(alert(Some("Merge it?")));
    let opened = open(
        &sealed(&pair, &message),
        &pair.device,
        &pair.receiver,
        &pair.signer.public(),
    )
    .unwrap();
    assert_eq!(opened, message);
}

#[test]
fn a_pushed_alert_is_taken_once() {
    let now = 1_765_000_000_000i64;
    let mut window = Window::default();
    assert!(window.accept(now as u64, now));
    assert!(!window.accept(now as u64, now), "a replay");
    assert!(
        window.accept(now as u64 - 5, now),
        "an earlier one arriving late"
    );
    assert!(!window.accept(now as u64 - 5, now));
    // Older than any push service keeps one: refused.
    assert!(!window.accept((now - MAX_AGE_MS - 1) as u64, now));
    // Once full, one older than all remembered is refused, as it may have
    // been taken and forgotten.
    let mut window = Window::default();
    for n in 0..WINDOW as u64 {
        assert!(window.accept(now as u64 + n, now));
    }
    assert!(!window.accept(now as u64 - 1, now));
    assert!(window.accept(now as u64 + WINDOW as u64, now));
    assert!(
        !window.accept(now as u64, now),
        "forgotten, but older than all kept"
    );
    // It survives being saved.
    let saved = serde_json::to_string(&window).unwrap();
    let mut again: Window = serde_json::from_str(&saved).unwrap();
    assert!(!again.accept(now as u64 + 3, now));
}

/// RFC 8291 Appendix A: the standard's own worked example opens.
#[test]
fn the_rfc_8291_example_opens() {
    let private: [u8; 32] = decode("q1dXpw3UpT5VOmu_cf_v6ih07Aems3njxI-JWgLcM94")
        .unwrap()
        .try_into()
        .unwrap();
    let auth: [u8; 16] = decode("BTBZMqHH6r4Tts7J_aSIgg")
        .unwrap()
        .try_into()
        .unwrap();
    let me = Receiver::from_parts(&private, auth).unwrap();
    assert_eq!(
        me.public_base64(),
        "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"
    );
    let message = decode(concat!(
        "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAm",
        "S6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN",
    ))
    .unwrap();
    let content = decrypt(&message, &me).unwrap();
    assert_eq!(
        content.as_slice(),
        b"When I grow up, I want to be a watermelon"
    );
}

#[test]
fn an_alert_the_push_library_unlocked_is_checked_the_same() {
    let pair = pair();
    let message = raised(alert(Some("Ship it?")));
    let sealed = sealed(&pair, &message);
    let content = decrypt(&sealed, &pair.receiver).unwrap();
    let public = decode(&pair.receiver.public_base64()).unwrap();
    let signer = pair.signer.public();
    assert_eq!(
        verify(&content, &pair.device, &public, &signer).unwrap(),
        message
    );
    // Credited to another key of the phone's, it doesn't check.
    let (other, _) = Receiver::generate(&SystemRandom::new()).unwrap();
    let other = decode(&other.public_base64()).unwrap();
    assert_eq!(
        verify(&content, &pair.device, &other, &signer),
        Err(Error::BadSignature)
    );
    let mut cut = content.to_vec();
    cut.pop();
    assert_eq!(
        verify(&cut, &pair.device, &public, &signer),
        Err(Error::Malformed)
    );
    assert_eq!(
        verify(&content, &pair.device, &public[..64], &signer),
        Err(Error::BadKey)
    );
}

#[test]
fn a_vapid_token_names_the_push_server_and_checks_with_its_key() {
    let random = SystemRandom::new();
    let pkcs8 = Vapid::generate(&random).unwrap();
    let vapid = Vapid::from_pkcs8(&pkcs8, &random).unwrap();
    let again = Vapid::from_pkcs8(&pkcs8, &random).unwrap();
    assert_eq!(vapid.public_base64(), again.public_base64());
    // The 87 characters UnifiedPush expects of a VAPID key.
    assert_eq!(vapid.public_base64().len(), 87);
    let header = vapid
        .authorization("https://push.example.test", 1_700_000_000, &random)
        .unwrap();
    let rest = header.strip_prefix("vapid t=").unwrap();
    let (token, key) = rest.split_once(", k=").unwrap();
    assert_eq!(key, vapid.public_base64());
    let mut parts = token.split('.');
    let (head, claims, sig) = (
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
    );
    let claims: serde_json::Value = serde_json::from_slice(&decode(claims).unwrap()).unwrap();
    assert_eq!(claims["aud"], "https://push.example.test");
    assert_eq!(claims["exp"], 1_700_000_000 + VAPID_LIFE_SECS);
    assert_eq!(claims["sub"], "https://ophio.app");
    let public = decode(key).unwrap();
    signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, &public)
        .verify(
            format!("{head}.{}", token.split('.').nth(1).unwrap()).as_bytes(),
            &decode(sig).unwrap(),
        )
        .unwrap();
    assert!(Vapid::from_pkcs8(b"not a key", &random).is_err());
    assert_eq!(format!("{vapid:?}"), "Vapid(..)");
}
