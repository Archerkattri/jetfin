//! Bounded model-based regression slice for the pure download reducer.
//!
//! The production [`DownloadJob`] is driven by exhaustive bounded event sequences and
//! checked step by step against an independent reference model plus an invariant checker.
//! The model is written from the module contract (the range/validator/commit rules), not
//! by calling into the reducer. The checker additionally tracks retained-byte identity,
//! error atomicity, terminal immutability, and verification-before-commit ordering.
//!
//! Search bounds for the exhaustive walk (`model_matches_reducer_over_bounded_sequences`):
//! - starting state: `DownloadJob::new()`, plus a restore-from-current-snapshot edge at
//!   every explored state;
//! - shortest-trace depth <= 9 from that start (visited states are deduplicated on the
//!   full abstract state: state, validators, expected total, offset, response end);
//! - totals and full-response lengths come from the finite set {0, 4, 8} (plus null
//!   Content-Length), and durable-byte counts from {0, 1, 2, 4, 8, u64::MAX};
//! - partial starts/ends are generated relative to the current offset and total
//!   (offset, offset +/- 1; end = start, start + 1, total - 1), and validators come from
//!   five representatives: strong v1 with/without Last-Modified, strong v2, weak v1, empty;
//! - the full response alphabet is enumerated only in `Negotiating`, where payloads can
//!   change state or fail range/validator checks. In every other state each response variant
//!   has one representative to check the state guard and error atomicity, because all
//!   payloads are rejected by `require_state` before they are inspected. Control and
//!   durable-byte events keep their full domains in every state;
//! - `RestartVerification` is a control event in every state, so the walk checks both the
//!   accepted states and the refused ones against the model's own transition contract.
//!
//! Bounded exploration is not a general proof; it is a reproducible regression check over
//! the stated finite domain and depth.

use std::collections::{HashMap, VecDeque};

use kattri_client_core::downloads::{
    DownloadJob, DownloadSnapshot, DownloadState, DownloadTransitionError, RangeDecision,
    RangeResponse, Validators,
};

const MAX_DEPTH: usize = 9;
const TOTALS: [u64; 3] = [0, 4, 8];
const RECORD_BYTES: [u64; 6] = [0, 1, 2, 4, 8, u64::MAX];
const OK_LENGTHS: [Option<u64>; 4] = [None, Some(0), Some(4), Some(8)];

const LAST_MODIFIED: &str = "Wed, 21 Oct 2015 07:28:00 GMT";
const VALIDATOR_DOMAIN: [ValidatorId; 5] = [
    ValidatorId::StrongV1,
    ValidatorId::StrongV1NoLastModified,
    ValidatorId::StrongV2,
    ValidatorId::WeakV1,
    ValidatorId::Empty,
];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum ValidatorId {
    StrongV1,
    StrongV1NoLastModified,
    StrongV2,
    WeakV1,
    Empty,
}

fn strong(etag: &str, last_modified: Option<&str>) -> Validators {
    Validators {
        etag: Some(etag.to_owned()),
        last_modified: last_modified.map(str::to_owned),
    }
}

fn validators_for(id: ValidatorId) -> Validators {
    match id {
        ValidatorId::StrongV1 => strong("\"v1\"", Some(LAST_MODIFIED)),
        ValidatorId::StrongV1NoLastModified => strong("\"v1\"", None),
        ValidatorId::StrongV2 => strong("\"v2\"", Some(LAST_MODIFIED)),
        ValidatorId::WeakV1 => strong("W/\"v1\"", Some(LAST_MODIFIED)),
        ValidatorId::Empty => Validators::default(),
    }
}

fn validator_matches(validators: &Validators, id: ValidatorId) -> bool {
    match id {
        ValidatorId::StrongV1 => {
            validators.etag.as_deref() == Some("\"v1\"")
                && validators.last_modified.as_deref() == Some(LAST_MODIFIED)
        }
        ValidatorId::StrongV1NoLastModified => {
            validators.etag.as_deref() == Some("\"v1\"") && validators.last_modified.is_none()
        }
        ValidatorId::StrongV2 => {
            validators.etag.as_deref() == Some("\"v2\"")
                && validators.last_modified.as_deref() == Some(LAST_MODIFIED)
        }
        ValidatorId::WeakV1 => {
            validators.etag.as_deref() == Some("W/\"v1\"")
                && validators.last_modified.as_deref() == Some(LAST_MODIFIED)
        }
        ValidatorId::Empty => validators.etag.is_none() && validators.last_modified.is_none(),
    }
}

/// Independent strong-ETag classification from the contract: a trimmed quoted opaque
/// tag, at least two bytes, not weak, and no inner quote/control/whitespace byte.
fn model_strong(id: ValidatorId) -> bool {
    let validators = validators_for(id);
    let Some(raw) = validators.etag.as_deref() else {
        return false;
    };
    let tag = raw.trim();
    let bytes = tag.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'"' || bytes[bytes.len() - 1] != b'"' {
        return false;
    }
    if tag.starts_with("W/") {
        return false;
    }
    bytes[1..bytes.len() - 1]
        .iter()
        .all(|byte| *byte != b'"' && *byte >= 0x21 && *byte != 0x7f)
}

enum ModelResponse {
    Ok {
        content_length: Option<u64>,
        validators: ValidatorId,
    },
    Partial {
        start: u64,
        end_inclusive: u64,
        total: u64,
        validators: ValidatorId,
    },
    Unsatisfied {
        total: u64,
        validators: ValidatorId,
    },
}

#[derive(Clone, Debug)]
struct Model {
    state: DownloadState,
    validators: ValidatorId,
    expected_total: Option<u64>,
    offset: u64,
    response_end_exclusive: Option<u64>,
}

impl Model {
    fn new() -> Self {
        Self {
            state: DownloadState::Queued,
            validators: ValidatorId::Empty,
            expected_total: None,
            offset: 0,
            response_end_exclusive: None,
        }
    }

    fn matches_snapshot(&self, snapshot: &DownloadSnapshot) -> bool {
        self.state == snapshot.state
            && validator_matches(&snapshot.validators, self.validators)
            && self.expected_total == snapshot.expected_total_length
            && self.offset == snapshot.durable_offset
    }

    fn require_state(&self, expected: DownloadState) -> Result<(), DownloadTransitionError> {
        if self.state == expected {
            Ok(())
        } else {
            Err(DownloadTransitionError::InvalidTransition {
                from: self.state,
                to: expected,
            })
        }
    }

    fn transition(&mut self, to: DownloadState) -> Result<(), DownloadTransitionError> {
        let from = self.state;
        let allowed = match to {
            DownloadState::Negotiating => from == DownloadState::Queued,
            DownloadState::Verifying => from == DownloadState::Downloading,
            DownloadState::Committed => from == DownloadState::Verifying,
            DownloadState::Paused => matches!(
                from,
                DownloadState::Queued
                    | DownloadState::Negotiating
                    | DownloadState::Downloading
                    | DownloadState::Verifying
            ),
            DownloadState::Cancelled => !from.is_terminal(),
            DownloadState::Failed | DownloadState::NeedsAuth => {
                !from.is_terminal() && from != DownloadState::Paused
            }
            DownloadState::Queued | DownloadState::Downloading => false,
        };
        if !allowed {
            return Err(DownloadTransitionError::InvalidTransition { from, to });
        }
        self.state = to;
        Ok(())
    }

    fn begin_negotiation(&mut self) -> Result<(), DownloadTransitionError> {
        let allowed = self.state == DownloadState::Queued
            || (self.state == DownloadState::Downloading
                && self.response_end_exclusive == Some(self.offset));
        if !allowed {
            return Err(DownloadTransitionError::InvalidTransition {
                from: self.state,
                to: DownloadState::Negotiating,
            });
        }
        self.state = DownloadState::Negotiating;
        Ok(())
    }

    fn handle_response(
        &mut self,
        response: &ModelResponse,
    ) -> Result<RangeDecision, DownloadTransitionError> {
        self.require_state(DownloadState::Negotiating)?;
        match response {
            ModelResponse::Ok {
                content_length,
                validators,
            } => {
                self.offset = 0;
                self.expected_total = *content_length;
                self.validators = *validators;
                self.response_end_exclusive = *content_length;
                self.state = DownloadState::Downloading;
                Ok(RangeDecision::RestartFromZero)
            }
            ModelResponse::Partial {
                start,
                end_inclusive,
                total,
                validators,
            } => {
                let (start, end_inclusive, total, validators) =
                    (*start, *end_inclusive, *total, *validators);
                if total == 0 || start > end_inclusive || end_inclusive >= total {
                    return Err(DownloadTransitionError::InvalidContentRange);
                }
                if start != self.offset {
                    return Err(DownloadTransitionError::RangeOffsetMismatch {
                        expected: self.offset,
                        actual: start,
                    });
                }
                if start > 0 {
                    if self.validators != validators {
                        return Err(DownloadTransitionError::ValidatorMismatch);
                    }
                    if !model_strong(self.validators) {
                        return Err(DownloadTransitionError::MissingTrustedValidator);
                    }
                    if let Some(expected) = self.expected_total
                        && expected != total
                    {
                        return Err(DownloadTransitionError::TotalLengthMismatch {
                            expected,
                            actual: total,
                        });
                    }
                } else {
                    self.validators = validators;
                }
                let end_exclusive = end_inclusive
                    .checked_add(1)
                    .ok_or(DownloadTransitionError::ArithmeticOverflow)?;
                self.expected_total = Some(total);
                self.response_end_exclusive = Some(end_exclusive);
                self.state = DownloadState::Downloading;
                Ok(RangeDecision::Append {
                    start,
                    end_inclusive,
                })
            }
            ModelResponse::Unsatisfied { total, validators } => {
                let (total, validators) = (*total, *validators);
                let trusted = total == self.offset
                    && self.validators == validators
                    && model_strong(self.validators)
                    && self.expected_total.is_none_or(|expected| expected == total);
                if trusted {
                    self.expected_total = Some(total);
                    self.response_end_exclusive = None;
                    self.state = DownloadState::Verifying;
                    Ok(RangeDecision::VerifyLocalBytes)
                } else {
                    self.offset = 0;
                    self.expected_total = Some(total);
                    self.validators = validators;
                    self.response_end_exclusive = None;
                    self.state = DownloadState::Queued;
                    Ok(RangeDecision::RestartFromZero)
                }
            }
        }
    }

    fn record_durable_bytes(&mut self, count: u64) -> Result<(), DownloadTransitionError> {
        self.require_state(DownloadState::Downloading)?;
        let new_offset = self
            .offset
            .checked_add(count)
            .ok_or(DownloadTransitionError::ArithmeticOverflow)?;
        if let Some(expected) = self.expected_total
            && new_offset > expected
        {
            return Err(DownloadTransitionError::ExceedsExpectedLength {
                expected,
                actual: new_offset,
            });
        }
        if let Some(end_exclusive) = self.response_end_exclusive
            && new_offset > end_exclusive
        {
            return Err(DownloadTransitionError::ExceedsResponseRange {
                end_exclusive,
                actual: new_offset,
            });
        }
        self.offset = new_offset;
        Ok(())
    }

    fn finish_download(&mut self) -> Result<(), DownloadTransitionError> {
        self.require_state(DownloadState::Downloading)?;
        if let Some(expected) = self.expected_total {
            if self.offset != expected {
                return Err(DownloadTransitionError::IncompleteDownload);
            }
        } else {
            self.expected_total = Some(self.offset);
        }
        self.transition(DownloadState::Verifying)
    }

    fn commit_verified(&mut self) -> Result<(), DownloadTransitionError> {
        self.transition(DownloadState::Committed)
    }

    fn pause(&mut self) -> Result<(), DownloadTransitionError> {
        self.transition(DownloadState::Paused)
    }

    fn resume(&mut self) -> Result<(), DownloadTransitionError> {
        self.require_state(DownloadState::Paused)?;
        self.state = DownloadState::Queued;
        Ok(())
    }

    fn cancel(&mut self) -> Result<(), DownloadTransitionError> {
        self.transition(DownloadState::Cancelled)
    }

    fn fail(&mut self) -> Result<(), DownloadTransitionError> {
        self.transition(DownloadState::Failed)
    }

    fn require_auth(&mut self) -> Result<(), DownloadTransitionError> {
        self.transition(DownloadState::NeedsAuth)
    }

    fn credentials_restored(&mut self) -> Result<(), DownloadTransitionError> {
        self.require_state(DownloadState::NeedsAuth)?;
        self.state = DownloadState::Queued;
        Ok(())
    }

    /// Reference contract of `DownloadJob::restart_verification`: only a job that is
    /// still owned by the transfer lifecycle can be re-queued, and a refusal reports
    /// the internal `Paused` step without mutating anything.
    fn restart_verification(&mut self) -> Result<(), DownloadTransitionError> {
        let from = self.state;
        if matches!(
            from,
            DownloadState::Queued
                | DownloadState::Negotiating
                | DownloadState::Downloading
                | DownloadState::Verifying
        ) {
            self.state = DownloadState::Queued;
            Ok(())
        } else {
            Err(DownloadTransitionError::InvalidTransition {
                from,
                to: DownloadState::Paused,
            })
        }
    }

    /// Reference effect of `DownloadJob::from_snapshot` on this model state.
    fn restored_from_snapshot(&self) -> Result<Self, DownloadTransitionError> {
        if matches!(
            self.state,
            DownloadState::Negotiating | DownloadState::Downloading
        ) {
            return Err(DownloadTransitionError::InvalidTransition {
                from: self.state,
                to: DownloadState::Queued,
            });
        }
        if let Some(expected) = self.expected_total
            && self.offset > expected
        {
            return Err(DownloadTransitionError::ExceedsExpectedLength {
                expected,
                actual: self.offset,
            });
        }
        if matches!(
            self.state,
            DownloadState::Verifying | DownloadState::Committed
        ) && self.expected_total != Some(self.offset)
        {
            return Err(DownloadTransitionError::IncompleteDownload);
        }
        Ok(Self {
            state: self.state,
            validators: self.validators,
            expected_total: self.expected_total,
            offset: self.offset,
            response_end_exclusive: None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Event {
    Pause,
    Resume,
    BeginNegotiation,
    RecordDurableBytes(u64),
    FinishDownload,
    CommitVerified,
    Cancel,
    Fail,
    RequireAuth,
    CredentialsRestored,
    RestartVerification,
    RestoreFromSnapshot,
    Ok {
        content_length: Option<u64>,
        validators: ValidatorId,
    },
    Partial {
        start: u64,
        end_inclusive: u64,
        total: u64,
        validators: ValidatorId,
    },
    Unsatisfied {
        total: u64,
        validators: ValidatorId,
    },
}

impl Event {
    fn label(&self) -> String {
        match self {
            Event::Pause => "Pause".into(),
            Event::Resume => "Resume".into(),
            Event::BeginNegotiation => "BeginNegotiation".into(),
            Event::RecordDurableBytes(count) => format!("RecordDurableBytes({count})"),
            Event::FinishDownload => "FinishDownload".into(),
            Event::CommitVerified => "CommitVerified".into(),
            Event::Cancel => "Cancel".into(),
            Event::Fail => "Fail".into(),
            Event::RequireAuth => "RequireAuth".into(),
            Event::CredentialsRestored => "CredentialsRestored".into(),
            Event::RestartVerification => "RestartVerification".into(),
            Event::RestoreFromSnapshot => "RestoreFromSnapshot".into(),
            Event::Ok {
                content_length,
                validators,
            } => format!("Ok {{ content_length: {content_length:?}, validators: {validators:?} }}"),
            Event::Partial {
                start,
                end_inclusive,
                total,
                validators,
            } => format!(
                "Partial {{ start: {start}, end_inclusive: {end_inclusive}, total: {total}, validators: {validators:?} }}"
            ),
            Event::Unsatisfied { total, validators } => {
                format!("Unsatisfied {{ total: {total}, validators: {validators:?} }}")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Effect {
    Unit,
    Decision(RangeDecision),
    Restored,
}

/// A representative event alphabet for one abstract state. Values are chosen relative to
/// the current offset/total so deep sequences stay on meaningful boundaries without
/// enumerating an unbounded domain.
fn events_for(model: &Model) -> Vec<Event> {
    let mut events = vec![
        Event::Pause,
        Event::Resume,
        Event::BeginNegotiation,
        Event::FinishDownload,
        Event::CommitVerified,
        Event::Cancel,
        Event::Fail,
        Event::RequireAuth,
        Event::CredentialsRestored,
        Event::RestartVerification,
        Event::RestoreFromSnapshot,
    ];
    for count in RECORD_BYTES {
        events.push(Event::RecordDurableBytes(count));
    }
    if model.state != DownloadState::Negotiating {
        // `handle_response` rejects every response variant in the same state guard
        // before inspecting its payload. One representative of each variant keeps the
        // guard and error-atomicity coverage without multiplying states by ~180
        // equivalent rejected events.
        events.push(Event::Ok {
            content_length: Some(4),
            validators: ValidatorId::StrongV1,
        });
        events.push(Event::Partial {
            start: model.offset,
            end_inclusive: model.offset,
            total: 4,
            validators: ValidatorId::StrongV1,
        });
        events.push(Event::Unsatisfied {
            total: model.offset,
            validators: ValidatorId::StrongV1,
        });
        return events;
    }

    for content_length in OK_LENGTHS {
        for validators in VALIDATOR_DOMAIN {
            events.push(Event::Ok {
                content_length,
                validators,
            });
        }
    }

    let mut starts = vec![
        model.offset,
        model.offset.saturating_sub(1),
        model.offset.saturating_add(1),
    ];
    starts.sort_unstable();
    starts.dedup();
    for total in TOTALS {
        for start in &starts {
            let mut ends = vec![*start, start.saturating_add(1), total.saturating_sub(1)];
            ends.sort_unstable();
            ends.dedup();
            for end_inclusive in ends {
                for validators in VALIDATOR_DOMAIN {
                    events.push(Event::Partial {
                        start: *start,
                        end_inclusive,
                        total,
                        validators,
                    });
                }
            }
        }
    }

    let mut unsatisfied_totals = vec![
        0,
        4,
        8,
        model.offset,
        model.expected_total.unwrap_or(model.offset),
    ];
    unsatisfied_totals.sort_unstable();
    unsatisfied_totals.dedup();
    for total in unsatisfied_totals {
        for validators in VALIDATOR_DOMAIN {
            events.push(Event::Unsatisfied { total, validators });
        }
    }
    events
}

/// Independent checker state that must be carried along sequences: the validator identity
/// associated with durable bytes currently in the temporary file.
#[derive(Clone, Debug, Default)]
struct Checker {
    retained_identity: Option<ValidatorId>,
}

fn check_step(
    pre: &DownloadSnapshot,
    post: &DownloadSnapshot,
    event: &Event,
    result: &Result<Effect, DownloadTransitionError>,
    checker: &mut Checker,
    post_validator: ValidatorId,
) -> Result<(), String> {
    if result.is_err() && post != pre {
        return Err(format!(
            "failed operation mutated snapshot: event {}, before {pre:?}, after {post:?}",
            event.label()
        ));
    }

    if let Some(expected) = post.expected_total_length
        && post.durable_offset > expected
    {
        return Err(format!(
            "offset {} exceeds expected total {expected} after {}",
            post.durable_offset,
            event.label()
        ));
    }
    if matches!(
        post.state,
        DownloadState::Verifying | DownloadState::Committed
    ) && post.expected_total_length != Some(post.durable_offset)
    {
        return Err(format!(
            "state {:?} requires expected total == offset ({post:?}) after {}",
            post.state,
            event.label()
        ));
    }

    // Terminal states are immutable, including successful snapshot restore.
    if pre.state.is_terminal() {
        if post != pre {
            return Err(format!(
                "terminal state {:?} changed after {}: {pre:?} -> {post:?}",
                pre.state,
                event.label()
            ));
        }
        if !matches!(event, Event::RestoreFromSnapshot) && result.is_ok() {
            return Err(format!(
                "mutation succeeded from terminal state {:?} via {}",
                pre.state,
                event.label()
            ));
        }
    }

    // Commit ordering: Committed is entered only from Verifying with all bytes present and
    // no byte advance or identity change during the commit step.
    if matches!(result, Ok(Effect::Unit)) && matches!(event, Event::CommitVerified) {
        if pre.state != DownloadState::Verifying {
            return Err(format!(
                "commit accepted from {:?} via {}",
                pre.state,
                event.label()
            ));
        }
        if pre.expected_total_length != Some(pre.durable_offset) {
            return Err(format!(
                "commit accepted before all bytes were present: {pre:?}"
            ));
        }
        if post.state != DownloadState::Committed
            || post.durable_offset != pre.durable_offset
            || post.validators != pre.validators
        {
            return Err(format!(
                "commit changed retained bytes: {pre:?} -> {post:?}"
            ));
        }
    }
    if post.state == DownloadState::Committed
        && pre.state != DownloadState::Committed
        && (pre.state != DownloadState::Verifying || !matches!(event, Event::CommitVerified))
    {
        return Err(format!(
            "Committed reached from {:?} via {}",
            pre.state,
            event.label()
        ));
    }

    // Retained bytes keep one identity. A response may only adopt a new validator set when
    // the durable offset is zero (fresh temp / RestartFromZero contract); otherwise bytes
    // and validators must both persist unchanged, and durable bytes may only grow.
    if post.durable_offset == 0 {
        checker.retained_identity = None;
    } else if pre.durable_offset == 0 {
        checker.retained_identity = Some(post_validator);
    } else {
        if post.validators != pre.validators {
            return Err(format!(
                "validators changed while durable bytes were retained after {}: {:?} -> {:?}",
                event.label(),
                pre.validators,
                post.validators
            ));
        }
        if post.durable_offset < pre.durable_offset {
            return Err(format!(
                "offset moved backwards with retained bytes after {}: {} -> {}",
                event.label(),
                pre.durable_offset,
                post.durable_offset
            ));
        }
        if !checker
            .retained_identity
            .is_some_and(|id| validator_matches(&post.validators, id))
        {
            return Err(format!(
                "durable bytes lost their retained identity after {}: {:?} vs {:?}",
                event.label(),
                checker.retained_identity,
                post.validators
            ));
        }
    }
    if post.durable_offset > 0
        && !checker
            .retained_identity
            .is_some_and(|id| validator_matches(&post.validators, id))
    {
        return Err(format!(
            "offset {} has mismatched retained identity {:?} vs {:?} after {}",
            post.durable_offset,
            checker.retained_identity,
            post.validators,
            event.label()
        ));
    }

    // Response decision checks that couple accepted bytes to the response identity/range.
    match (event, result) {
        (
            Event::Partial {
                start,
                end_inclusive,
                total,
                validators,
            },
            Ok(Effect::Decision(RangeDecision::Append {
                start: got_start,
                end_inclusive: got_end,
            })),
        ) => {
            if start != got_start || end_inclusive != got_end {
                return Err(format!(
                    "Append decision changed requested range: expected {start}-{end_inclusive}, got {got_start}-{got_end}"
                ));
            }
            if *start != pre.durable_offset || post.durable_offset != pre.durable_offset {
                return Err(format!(
                    "Append at {start} does not match durable offset {} (post {})",
                    pre.durable_offset, post.durable_offset
                ));
            }
            if post.state != DownloadState::Downloading
                || post.expected_total_length != Some(*total)
            {
                return Err(format!(
                    "Append left unexpected post-state after {}: {post:?}",
                    event.label()
                ));
            }
            if *start > 0 {
                if !validator_matches(&pre.validators, *validators)
                    || !model_strong(*validators)
                    || post.validators != pre.validators
                {
                    return Err(format!(
                        "Append at {start} accepted mixed/untrusted validators: pre {:?}, response {validators:?}, post {:?}",
                        pre.validators, post.validators
                    ));
                }
                if let Some(expected) = pre.expected_total_length
                    && expected != *total
                {
                    return Err(format!(
                        "Append at {start} accepted total {total} differing from previous expected {expected}"
                    ));
                }
            } else if !validator_matches(&post.validators, *validators) || post.durable_offset != 0
            {
                return Err(format!(
                    "first-range Append at zero did not adopt response identity/fresh offset: {post:?}"
                ));
            }
        }
        (
            Event::Ok {
                content_length,
                validators,
            },
            Ok(Effect::Decision(RangeDecision::RestartFromZero)),
        ) => {
            if post.state != DownloadState::Downloading
                || post.durable_offset != 0
                || post.expected_total_length != *content_length
                || !validator_matches(&post.validators, *validators)
            {
                return Err(format!(
                    "Ok restart did not discard bytes and adopt response: {post:?}"
                ));
            }
        }
        (
            Event::Unsatisfied { total, validators },
            Ok(Effect::Decision(RangeDecision::VerifyLocalBytes)),
        ) => {
            let trusted = *total == pre.durable_offset
                && validator_matches(&pre.validators, *validators)
                && model_strong(*validators)
                && pre
                    .expected_total_length
                    .is_none_or(|expected| expected == *total);
            if !trusted
                || post.state != DownloadState::Verifying
                || post.durable_offset != pre.durable_offset
                || post.expected_total_length != Some(*total)
            {
                return Err(format!(
                    "416 verification accepted untrusted/stale completion: pre {pre:?}, response total {total} validators {validators:?}, post {post:?}"
                ));
            }
        }
        (Event::Unsatisfied { .. }, Ok(Effect::Decision(RangeDecision::RestartFromZero)))
            if post.state != DownloadState::Queued || post.durable_offset != 0 =>
        {
            return Err(format!(
                "untrusted 416 did not reset to a fresh queued download: {post:?}"
            ));
        }
        _ => {}
    }
    Ok(())
}

fn apply_model(model: &Model, event: &Event) -> Result<(Model, Effect), DownloadTransitionError> {
    let mut next = model.clone();
    match event {
        Event::Pause => {
            next.pause()?;
            Ok((next, Effect::Unit))
        }
        Event::Resume => {
            next.resume()?;
            Ok((next, Effect::Unit))
        }
        Event::BeginNegotiation => {
            next.begin_negotiation()?;
            Ok((next, Effect::Unit))
        }
        Event::RecordDurableBytes(count) => {
            next.record_durable_bytes(*count)?;
            Ok((next, Effect::Unit))
        }
        Event::FinishDownload => {
            next.finish_download()?;
            Ok((next, Effect::Unit))
        }
        Event::CommitVerified => {
            next.commit_verified()?;
            Ok((next, Effect::Unit))
        }
        Event::Cancel => {
            next.cancel()?;
            Ok((next, Effect::Unit))
        }
        Event::Fail => {
            next.fail()?;
            Ok((next, Effect::Unit))
        }
        Event::RequireAuth => {
            next.require_auth()?;
            Ok((next, Effect::Unit))
        }
        Event::CredentialsRestored => {
            next.credentials_restored()?;
            Ok((next, Effect::Unit))
        }
        Event::RestartVerification => {
            next.restart_verification()?;
            Ok((next, Effect::Unit))
        }
        Event::RestoreFromSnapshot => {
            let restored = next.restored_from_snapshot()?;
            Ok((restored, Effect::Restored))
        }
        Event::Ok {
            content_length,
            validators,
        } => {
            let decision = next.handle_response(&ModelResponse::Ok {
                content_length: *content_length,
                validators: *validators,
            })?;
            Ok((next, Effect::Decision(decision)))
        }
        Event::Partial {
            start,
            end_inclusive,
            total,
            validators,
        } => {
            let decision = next.handle_response(&ModelResponse::Partial {
                start: *start,
                end_inclusive: *end_inclusive,
                total: *total,
                validators: *validators,
            })?;
            Ok((next, Effect::Decision(decision)))
        }
        Event::Unsatisfied { total, validators } => {
            let decision = next.handle_response(&ModelResponse::Unsatisfied {
                total: *total,
                validators: *validators,
            })?;
            Ok((next, Effect::Decision(decision)))
        }
    }
}

fn apply_actual(job: &mut DownloadJob, event: &Event) -> Result<Effect, DownloadTransitionError> {
    match event {
        Event::Pause => job.pause().map(|()| Effect::Unit),
        Event::Resume => job.resume().map(|()| Effect::Unit),
        Event::BeginNegotiation => job.begin_negotiation().map(|()| Effect::Unit),
        Event::RecordDurableBytes(count) => job.record_durable_bytes(*count).map(|()| Effect::Unit),
        Event::FinishDownload => job.finish_download().map(|()| Effect::Unit),
        Event::CommitVerified => job.commit_verified().map(|()| Effect::Unit),
        Event::Cancel => job.cancel().map(|()| Effect::Unit),
        Event::Fail => job.fail().map(|()| Effect::Unit),
        Event::RequireAuth => job.require_auth().map(|()| Effect::Unit),
        Event::CredentialsRestored => job.credentials_restored().map(|()| Effect::Unit),
        Event::RestartVerification => job.restart_verification().map(|()| Effect::Unit),
        Event::RestoreFromSnapshot => {
            let restored = DownloadJob::from_snapshot(job.snapshot().clone())?;
            *job = restored;
            Ok(Effect::Restored)
        }
        Event::Ok {
            content_length,
            validators,
        } => job
            .handle_response(RangeResponse::Ok {
                content_length: *content_length,
                validators: validators_for(*validators),
            })
            .map(Effect::Decision),
        Event::Partial {
            start,
            end_inclusive,
            total,
            validators,
        } => job
            .handle_response(RangeResponse::Partial {
                start: *start,
                end_inclusive: *end_inclusive,
                total: *total,
                validators: validators_for(*validators),
            })
            .map(Effect::Decision),
        Event::Unsatisfied { total, validators } => job
            .handle_response(RangeResponse::Unsatisfied {
                total: *total,
                validators: validators_for(*validators),
            })
            .map(Effect::Decision),
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct StateKey {
    state: u8,
    validators: ValidatorId,
    expected_total: Option<u64>,
    offset: u64,
    response_end_exclusive: Option<u64>,
}

fn state_number(state: DownloadState) -> u8 {
    match state {
        DownloadState::Queued => 0,
        DownloadState::Negotiating => 1,
        DownloadState::Downloading => 2,
        DownloadState::Verifying => 3,
        DownloadState::Committed => 4,
        DownloadState::Paused => 5,
        DownloadState::Cancelled => 6,
        DownloadState::Failed => 7,
        DownloadState::NeedsAuth => 8,
    }
}

fn state_key(model: &Model) -> StateKey {
    StateKey {
        state: state_number(model.state),
        validators: model.validators,
        expected_total: model.expected_total,
        offset: model.offset,
        response_end_exclusive: model.response_end_exclusive,
    }
}

fn format_trace_with(prefix: &[Event], event: &Event) -> String {
    let mut lines: Vec<String> = prefix
        .iter()
        .enumerate()
        .map(|(index, item)| format!("  {:02}: {}", index + 1, item.label()))
        .collect();
    lines.push(format!("  {:02}: {}", prefix.len() + 1, event.label()));
    lines.join("\n")
}

/// Applies one event to both the production reducer and the reference model, failing with
/// the shortest trace if any output, snapshot, or invariant differs.
fn check_event(
    mut job: DownloadJob,
    mut model: Model,
    mut checker: Checker,
    event: &Event,
    prefix: &[Event],
) -> Result<(DownloadJob, Model, Checker), String> {
    let step_number = prefix.len() + 1;
    let pre_model = model.clone();
    let pre_snapshot = job.snapshot().clone();
    let expected = apply_model(&pre_model, event);
    let actual = apply_actual(&mut job, event);

    let expected_effect = expected
        .as_ref()
        .map(|(_, effect)| *effect)
        .map_err(|error| *error);
    if actual != expected_effect {
        return Err(format!(
            "step {step_number} ({}) diverged\n  trace:\n{}\n  expected: {expected_effect:?}\n  actual: {actual:?}",
            event.label(),
            format_trace_with(prefix, event)
        ));
    }

    if let Ok((next_model, _)) = &expected {
        model = next_model.clone();
    } else {
        model = pre_model;
    }
    let post_snapshot = job.snapshot();
    if !model.matches_snapshot(post_snapshot) {
        return Err(format!(
            "step {step_number} ({}) snapshot diverged\n  trace:\n{}\n  model: {model:?}\n  actual: {post_snapshot:?}",
            event.label(),
            format_trace_with(prefix, event),
        ));
    }
    check_step(
        &pre_snapshot,
        post_snapshot,
        event,
        &actual,
        &mut checker,
        model.validators,
    )
    .map_err(|message| {
        format!(
            "step {step_number} ({}) invariant failed: {message}\n  trace:\n{}",
            event.label(),
            format_trace_with(prefix, event)
        )
    })?;
    Ok((job, model, checker))
}

#[test]
fn model_matches_reducer_over_bounded_sequences() {
    let start_model = Model::new();
    let start_job = DownloadJob::new();
    let start_checker = Checker::default();

    let mut queue = VecDeque::new();
    let mut visited: HashMap<StateKey, Vec<Event>> = HashMap::new();
    visited.insert(state_key(&start_model), Vec::new());
    queue.push_back((
        start_job,
        start_model,
        start_checker,
        Vec::<Event>::new(),
        0usize,
    ));

    let mut states = 0usize;
    let mut transition_checks = 0usize;
    let mut max_depth_seen = 0usize;
    while let Some((job, model, checker, trace, depth)) = queue.pop_front() {
        states += 1;
        max_depth_seen = max_depth_seen.max(depth);
        if depth >= MAX_DEPTH {
            continue;
        }
        for event in events_for(&model) {
            transition_checks += 1;
            let (next_job, next_model, next_checker) =
                check_event(job.clone(), model.clone(), checker.clone(), &event, &trace)
                    .unwrap_or_else(|message| panic!("bounded model check failed: {message}"));
            let key = state_key(&next_model);
            if let std::collections::hash_map::Entry::Vacant(entry) = visited.entry(key) {
                let mut next_trace = trace.clone();
                next_trace.push(event);
                entry.insert(next_trace.clone());
                queue.push_back((next_job, next_model, next_checker, next_trace, depth + 1));
            }
        }
    }

    // Guard against a vacuous walk (e.g. an alphabet that stops branching immediately).
    assert!(states > 100, "bounded walk visited only {states} states");
    assert!(
        transition_checks > 10_000,
        "bounded walk checked only {transition_checks} transitions"
    );
    assert!(
        max_depth_seen >= 6,
        "bounded walk only reached depth {max_depth_seen}"
    );
    eprintln!(
        "bounded download model: {states} states, {transition_checks} transitions, max depth {max_depth_seen}"
    );
}

/// Strongest missing-property trace: a truncated range followed by pause/retry, then a
/// 416 whose total equals the current durable offset and whose strong ETag is unchanged,
/// but whose total disagrees with the total already observed for those bytes.
///
/// The byte count and validator look like a trusted completion; only the previously
/// recorded expected total distinguishes it. The reducer must not enter `Verifying` or
/// allow a commit of those bytes under the conflicting total: it must discard the logical
/// offset and restart from zero with a fresh temp.
///
/// Existing coverage: `exact_trusted_416_enters_verification` only uses matching totals;
/// `conflicting_416_restarts_and_untrusted_exact_416_does_not_complete` varies validators
/// or lacks a strong validator, not the total; `total_length_change_fails_the_download`
/// in `kattri-downloads` covers a changed total on a 206, not after pause/retry on a 416.
#[test]
fn stale_total_on_exact_416_after_truncated_pause_retry_restarts_not_verifies() {
    let v1 = strong("\"v1\"", Some("Wed, 21 Oct 2015 07:28:00 GMT"));
    let mut job = DownloadJob::new();

    job.begin_negotiation().expect("initial negotiation");
    assert_eq!(
        job.handle_response(RangeResponse::Partial {
            start: 0,
            end_inclusive: 3,
            total: 8,
            validators: v1.clone(),
        }),
        Ok(RangeDecision::Append {
            start: 0,
            end_inclusive: 3,
        })
    );

    // Truncated transfer: only 2 of the promised 4 bytes became durable.
    job.record_durable_bytes(2).expect("durable partial bytes");
    assert_eq!(job.snapshot().durable_offset, 2);
    assert_eq!(
        job.begin_negotiation(),
        Err(DownloadTransitionError::InvalidTransition {
            from: DownloadState::Downloading,
            to: DownloadState::Negotiating,
        }),
        "a truncated response range cannot be renegotiated in place"
    );

    // Retry path used by the driver: pause, resume -> queued, negotiate from the offset.
    job.pause().expect("pause truncated transfer");
    job.resume().expect("resume");
    job.begin_negotiation().expect("renegotiate");

    // Same strong validator, total == durable offset (2), but prior expected total was 8.
    let response = RangeResponse::Unsatisfied {
        total: 2,
        validators: v1.clone(),
    };
    assert_eq!(
        job.handle_response(response),
        Ok(RangeDecision::RestartFromZero),
        "mismatched prior total must not be treated as a trusted completion"
    );
    let snapshot = job.snapshot();
    assert_eq!(snapshot.state, DownloadState::Queued);
    assert_eq!(snapshot.durable_offset, 0);
    assert_eq!(snapshot.expected_total_length, Some(2));
    assert_eq!(snapshot.validators, v1);
    assert!(
        job.commit_verified().is_err(),
        "the discarded bytes must not be committable"
    );

    // Restart contract: fresh temp, full 2-byte body with the same strong identity.
    job.begin_negotiation().expect("fresh negotiation");
    assert_eq!(
        job.handle_response(RangeResponse::Ok {
            content_length: Some(2),
            validators: v1.clone(),
        }),
        Ok(RangeDecision::RestartFromZero)
    );
    job.record_durable_bytes(2).expect("fresh bytes");
    job.finish_download().expect("finish fresh body");
    job.commit_verified().expect("commit after verify");
    assert_eq!(job.snapshot().state, DownloadState::Committed);
    assert_eq!(job.snapshot().durable_offset, 2);
}

/// Pause/restore and mixed-validator trace: a 206 at the durable offset with a changed
/// ETag is rejected without mutating the snapshot, and restoring from the persisted
/// snapshot keeps the stored identity/offset for the next range.
#[test]
fn mixed_validator_partial_after_pause_and_restore_is_rejected_atomically() {
    let v1 = strong("\"v1\"", Some("Wed, 21 Oct 2015 07:28:00 GMT"));
    let v2 = strong("\"v2\"", Some("Wed, 21 Oct 2015 07:28:00 GMT"));
    let mut job = DownloadJob::new();
    job.begin_negotiation().unwrap();
    assert_eq!(
        job.handle_response(RangeResponse::Partial {
            start: 0,
            end_inclusive: 3,
            total: 8,
            validators: v1.clone(),
        }),
        Ok(RangeDecision::Append {
            start: 0,
            end_inclusive: 3,
        })
    );
    job.record_durable_bytes(4).unwrap();
    job.pause().unwrap();

    // Simulate process restart from the persisted paused snapshot.
    let restored = DownloadJob::from_snapshot(job.snapshot().clone()).expect("restore paused");
    job = restored;
    job.resume().unwrap();
    job.begin_negotiation().unwrap();
    let before = job.snapshot().clone();
    assert_eq!(
        job.handle_response(RangeResponse::Partial {
            start: 4,
            end_inclusive: 7,
            total: 8,
            validators: v2,
        }),
        Err(DownloadTransitionError::ValidatorMismatch)
    );
    assert_eq!(
        job.snapshot(),
        &before,
        "validator rejection must leave offset, identity, total and state intact"
    );
    assert_eq!(
        job.handle_response(RangeResponse::Partial {
            start: 4,
            end_inclusive: 7,
            total: 8,
            validators: v1,
        }),
        Ok(RangeDecision::Append {
            start: 4,
            end_inclusive: 7,
        })
    );
    job.record_durable_bytes(4).unwrap();
    job.finish_download().unwrap();
    job.commit_verified().unwrap();
    assert_eq!(job.snapshot().state, DownloadState::Committed);
    assert_eq!(job.snapshot().durable_offset, 8);
}

/// Regression for a job that was killed after the body finished: the persisted
/// snapshot is `Verifying` with every byte durable. `restart_verification` must
/// re-queue it without losing bytes or identity, so the next negotiation can
/// re-verify the local file through an exact trusted 416 and commit.
#[test]
fn restored_verifying_job_restarts_reverifies_and_commits() {
    let validators = strong("\"v1\"", Some(LAST_MODIFIED));
    let restored = DownloadSnapshot {
        state: DownloadState::Verifying,
        validators: validators.clone(),
        expected_total_length: Some(4),
        durable_offset: 4,
    };
    let mut job = DownloadJob::from_snapshot(restored).expect("a completed body restores");

    job.restart_verification().expect("verification resumes");
    assert_eq!(job.snapshot().state, DownloadState::Queued);
    assert_eq!(job.snapshot().durable_offset, 4);
    assert_eq!(job.snapshot().expected_total_length, Some(4));
    assert_eq!(job.snapshot().validators, validators);

    job.begin_negotiation().expect("negotiate after restart");
    assert_eq!(
        job.handle_response(RangeResponse::Unsatisfied {
            total: 4,
            validators: validators.clone(),
        }),
        Ok(RangeDecision::VerifyLocalBytes),
        "an exact trusted 416 must re-enter verification"
    );
    assert_eq!(job.snapshot().state, DownloadState::Verifying);
    job.commit_verified().expect("commit after re-verification");
    assert_eq!(job.snapshot().state, DownloadState::Committed);
    assert_eq!(job.snapshot().durable_offset, 4);
}
