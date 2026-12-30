//! Only these fixed labels may cross the control socket and panel boundaries.
#[derive(Clone, Copy)]
pub(crate) enum DecisionCause {
    Ordered,
    Pinned,
    Healthy,
    Tight,
    Unknown,
    Paid,
    Saving,
    Weighted,
    Exhausted,
    ReserveProtected,
    Content,
    Bound,
    Remembered,
    Portability,
    RateLimit,
    Failure,
}

impl DecisionCause {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Ordered => "First eligible target in order",
            Self::Pinned => "Pinned target",
            Self::Healthy => "Preferred healthy target",
            Self::Tight => "Best available target has low allowance",
            Self::Unknown => "Best available target has unknown usage",
            Self::Paid => "Best available target may use credits",
            Self::Saving => "Healthy target in saving mode",
            Self::Weighted => "Weighted turn",
            Self::Exhausted => "Skipped an exhausted target",
            Self::ReserveProtected => "Skipped a target to protect its reserve",
            Self::Content => "Skipped a target that cannot carry this request",
            Self::Bound => "Reused session binding",
            Self::Remembered => "Reused remembered target",
            Self::Portability => "Kept history on a compatible target",
            Self::RateLimit => "Retried after a rate limit",
            Self::Failure => "Retried after a temporary failure",
        }
    }
}

use DecisionCause::*;

pub(crate) const ROUTE_REASONS: &[&str] = &[
    Ordered.label(),
    Pinned.label(),
    Healthy.label(),
    Tight.label(),
    Unknown.label(),
    Paid.label(),
    Saving.label(),
    Weighted.label(),
    Exhausted.label(),
    ReserveProtected.label(),
    Content.label(),
    Bound.label(),
    Remembered.label(),
    Portability.label(),
    RateLimit.label(),
    Failure.label(),
    // Original v1 preview fixtures.
    "Primary route",
    "Quota fallback",
];
