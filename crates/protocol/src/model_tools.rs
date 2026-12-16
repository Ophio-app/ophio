// SPDX-License-Identifier: Apache-2.0
//! A model has a native identifier in each tool that offers it. Owner rules
//! address the exact route, not a mutable label or a catalog group position.
use crate::capability::HarnessKind;
use serde::{Deserialize, Serialize};

pub const MODEL_TOOL_RULES_FEATURE: &str = "model_tool_rules";

#[derive(
    Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS,
)]
#[ts(export)]
pub struct ModelToolRules {
    pub rules: Vec<ModelToolRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct ModelToolRule {
    pub harness: HarnessKind,
    pub model: String,
    /// None uses the host's route default. False excludes this route from launches.
    pub show_route: Option<bool>,
    /// None leaves native behavior unchanged; an empty list disables native helpers.
    pub helpers: Option<Vec<HelperChoice>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, ts_rs::TS)]
#[ts(export)]
pub struct HelperChoice {
    pub harness: HarnessKind,
    pub model: String,
    /// None uses this helper model's native default effort.
    pub effort: Option<String>,
}
