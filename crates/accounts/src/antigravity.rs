// SPDX-License-Identifier: Apache-2.0
//! Accounts owns the credential choice and vault; the composition injects ACP.
use super::{ComputerAccounts, Fence, failed, stopping};
use crate::{check::Checked, profiles::Profile, store::Status, tool::Tools, vault::Item};
use ports::accounts::AccountsError;
use std::fmt::Debug;

pub use crate::profiles::{ANTIGRAVITY_ACCOUNT, ANTIGRAVITY_KEY_ENV, ANTIGRAVITY_PROGRAM};

/// The sign-in process must not replace the version Ophio manages.
/// Services checks that this matches the setting used by the run adapter.
pub const NO_SELF_UPDATE: (&str, &str) = ("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

pub(crate) const KEY_VARIABLES: &[&str] = &[ANTIGRAVITY_KEY_ENV, "GOOGLE_API_KEY"];
pub(crate) const NOT_CONFIGURED: &str =
    "Antigravity account checks aren't available on this computer.";

const PROTECTED_VAULT_REQUIRED: &str = "A Gemini API key needs secure storage. Unlock the computer's keyring and restart Ophio, or sign in with Google instead.";

pub type Tier = (Option<String>, Option<String>);

#[derive(Debug)]
pub enum AntigravityStatus {
    SignedIn {
        tier_name: Option<String>,
        tier_id: Option<String>,
    },
    SignedOut,
    Unknown(String),
}

#[async_trait::async_trait]
pub trait AntigravityAuth: Debug + Send + Sync + 'static {
    async fn probe(&self, tools: &Tools, key: Option<&str>) -> AntigravityStatus;
    async fn logout(&self, tools: &Tools) -> Result<(), String>;
}

impl ComputerAccounts {
    pub(crate) async fn check_antigravity(&self, use_key: bool) -> (Checked, Option<Tier>) {
        let key = if use_key {
            match self.antigravity_key().await {
                Ok(Some(key)) => Some(key),
                Ok(None) => return (Checked::Out, None),
                Err(_) => return (Checked::Unknown("Ophio couldn't read the Gemini API key. Unlock the computer's keyring and check again.".into()), None),
            }
        } else {
            None
        };
        let result = match &self.shared.antigravity {
            Some(auth) => {
                auth.probe(&self.config().tools, key.as_deref().map(String::as_str))
                    .await
            }
            None => AntigravityStatus::Unknown(NOT_CONFIGURED.into()),
        };
        match result {
            AntigravityStatus::SignedIn { tier_name, tier_id } => (
                Checked::In {
                    identity: None,
                    note: None,
                },
                Some((tier_name, tier_id)),
            ),
            AntigravityStatus::SignedOut => (Checked::Out, None),
            AntigravityStatus::Unknown(reason) => (Checked::Unknown(reason), None),
        }
    }

    pub(crate) async fn antigravity_key(
        &self,
    ) -> Result<Option<zeroize::Zeroizing<String>>, AccountsError> {
        if !self.config().vault.supports_protected_keys() {
            return Err(AccountsError::NotReady(PROTECTED_VAULT_REQUIRED.into()));
        }
        self.fetch(ANTIGRAVITY_ACCOUNT, Item::Key).await
    }

    pub(crate) async fn keep_antigravity_key(
        &self,
        profile: &Profile,
        key: &str,
        by: &str,
    ) -> Result<(), AccountsError> {
        if !self.config().vault.supports_protected_keys() {
            return Err(AccountsError::NotReady(PROTECTED_VAULT_REQUIRED.into()));
        }
        if !ports::accounts::maskable(key) || key.len() > 4096 {
            return Err(AccountsError::Invalid(
                "That doesn't look like a Gemini API key. Paste the complete key from Google AI Studio.".into(),
            ));
        }
        let writing = self.shared.writes.lock().await;
        let id = &profile.id;
        let (epoch, previous) = {
            let mut state = self.lock();
            if state.stopping.contains(id) {
                return Err(stopping(profile));
            }
            if state
                .running
                .as_ref()
                .is_some_and(|run| run.account_id == *id)
            {
                return Err(AccountsError::Busy(
                    "Finish or cancel the Google sign-in before setting the Gemini API key.".into(),
                ));
            }
            let previous = state.saved.accounts.get(id).cloned().unwrap_or_default();
            let kept = state.saved.accounts.entry(id.clone()).or_default();
            kept.antigravity_key = true;
            kept.antigravity_plan = None;
            kept.identity = None;
            kept.status = Status::Unchecked;
            // Save the non-secret choice first. If Ophio stops between this
            // and the vault write, a missing key never falls back to Google.
            if let Err(error) = self.save(&state) {
                state.saved.accounts.insert(id.clone(), previous);
                return Err(error);
            }
            state.holding(id, key);
            state.replaced_sign_in(id);
            (state.epoch(id), previous)
        };
        let result = self.config().vault.set(id, Item::Key, key).await;
        {
            let mut state = self.lock();
            state.replaced_sign_in(id);
            state.kept(id, Item::Key.name(), result.is_ok().then_some(key));
            if state.epoch(id) == epoch {
                if result.is_err() {
                    let paused = state.saved.accounts.get(id).is_some_and(|kept| kept.paused);
                    state
                        .saved
                        .accounts
                        .insert(id.clone(), crate::store::Kept { paused, ..previous });
                } else {
                    Self::record(
                        &mut state,
                        profile,
                        protocol::accounts::AccountEvent::KeySet,
                        by,
                        None,
                    );
                }
                let _ = self.save(&state);
            }
        }
        drop(writing);
        self.bump();
        result.map_err(failed)?;
        let this = self.clone();
        let profile = profile.clone();
        tokio::spawn(async move { this.check_one(&profile).await });
        Ok(())
    }

    /// Switch from key mode only after a new Google sign-in is confirmed.
    pub(crate) async fn keep_antigravity_google(&self, epoch: u64) -> Result<Fence, AccountsError> {
        let _writing = self.shared.writes.lock().await;
        let id = ANTIGRAVITY_ACCOUNT;
        let ensure_current = |s: &super::State| {
            if s.epoch(id) != epoch || s.stopping.contains(id) {
                return Err(AccountsError::Busy(
                    "Antigravity's sign-in changed. Try again.".into(),
                ));
            }
            Ok(())
        };
        {
            let state = self.lock();
            ensure_current(&state)?;
            if !state
                .saved
                .accounts
                .get(id)
                .is_some_and(|kept| kept.antigravity_key)
            {
                return Ok(state.fence(id));
            }
        }
        self.config()
            .vault
            .remove(id, Item::Key)
            .await
            .map_err(failed)?;
        let mut state = self.lock();
        state.let_go(id, &[Item::Key.name()]);
        ensure_current(&state)?;
        let kept = state.saved.accounts.entry(id.into()).or_default();
        kept.antigravity_key = false;
        if let Err(error) = self.save(&state) {
            state
                .saved
                .accounts
                .entry(id.into())
                .or_default()
                .antigravity_key = true;
            return Err(error);
        }
        state.replaced_sign_in(id);
        Ok(state.fence(id))
    }
}
