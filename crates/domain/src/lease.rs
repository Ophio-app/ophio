// SPDX-License-Identifier: Apache-2.0
use protocol::control::*;

pub fn private_ready(view: &PrivateStepView) -> bool {
    view.input_stopped == CoverageFact::Acknowledged
        && view.managed_screenshots_stopped == CoverageFact::Acknowledged
        && view.uncovered_routes.is_empty()
}
pub fn valid_action(action: &InputAction) -> bool {
    let point = |p: &TargetPoint| {
        p.x.is_finite()
            && p.y.is_finite()
            && (0.0..=1.0).contains(&p.x)
            && (0.0..=1.0).contains(&p.y)
    };
    match action {
        InputAction::PointerMove { to } => point(to),
        InputAction::PointerButton { at, .. } => point(at),
        InputAction::Click { at, count, .. } => point(at) && (1..=3).contains(count),
        InputAction::Scroll { at, dx, dy } => {
            point(at)
                && dx.is_finite()
                && dy.is_finite()
                && dx.abs() <= 10000.0
                && dy.abs() <= 10000.0
        }
        InputAction::Text { text } => text.len() <= 65536,
        InputAction::KeyChord { keys } => {
            !keys.is_empty()
                && keys.len() <= 16
                && keys.iter().all(|k| !k.is_empty() && k.len() <= 64)
        }
        InputAction::KeyPress { key, .. } => !key.is_empty() && key.len() <= 64,
        InputAction::ReleaseAll => true,
        InputAction::Paste { text } => text.len() <= 65536,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::time::Timestamp;
    #[test]
    fn private_coverage_needs_every_fact_acknowledged() {
        let mut private = PrivateStepView {
            requested_at: Timestamp(0),
            input_stopped: CoverageFact::Acknowledged,
            managed_screenshots_stopped: CoverageFact::Acknowledged,
            uncovered_routes: Vec::new(),
            prior_observations_delivered: 3,
            ready: false,
        };
        assert!(private_ready(&private));
        for fact in [
            CoverageFact::Requested,
            CoverageFact::Failed,
            CoverageFact::Unknown,
            CoverageFact::NotApplicable,
        ] {
            private.input_stopped = fact;
            assert!(!private_ready(&private));
            private.input_stopped = CoverageFact::Acknowledged;
            private.managed_screenshots_stopped = fact;
            assert!(!private_ready(&private));
            private.managed_screenshots_stopped = CoverageFact::Acknowledged;
        }
        private.uncovered_routes.push("Independent capture".into());
        assert!(!private_ready(&private));
    }
}
