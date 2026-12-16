// SPDX-License-Identifier: Apache-2.0
use super::AntigravityAuth;
use accounts::{
    ComputerAccounts, Config,
    antigravity::{ANTIGRAVITY_ACCOUNT as AGY, ANTIGRAVITY_KEY_ENV as KEY_ENV},
    desktop::Desktop,
    tool::Tools,
    vault::{FileVault, Item, MemoryVault, Vault},
};
use ports::accounts::Accounts;
use protocol::{
    TaskId,
    accounts::{Account, AccountAction, AccountSignInMethod, AccountState, Secret, SignInStage},
    capability::HarnessKind,
};
use std::{os::unix::fs::PermissionsExt, path::Path, sync::Arc, time::Duration};

const KEY: &str = "fake-gemini-key-for-accounts-test";
const CODE: &str = "https://antigravity.google/auth-success?code=fake-code-for-stdin";
const EMAIL: &str = "synthetic-account@example.test";

// The fake will only sign in when it gets the code on stdin and only
// recognize API-key mode when the key is in the environment, not argv.
const FAKE: &str = r#"#!/bin/sh
[ "$1" = acp ] || exit 1
if [ "$2" = --login ]; then
    [ "$#" = 3 ] && [ "$3" = --disable-telemetry ] || exit 2
    [ -z "$GEMINI_API_KEY" ] && [ -z "$GOOGLE_API_KEY" ] || exit 3
    printf 'Open this link:\nhttps://accounts.google.com/o/oauth2/v2/auth?redirect_uri=https%%3A%%2F%%2Fantigravity.google%%2Fauth-success\n'
    printf 'Then paste the authorization code from the page: '
    IFS= read -r auth_code || exit 4
    case "$auth_code" in
        'https://antigravity.google/auth-success?code=fake-code-for-stdin&state='*q) ;;
        *) exit 5 ;;
    esac
    [ "${#auth_code}" = 4096 ] || exit 5
    : > "$HOME/agy-signed-in"
    printf '\nLogged in as synthetic-account@example.test.\n'
    exit 0
fi
[ "$2" = --disable-telemetry ] || exit 6
if [ -n "$GEMINI_API_KEY" ]; then
    [ "$GEMINI_API_KEY" = fake-gemini-key-for-accounts-test ] && [ -z "$GOOGLE_API_KEY" ] || exit 7
    [ "$#" = 4 ] && [ "$3" = --gemini-dir ] || exit 8
    [ "$(/bin/cat "$4/antigravity-cli/settings.json")" = '{"modelProvider":"gemini"}' ] || exit 9
    tier='{"name":"Direct Gemini","id":"gemini-api"}'
else
    [ "$#" = 2 ] && [ -z "$GOOGLE_API_KEY" ] || exit 10
    tier='{"name":"Antigravity Starter Quota","id":"free-tier"}'
fi
while IFS= read -r line; do
    case "$line" in
        *'"method":"initialize"'*)
            [ ! -f "$HOME/agy-probe-failed" ] || exit 11
            printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"auth":{"logout":{}},"sessionCapabilities":{"close":{}}}}}'
            ;;
        *'"method":"session/new"'*)
            if [ -n "$GEMINI_API_KEY" ] || [ -f "$HOME/agy-signed-in" ]; then
                printf '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"fake","_meta":{"antigravity":{"tier":%s}}}}\n' "$tier"
            else
                printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}'
            fi
            ;;
        *'"method":"session/close"'*)
            printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{}}'
            ;;
        *'"method":"logout"'*)
            [ -z "$GEMINI_API_KEY" ] || exit 12
            /bin/rm "$HOME/agy-signed-in" || exit 13
            : > "$HOME/agy-logout-called"
            printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{}}'
            ;;
        *) exit 14 ;;
    esac
done
"#;

fn config(root: &Path, vault: Arc<dyn Vault>) -> Config {
    let path = root.join("agy");
    std::fs::write(&path, FAKE).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    Config {
        dir: root.join("accounts"),
        vault,
        opener: Arc::new(Desktop),
        tools: Tools {
            env: vec![
                ("PATH".into(), root.into()),
                ("HOME".into(), root.into()),
                (KEY_ENV.into(), "unrelated-key-from-parent".into()),
                ("GOOGLE_API_KEY".into(), "other-key-from-parent".into()),
            ],
        },
        http: accounts::http(),
        sign_in_limit: Duration::from_secs(4),
    }
}

async fn view(accounts: &ComputerAccounts) -> Account {
    accounts
        .view()
        .await
        .accounts
        .into_iter()
        .find(|a| a.account_id == AGY)
        .unwrap()
}

async fn act(accounts: &ComputerAccounts, action: AccountAction) {
    accounts.act(action, "Test phone").await.unwrap();
}

async fn wait_for_stage<T>(
    accounts: &ComputerAccounts,
    find: impl Fn(&SignInStage) -> Option<T>,
) -> T {
    let mut changed = accounts.changed();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(sign_in) = accounts.view().await.sign_in
                && let Some(found) = find(&sign_in.stage)
            {
                return found;
            }
            changed.changed().await.unwrap();
        }
    })
    .await
    .expect("expected the fake sign-in to advance")
}

#[tokio::test]
async fn antigravity_google_sign_in_uses_stdin_and_acp_logout() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let accounts = ComputerAccounts::with_antigravity(
        config(dir, Arc::new(MemoryVault::default())),
        Arc::new(AntigravityAuth),
    );
    accounts.check(Some(AGY)).await;
    let account = view(&accounts).await;
    assert_eq!(account.state, AccountState::SignedOut);
    assert!(account.phone_sign_in && account.api_key_sign_in);
    assert!(!account.browser_sign_in);

    act(
        &accounts,
        AccountAction::SignIn {
            account_id: AGY.into(),
            on_phone: true,
        },
    )
    .await;
    wait_for_stage(&accounts, |stage| {
        matches!(
            stage,
            SignInStage::OnPhone {
                paste_code: true,
                ..
            }
        )
        .then_some(())
    })
    .await;
    let sign_in = accounts.view().await.sign_in.unwrap();
    let prefix = format!("{CODE}&state=");
    let full_code = format!("{prefix}{}q", "p".repeat(4095 - prefix.len()));
    act(
        &accounts,
        AccountAction::SubmitSignInCode {
            account_id: AGY.into(),
            started_at: sign_in.started_at,
            code: Secret::new(full_code),
        },
    )
    .await;
    assert_eq!(
        wait_for_stage(&accounts, |stage| stage.finished().then(|| stage.clone())).await,
        SignInStage::Done { identity: None }
    );
    let account = view(&accounts).await;
    assert_eq!(account.state, AccountState::Active);
    assert_eq!(account.sign_in_method, Some(AccountSignInMethod::Google));
    assert_eq!(account.plan.as_deref(), Some("Antigravity Starter Quota"));
    assert_eq!(account.plan_id.as_deref(), Some("free-tier"));
    let state_file = std::fs::read_to_string(dir.join("accounts/accounts.json")).unwrap();
    assert!(!state_file.contains(CODE) && !state_file.contains(EMAIL));

    act(
        &accounts,
        AccountAction::SignOut {
            account_id: AGY.into(),
        },
    )
    .await;
    assert_eq!(view(&accounts).await.state, AccountState::SignedOut);
    assert!(dir.join("agy-logout-called").exists());
    std::fs::write(dir.join("agy-probe-failed"), "").unwrap();
    accounts.check(Some(AGY)).await;
    assert!(matches!(
        view(&accounts).await.state,
        AccountState::NeedsAttention { .. }
    ));
}

#[tokio::test]
async fn antigravity_key_is_protected_scoped_and_does_not_fall_back_after_sign_out() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    #[cfg(not(windows))]
    {
        let fallback = ComputerAccounts::with_antigravity(
            config(dir, Arc::new(FileVault::new(dir.join("plain-vault")))),
            Arc::new(AntigravityAuth),
        );
        assert!(!view(&fallback).await.api_key_sign_in);
        assert!(
            fallback
                .act(
                    AccountAction::SetKey {
                        account_id: AGY.into(),
                        key: Secret::new(KEY)
                    },
                    "Test phone"
                )
                .await
                .is_err()
        );
        assert!(!dir.join("plain-vault").exists());
    }
    let vault = Arc::new(MemoryVault::default());
    let accounts =
        ComputerAccounts::with_antigravity(config(dir, vault.clone()), Arc::new(AntigravityAuth));
    // There is already a personal account on the computer.
    std::fs::write(dir.join("agy-signed-in"), "").unwrap();
    act(
        &accounts,
        AccountAction::SetKey {
            account_id: AGY.into(),
            key: Secret::new(KEY),
        },
    )
    .await;
    accounts.check(Some(AGY)).await;
    let account = view(&accounts).await;
    assert_eq!(account.state, AccountState::Active);
    assert_eq!(
        account.sign_in_method,
        Some(AccountSignInMethod::GeminiApiKey)
    );
    assert_eq!(account.plan_id.as_deref(), Some("gemini-api"));
    let given = accounts
        .for_run(
            HarnessKind::Antigravity,
            TaskId::new(),
            protocol::RunId::new(),
        )
        .await
        .unwrap();
    assert_eq!(given.env.0, [(KEY_ENV.into(), KEY.into())]);
    assert_eq!(given.secrets, [KEY]);
    for harness in [HarnessKind::ClaudeCode, HarnessKind::Codex] {
        let other = accounts
            .for_run(harness, TaskId::new(), protocol::RunId::new())
            .await
            .unwrap();
        assert!(other.env.0.is_empty());
    }
    assert!(
        !std::fs::read_to_string(dir.join("accounts/accounts.json"))
            .unwrap()
            .contains(KEY)
    );
    act(
        &accounts,
        AccountAction::SignOut {
            account_id: AGY.into(),
        },
    )
    .await;
    assert!(vault.get(AGY, Item::Key).await.unwrap().is_none());
    assert!(!dir.join("agy-logout-called").exists());
    assert_eq!(view(&accounts).await.state, AccountState::SignedOut);
    drop(accounts);
    let restarted =
        ComputerAccounts::with_antigravity(config(dir, vault), Arc::new(AntigravityAuth));
    restarted.check(Some(AGY)).await;
    assert_eq!(view(&restarted).await.state, AccountState::SignedOut);
    assert!(
        restarted
            .for_run(
                HarnessKind::Antigravity,
                TaskId::new(),
                protocol::RunId::new()
            )
            .await
            .is_err()
    );
}
