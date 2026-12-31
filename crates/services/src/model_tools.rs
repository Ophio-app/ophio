// SPDX-License-Identifier: Apache-2.0
//! Owner choices keyed to exact native routes, independent of picker grouping.
use crate::{Caller, CompanionHub, error};
use protocol::{
    ErrorCode, Event, ProtocolError, Query, QueryData, RunId,
    capability::{
        AccountReadiness, Availability, HarnessInfo, HarnessKind, HelperSupport, ModelIdentity,
        ModelOption,
    },
    model::{Task, TaskKind, TaskMode},
    model_tools::{HelperChoice, ModelToolRule, ModelToolRules},
};
use std::collections::HashSet;

const RULES: &str = "model-tool-rules";
const RUN_RULE: &str = "run-model-tool-rule";
const MAX_RULES: usize = 1024;
const MAX_HELPERS: usize = 12;

pub(crate) fn rules(r: &store::Read<'_>) -> store::Result<ModelToolRules> {
    Ok(r.get("meta", RULES)?.unwrap_or_default())
}

fn rule<'a>(
    rules: &'a ModelToolRules,
    harness: HarnessKind,
    model: &str,
) -> Option<&'a ModelToolRule> {
    rules
        .rules
        .iter()
        .find(|r| r.harness == harness && r.model == model)
}

/// Pinning a moving name may not turn native helpers back on or add any
/// helper the person disabled for that name. Check at admission and again
/// in the same transaction that freezes the actual launch permissions.
pub(crate) fn allows_pin(
    rules: &ModelToolRules,
    harness: HarnessKind,
    selected: &str,
    pin: &str,
) -> bool {
    let Some(source) = rule(rules, harness, selected) else {
        return true;
    };
    source.show_route != Some(false)
        && source.helpers.as_ref().is_none_or(|allowed| {
            rule(rules, harness, pin)
                .and_then(|r| r.helpers.as_ref())
                .is_some_and(|pinned| pinned.iter().all(|h| allowed.contains(h)))
        })
}

/// Only exact, recognizably provider-owned IDs are grouped automatically. A
/// tool can report a verified mapping for its own noncanonical route IDs (for
/// example an operator-configured gateway), but labels and moving aliases
/// never establish equivalence. Variants and dated snapshots keep their IDs.
fn identity(harness: HarnessKind, model: &ModelOption) -> ModelIdentity {
    let (maker, provider) = if model.id.starts_with("claude-") {
        (Some(HarnessKind::ClaudeCode), Some("anthropic"))
    } else if model
        .id
        .strip_prefix("gpt-")
        .is_some_and(|tail| tail.starts_with(|c: char| c.is_ascii_digit()))
    {
        (Some(HarnessKind::Codex), Some("openai"))
    } else {
        (None, None)
    };
    let share = model.details.as_ref().is_some_and(|details| !details.alias)
        && model.id.bytes().any(|b| b.is_ascii_digit());
    let key = match provider.filter(|_| share) {
        Some(provider) => format!("{provider}:{}", model.id),
        None => format!("tool:{harness:?}:{}", model.id),
    };
    ModelIdentity {
        key,
        maker_tool: maker,
        hidden_by_default: maker == Some(HarnessKind::ClaudeCode)
            && harness != HarnessKind::ClaudeCode,
        show_route: None,
    }
}

pub(crate) fn project_identities(infos: &mut [HarnessInfo], rules: &ModelToolRules) {
    for info in infos {
        let mut published = std::mem::take(&mut info.model_identities);
        info.model_identities = info
            .models
            .iter()
            .map(|model| {
                let mut identity = published
                    .remove(&model.id)
                    .unwrap_or_else(|| identity(info.kind, model));
                identity.show_route = rule(rules, info.kind, &model.id).and_then(|r| r.show_route);
                (model.id.clone(), identity)
            })
            .collect();
    }
}

pub(crate) fn visible(info: &HarnessInfo, id: &str) -> bool {
    info.model_identities
        .get(id)
        .is_none_or(|m| m.show_route.unwrap_or(!m.hidden_by_default))
}

pub(crate) fn target(
    infos: &[HarnessInfo],
    choice: &HelperChoice,
    check_visibility: bool,
) -> Result<(), ProtocolError> {
    let h = infos
        .iter()
        .find(|h| h.kind == choice.harness)
        .ok_or_else(|| {
            error(
                ErrorCode::Unsupported,
                "The helper tool is not available on this computer.",
            )
        })?;
    if matches!(h.account, AccountReadiness::SignedOut { .. }) {
        return Err(error(
            ErrorCode::TemporarilyUnavailable,
            format!("{} is signed out. Sign in on the computer.", h.display_name),
        ));
    }
    domain::availability(&h.installed)?;
    let model = h
        .models
        .iter()
        .find(|m| m.id == choice.model && (!check_visibility || visible(h, &m.id)))
        .ok_or_else(|| {
            error(
                ErrorCode::InvalidRequest,
                "That helper model is not offered in the selected tool.",
            )
        })?;
    if model.details.as_ref().is_none_or(|d| d.alias) {
        return Err(error(
            ErrorCode::Unsupported,
            "Choose a fixed model ID, not a model alias that the tool can change.",
        ));
    }
    if choice.effort.as_ref().is_some_and(|effort| {
        !model
            .details
            .as_ref()
            .is_some_and(|d| d.efforts.iter().any(|e| &e.id == effort))
    }) {
        return Err(error(
            ErrorCode::InvalidRequest,
            "That effort is not offered by the selected helper model and tool.",
        ));
    }
    let support = h
        .helper_support
        .as_ref()
        .and_then(|s| s.managed_target.as_ref())
        .ok_or_else(|| {
            error(
                ErrorCode::Unsupported,
                "Ophio cannot run this tool as a controlled helper.",
            )
        })?;
    domain::availability(support)
}

fn require_native_disable(parent: &HarnessInfo) -> Result<&HelperSupport, ProtocolError> {
    let support = parent.helper_support.as_ref().ok_or_else(|| {
        error(
            ErrorCode::Unsupported,
            "Ophio cannot control which helpers this tool uses.",
        )
    })?;
    domain::availability(&support.disable)?;
    Ok(support)
}

fn validate_helpers(
    infos: &[HarnessInfo],
    parent: &HarnessInfo,
    helpers: &[HelperChoice],
) -> Result<(), ProtocolError> {
    let support = require_native_disable(parent)?;
    if helpers.is_empty() {
        return Ok(());
    }
    domain::availability(&support.availability)?;
    if helpers.len() > MAX_HELPERS {
        return Err(error(
            ErrorCode::LimitExceeded,
            "A model can have up to twelve allowed helpers.",
        ));
    }
    let mut seen = HashSet::new();
    for helper in helpers {
        if !seen.insert((helper.harness, &helper.model)) {
            return Err(error(
                ErrorCode::InvalidRequest,
                "Choose one effort per helper model and tool.",
            ));
        }
        target(infos, helper, true)?;
    }
    Ok(())
}

impl CompanionHub {
    pub(crate) fn model_tool_rules(&self, caller: &Caller) -> Result<QueryData, ProtocolError> {
        self.read(|r| {
            let caller = Self::current_caller(r, caller)?;
            if !domain::grants::query(&caller.grants, &Query::ModelToolRules) {
                return Err(error(
                    ErrorCode::PermissionDenied,
                    "Only the owner can read model and helper rules.",
                )
                .into());
            }
            Ok(QueryData::ModelToolRules { rules: rules(r)? })
        })
    }

    pub(crate) fn set_model_tool_rule(
        tx: &mut store::Write<'_>,
        next: &ModelToolRule,
    ) -> store::Result<()> {
        let mut stored = rules(&tx.read())?;
        let mut infos: Vec<HarnessInfo> =
            tx.read().get("meta", crate::CATALOG)?.unwrap_or_default();
        let present = rule(&stored, next.harness, &next.model);
        if next.show_route.is_some() || next.helpers.is_some() {
            let h = infos
                .iter()
                .find(|h| h.kind == next.harness && h.models.iter().any(|m| m.id == next.model))
                .ok_or_else(|| {
                    error(
                        ErrorCode::InvalidRequest,
                        "This route is no longer in the tool's model list.",
                    )
                })?;
            if let Some(helpers) = &next.helpers
                && present.and_then(|r| r.helpers.as_ref()) != Some(helpers)
            {
                validate_helpers(&infos, h, helpers)?;
            }
        }
        let visibility_changed = present.and_then(|r| r.show_route) != next.show_route;
        stored
            .rules
            .retain(|r| r.harness != next.harness || r.model != next.model);
        if next.show_route.is_some() || next.helpers.is_some() {
            if stored.rules.len() >= MAX_RULES {
                return Err(error(ErrorCode::LimitExceeded, "Too many saved model routes.").into());
            }
            stored.rules.push(next.clone());
        }
        tx.put("meta", RULES, &stored)?;
        if visibility_changed {
            project_identities(&mut infos, &stored);
            tx.put("meta", crate::CATALOG, &infos)?;
            tx.emit(Event::HarnessesChanged { harnesses: infos })?;
        }
        Ok(())
    }

    /// Snapshot rules at dispatch. Active runs do not acquire or lose tools
    /// because the Library changes; the next launch resolves rules afresh.
    pub(crate) fn plan_model_tools(
        &self,
        run_id: RunId,
        task: &Task,
        managed_helpers_allowed: bool,
        live_pin: Option<&str>,
    ) -> Result<ModelLaunch, ProtocolError> {
        self.write(|tx| {
            let r = tx.read();
            let infos: Vec<HarnessInfo> = r.get("meta", crate::CATALOG)?.unwrap_or_default();
            let mut plan = FrozenLaunch {
                model: live_pin.or(task.model.as_deref()).map(str::to_owned),
                helpers: None,
                unavailable_helpers: vec![],
            };
            let stored = rules(&r)?;
            if let Some(mut previous) = r.get::<FrozenLaunch>(RUN_RULE, run_id)? {
                if !managed_helpers_allowed && previous.helpers.is_some() {
                    previous.helpers = Some(vec![]);
                    previous.unavailable_helpers.clear();
                    tx.put(RUN_RULE, run_id, &previous)?;
                }
                return Ok(previous.plan(true));
            }
            let h = infos.iter().find(|h| h.kind == task.harness);
            let default = h.and_then(|h| h.catalog.as_ref().and_then(|c| c.default_model.as_deref())
                .or_else(|| h.models.iter().find(|m| m.is_default).map(|m| m.id.as_str())));
            let Some(choice) = task.model.as_deref().or(default) else {
                if live_pin.is_some() || stored.rules.iter().any(|r| r.harness == task.harness && (r.helpers.is_some() || r.show_route == Some(false))) {
                    return Err(error(ErrorCode::Unsupported, "Ophio cannot confirm this tool’s default model and its Library rules. Choose a specific model before starting.").into());
                }
                return Ok(plan.plan(false));
            };
            let id = live_pin.unwrap_or(choice);
            if choice != id && !allows_pin(&stored, task.harness, choice, id) {
                return Err(error(ErrorCode::PermissionDenied, "The Live model would bypass the conversation’s Library rules. Choose a specific model before starting.").into());
            }
            let selected = rule(&stored, task.harness, id);
            if selected.and_then(|r| r.show_route) == Some(false) || h.is_some_and(|h| !visible(h, id)) {
                return Err(error(ErrorCode::PermissionDenied, "This model route is turned off in Library. Choose another model or tool, or turn the route back on.").into());
            }
            // Desktop tasks use their separate reviewed supervisor and specialist.
            if task.kind == TaskKind::ComputerUse {
                return Ok(plan.plan(false));
            }
            if let Some(helpers) = selected.and_then(|r| r.helpers.as_ref()) {
                let h = h.filter(|h| h.models.iter().any(|m| m.id == id)).ok_or_else(|| {
                    error(ErrorCode::Unsupported, "Ophio cannot verify this model’s saved helper setting. Refresh the tool’s catalog or choose another model.")
                })?;
                let support = require_native_disable(h)?;
                // Do not let a tool silently choose a different model for a
                // managed 'Default' run after the catalog check.
                plan.model = Some(id.to_owned());
                let active = plan.helpers.insert(vec![]);
                if managed_helpers_allowed {
                    for choice in helpers {
                        match target(&infos, choice, true)
                            .and_then(|_| domain::availability(&support.availability))
                        {
                            Ok(()) => active.push(choice.clone()),
                            Err(err) => plan.unavailable_helpers.push(UnavailableHelper {
                                choice: choice.clone(),
                                reason: err.message,
                            }),
                        }
                    }
                }
            }
            let frozen = plan.helpers.is_some() || stored.rules.iter().any(|r| r.harness == task.harness);
            if frozen {
                tx.put(RUN_RULE, run_id, &plan)?;
            }
            Ok(plan.plan(frozen))
        })
    }

    /// Never leave an old credential able to bind with the default native
    /// helper exposure after its restrictive snapshot is removed.
    pub(crate) fn revoke_model_launch(&self, run_id: RunId) -> Result<(), ProtocolError> {
        self.write(|tx| {
            tx.delete("run_token", run_id)?;
            tx.delete(RUN_RULE, run_id)
        })
    }
}

pub(crate) struct ModelLaunch {
    pub model: Option<String>,
    pub helpers: Option<Vec<HelperChoice>>,
    pub unavailable_helpers: Vec<UnavailableHelper>,
    pub frozen: bool,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct UnavailableHelper {
    pub choice: HelperChoice,
    pub reason: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct FrozenLaunch {
    model: Option<String>,
    helpers: Option<Vec<HelperChoice>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unavailable_helpers: Vec<UnavailableHelper>,
}

impl FrozenLaunch {
    fn plan(self, frozen: bool) -> ModelLaunch {
        ModelLaunch {
            model: self.model,
            helpers: self.helpers,
            unavailable_helpers: self.unavailable_helpers,
            frozen,
        }
    }
}

pub(crate) fn launch_helpers(
    read: &store::Read<'_>,
    run: RunId,
) -> store::Result<Option<Vec<HelperChoice>>> {
    Ok(read
        .get::<FrozenLaunch>(RUN_RULE, run)?
        .and_then(|s| s.helpers))
}

pub(crate) fn helper_exposure(
    read: &store::Read<'_>,
    run: RunId,
) -> store::Result<ports::bridge::HelperExposure> {
    use ports::bridge::HelperExposure;
    Ok(match read.get::<FrozenLaunch>(RUN_RULE, run)? {
        Some(s)
            if s.helpers
                .as_ref()
                .is_some_and(|h| !h.is_empty() || !s.unavailable_helpers.is_empty()) =>
        {
            HelperExposure::Managed
        }
        Some(s) if s.helpers.is_some() => HelperExposure::Off,
        _ => HelperExposure::Native,
    })
}

pub(crate) fn advertise_helper_support(
    info: &mut HarnessInfo,
    bridge: bool,
    sandbox: Option<&dyn ports::sandbox::Sandboxes>,
) {
    let Some(support) = info.helper_support.as_mut() else {
        return;
    };
    // Claude Code and Codex can be parents and helpers. Antigravity can't
    // turn its own helpers off, so it is only ever a read-only helper: its
    // rules as a parent stay as its adapter says.
    let parent = matches!(info.kind, HarnessKind::ClaudeCode | HarnessKind::Codex)
        && support.disable.is_available();
    if !parent && info.kind != HarnessKind::Antigravity {
        return;
    }
    let unavailable = |reason: &str| Availability::Unsupported {
        reason: reason.into(),
    };
    // Only the first-party Linux profiles wrap the child and preserve its
    // limited filesystem, environment, network and process lifetime.
    let boundary = if !bridge || !cfg!(target_os = "linux") {
        unavailable("Controlled helpers require the Ophio tool bridge and Linux isolation.")
    } else if let Some(sandbox) = sandbox {
        sandbox.helper_availability(info.kind)
    } else {
        unavailable("This computer cannot isolate read-only helpers.")
    };
    // The parent's login need not be in a local file: the restriction applies
    // to the child, where native state is deliberately kept separate.
    if parent {
        support.availability = if bridge && cfg!(target_os = "linux") {
            sandbox
                .map(|s| s.availability())
                .unwrap_or_else(|| boundary.clone())
        } else {
            boundary.clone()
        };
        support.per_helper_effort = support.availability.is_available();
    }
    let adapter_restriction = support
        .managed_target
        .as_ref()
        .filter(|a| !a.is_available())
        .cloned();
    support.managed_target = Some(if let Some(why) = adapter_restriction {
        why
    } else if !boundary.is_available() {
        boundary
    } else if !matches!(info.account, AccountReadiness::SignedIn { .. }) {
        unavailable("Sign in to this native tool on the computer before using it as a helper.")
    } else if !info.capabilities.start_run.is_available()
        || !info
            .modes
            .iter()
            .any(|m| m.mode == TaskMode::Ask && m.availability.is_available())
    {
        unavailable("This version of the tool cannot start a read-only helper.")
    } else {
        Availability::Available
    });
}
