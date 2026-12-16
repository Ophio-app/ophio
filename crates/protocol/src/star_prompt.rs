// SPDX-License-Identifier: Apache-2.0
//! Host-local invitation to star Ophio, independent of the star action itself.

use serde::{Deserialize, Serialize};

pub const FEATURE: &str = "star_prompt";

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum StarPromptAnswer {
    Snooze,
    Decline,
    /// The person took up the invitation, including by opening a browser.
    /// This does not say whether GitHub recorded a star.
    Handled,
}
